"""Bandit v2 that splits a soundtrack into speech, music and effects (inference only). Changed from
github.com/kwatcharasupat/bandit-v2 (Apache-2.0, Karn N. Watcharasupat et al.): training parts left out, torch.stft
instead of torchaudio, the musical bands without librosa. Standalone: the speech worker loads this file by its path. The
attribute names match the checkpoint on Zenodo (record 12701995)."""

import math

import torch
from torch import nn

SAMPLE_RATE = 48000
SEGMENT_S = 8.0  # the length it was trained on
HOP_S = 2.0
N_FFT, HOP = 2048, 512
BANDS = 64
EMB, RNN, MLP, MODULES = 128, 256, 512, 8
# The checkpoint's stem names, and the names the app gives them.
STEMS = {"speech": "speech", "music": "music", "sfx": "effects"}


def _midi(hz):
    return 12.0 * (math.log2(hz) - math.log2(440.0)) + 69.0


def _hz(midi):
    return 440.0 * 2.0 ** ((midi - 69.0) / 12.0)


def musical_bands(fs=SAMPLE_RATE, n_fft=N_FFT, n_bands=BANDS):
    """(start, end) frequency bins of each band and each band's per-bin weights, as the original computes them."""
    n_freqs = n_fft // 2 + 1
    df = fs / n_fft
    f_min, f_max = fs / n_fft, fs / 2
    mult = 2.0 ** (math.log2(f_max / f_min) / n_bands)
    low_midi, high_midi = max(0.0, _midi(f_min)), _midi(f_max)
    fb = torch.zeros(n_bands, n_freqs, dtype=torch.float64)
    lows, highs = [], []
    for i in range(n_bands):
        hz = _hz(low_midi + (high_midi - low_midi) * i / (n_bands - 1))
        lo, hi = math.floor(hz / mult / df), math.ceil(hz * mult / df)
        fb[i, lo : hi + 1] = 1.0
        lows.append(lo)
        highs.append(hi)
    fb[0, : lows[0]] = 1.0
    fb[-1, highs[-1] + 1 :] = 1.0
    norm = fb / fb.sum(dim=0, keepdim=True)
    specs, weights = [], []
    for i in range(n_bands):
        active = torch.nonzero(fb[i]).flatten().tolist()
        if not active:
            continue
        specs.append((active[0], active[-1] + 1))
        weights.append(norm[i, active[0] : active[-1] + 1])
    return specs, weights


class Spectrogram(nn.Module):
    def __init__(self):
        super().__init__()
        self.register_buffer("window", torch.hann_window(N_FFT))

    def forward(self, x):
        shape = x.shape
        spec = torch.stft(
            x.reshape(-1, shape[-1]),
            N_FFT,
            HOP,
            window=self.window,
            center=True,
            pad_mode="reflect",
            return_complex=True,
        )
        spec = spec / self.window.pow(2).sum().sqrt()
        return spec.reshape(*shape[:-1], *spec.shape[-2:])


class InverseSpectrogram(nn.Module):
    def __init__(self):
        super().__init__()
        self.register_buffer("window", torch.hann_window(N_FFT))

    def forward(self, spec, length):
        shape = spec.shape
        spec = spec * self.window.pow(2).sum().sqrt()
        x = torch.istft(spec.reshape(-1, *shape[-2:]), N_FFT, HOP, window=self.window, center=True, length=length)
        return x.reshape(*shape[:-2], length)


class NormFC(nn.Module):
    def __init__(self, bandwidth):
        super().__init__()
        self.combined = nn.Sequential(nn.LayerNorm(bandwidth * 2), nn.Linear(bandwidth * 2, EMB))

    def forward(self, x):
        return self.combined(x)


class BandSplit(nn.Module):
    def __init__(self, specs):
        super().__init__()
        self.specs = specs
        self.norm_fc_modules = nn.ModuleList([NormFC(end - start) for start, end in specs])

    def forward(self, x):
        batch, _, _, frames = x.shape
        x = x.permute(0, 3, 1, 2)
        bands = [
            fc(torch.view_as_real(x[..., a:b]).reshape(batch, frames, -1))
            for (a, b), fc in zip(self.specs, self.norm_fc_modules, strict=True)
        ]
        return torch.stack(bands, dim=1)


class ResidualRNN(nn.Module):
    def __init__(self):
        super().__init__()
        self.norm = nn.LayerNorm(EMB)
        self.rnn = nn.GRU(EMB, RNN, batch_first=True, bidirectional=True)
        self.fc = nn.Linear(RNN * 2, EMB)

    def forward(self, z):
        batch, outer, inner, emb = z.shape
        y = self.rnn(self.norm(z).reshape(batch * outer, inner, emb))[0]
        return z + self.fc(y.reshape(batch, outer, inner, -1))


class Transpose(nn.Module):
    def forward(self, z):
        return z.transpose(1, 2)


class SeqBand(nn.Module):
    def __init__(self):
        super().__init__()
        self.seqband = nn.Sequential(*[m for _ in range(2 * MODULES) for m in (ResidualRNN(), Transpose())])

    def forward(self, z):
        return self.seqband(z)


class NormMLP(nn.Module):
    def __init__(self, bandwidth):
        super().__init__()
        self.bandwidth = bandwidth
        self.norm = nn.LayerNorm(EMB)
        self.hidden = nn.Sequential(nn.Linear(EMB, MLP), nn.Tanh())
        self.output = nn.Sequential(nn.Linear(MLP, bandwidth * 2 * 2), nn.GLU(dim=-1))
        # Holds the same layers again, as in the original: the checkpoint has their weights under both names.
        self.combined = nn.Sequential(self.norm, self.hidden, self.output)

    def forward(self, q):
        batch, frames, _ = q.shape
        m = self.combined(q).reshape(batch, frames, 1, self.bandwidth, 2)
        return torch.view_as_complex(m.contiguous()).permute(0, 2, 3, 1)


class MaskEstimator(nn.Module):
    def __init__(self, specs, weights):
        super().__init__()
        self.specs = specs
        self.norm_mlp = nn.ModuleList([NormMLP(end - start) for start, end in specs])
        for i, w in enumerate(weights):
            self.register_buffer(f"freq_weights/{i}", w.float())

    def forward(self, q):
        batch, _, frames, _ = q.shape
        masks = torch.zeros(batch, 1, N_FFT // 2 + 1, frames, device=q.device, dtype=torch.complex64)
        for i, ((a, b), mlp) in enumerate(zip(self.specs, self.norm_mlp, strict=True)):
            masks[:, :, a:b] += mlp(q[:, i]) * self.get_buffer(f"freq_weights/{i}")[:, None]
        return masks


class Bandit(nn.Module):
    def __init__(self, stems):
        super().__init__()
        specs, weights = musical_bands()
        self.stft = Spectrogram()
        self.istft = InverseSpectrogram()
        self.band_split = BandSplit(specs)
        self.tf_model = SeqBand()
        self.mask_estim = nn.ModuleDict({s: MaskEstimator(specs, weights) for s in stems})

    def forward(self, audio):
        """``audio`` (batch, samples) at 48 kHz -> {stem: (batch, samples)}, the stems summing to about the input."""
        x = self.stft(audio[:, None])
        q = self.tf_model(self.band_split(x))
        return {STEMS[name]: self.istft(x * est(q), audio.shape[-1])[:, 0] for name, est in self.mask_estim.items()}


def load(path, device):
    state = torch.load(path, map_location="cpu", weights_only=True)["state_dict"]
    state = {k.removeprefix("model."): v for k, v in state.items() if k.startswith("model.")}
    stems = sorted({k.split(".")[1] for k in state if k.startswith("mask_estim.")})
    model = Bandit(stems)
    model.load_state_dict(state)
    return model.to(device).eval()
