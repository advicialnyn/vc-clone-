"""MossFormer2 that separates two people speaking at once (inference only). Changed from
github.com/modelscope/ClearerVoice-Studio (Apache-2.0, Alibaba Speech Lab): one file, training parts left out, the
rotary embedding written here. Standalone: the speech worker loads this file by its path. The attribute names match
the checkpoint alibabasglab/MossFormer2_SS_16K on Hugging Face."""

import torch
import torch.nn.functional as F
from torch import nn

SAMPLE_RATE = 16000
VOICES = 2
DIM, INNER, HIDDEN, KEYS = 512, 256, 2048, 128
BLOCKS, GROUP, KERNEL, MEMORY = 24, 256, 16, 20


class Scale(nn.Module):
    def __init__(self, dim):
        super().__init__()
        self.scale = dim**-0.5
        self.g = nn.Parameter(torch.ones(1))

    def forward(self, x):
        return x / (torch.norm(x, dim=-1, keepdim=True) * self.scale).clamp(min=1e-5) * self.g


class ChannelNorm(nn.LayerNorm):
    def forward(self, x):
        return super().forward(x.transpose(1, 2)).transpose(1, 2)


class Transpose(nn.Module):
    def forward(self, x):
        return x.transpose(1, 2)


class Depthwise(nn.Module):
    def __init__(self, dim):
        super().__init__()
        self.conv = nn.Conv1d(dim, dim, 17, padding=8, groups=dim, bias=False)

    def forward(self, x):
        return self.conv(x)


class ConvModule(nn.Module):
    def __init__(self, dim):
        super().__init__()
        self.sequential = nn.Sequential(Transpose(), Depthwise(dim))

    def forward(self, x):
        return x + self.sequential(x).transpose(1, 2)


class Projection(nn.Module):
    def __init__(self, dim_in, dim_out, norm):
        super().__init__()
        self.mdl = nn.Sequential(norm(dim_in), nn.Linear(dim_in, dim_out), nn.SiLU(), ConvModule(dim_out))

    def forward(self, x):
        return self.mdl(x)


class Offsets(nn.Module):
    def __init__(self):
        super().__init__()
        self.gamma = nn.Parameter(torch.ones(4, KEYS))
        self.beta = nn.Parameter(torch.zeros(4, KEYS))

    def forward(self, x):
        return (x[..., None, :] * self.gamma + self.beta).unbind(dim=-2)


class Rotary(nn.Module):
    """Turns the first ``2 * len(freqs)`` values of each key by an angle that grows with its position."""

    def __init__(self):
        super().__init__()
        self.freqs = nn.Parameter(torch.zeros(16))

    def forward(self, x):
        angles = torch.arange(x.shape[1], device=x.device, dtype=self.freqs.dtype)[:, None] * self.freqs
        cos, sin = angles.cos(), angles.sin()
        turned, rest = x[..., : 2 * len(self.freqs)], x[..., 2 * len(self.freqs) :]
        a, b = turned[..., ::2], turned[..., 1::2]
        turned = torch.stack((a * cos - b * sin, b * cos + a * sin), dim=-1).flatten(-2)
        return torch.cat((turned, rest), dim=-1)


class Attention(nn.Module):
    def __init__(self):
        super().__init__()
        self.rotary_pos_emb = Rotary()
        self.to_hidden = Projection(DIM, HIDDEN, Scale)
        self.to_qk = Projection(DIM, KEYS, Scale)
        self.qk_offset_scale = Offsets()
        self.to_out = Projection(DIM * 2, DIM, Scale)

    def forward(self, x):
        batch, n, _ = x.shape
        shifted, kept = x.chunk(2, dim=-1)
        y = torch.cat((F.pad(shifted, (0, 0, 1, -1)), kept), dim=-1)
        v, u = self.to_hidden(y).chunk(2, dim=-1)
        quad_q, lin_q, quad_k, lin_k = (self.rotary_pos_emb(k) for k in self.qk_offset_scale(self.to_qk(y)))
        pad = -n % GROUP

        def grouped(z):
            return F.pad(z, (0, 0, 0, pad)).reshape(batch, -1, GROUP, z.shape[-1])

        near = F.relu(grouped(quad_q) @ grouped(quad_k).transpose(-1, -2) / GROUP) ** 2

        def attend(z):
            far = lin_q @ (lin_k.transpose(1, 2) @ z / n)
            return (near @ grouped(z)).reshape(batch, n + pad, -1)[:, :n] + far

        return x + self.to_out(attend(u) * v * torch.sigmoid(attend(v) * u))


class DenseNet(nn.Module):
    def __init__(self):
        super().__init__()
        for i in (1, 2):
            pad = MEMORY - 1 if i == 1 else 2 * (MEMORY - 1)
            conv = nn.Conv2d(
                INNER * i, INNER, (2 * MEMORY - 1, 1), dilation=(i, 1), padding=(pad, 0), groups=INNER, bias=False
            )
            setattr(self, f"conv{i}", conv)
            setattr(self, f"norm{i}", nn.InstanceNorm2d(INNER, affine=True))
            setattr(self, f"prelu{i}", nn.PReLU(INNER))

    def forward(self, x):
        first = self.prelu1(self.norm1(self.conv1(x)))
        return self.prelu2(self.norm2(self.conv2(torch.cat((first, x), dim=1))))


class Memory(nn.Module):
    def __init__(self):
        super().__init__()
        self.linear = nn.Linear(INNER, INNER)
        self.project = nn.Linear(INNER, INNER, bias=False)
        self.conv = DenseNet()

    def forward(self, x):
        y = self.project(F.relu(self.linear(x)))
        return x + self.conv(y.transpose(1, 2)[..., None])[..., 0].transpose(1, 2)


class GatedMemory(nn.Module):
    def __init__(self):
        super().__init__()
        self.to_u = Projection(INNER, INNER, nn.LayerNorm)
        self.to_v = Projection(INNER, INNER, nn.LayerNorm)
        self.fsmn = Memory()

    def forward(self, x):
        return self.to_v(x) * self.fsmn(self.to_u(x)) + x


class MemoryBlock(nn.Module):
    def __init__(self):
        super().__init__()
        self.conv1 = nn.Sequential(nn.Conv1d(DIM, INNER, 1), nn.PReLU())
        self.norm1 = ChannelNorm(INNER)
        self.gated_fsmn = GatedMemory()
        self.norm2 = ChannelNorm(INNER)
        self.conv2 = nn.Conv1d(INNER, DIM, 1)

    def forward(self, x):
        y = self.norm1(self.conv1(x.transpose(1, 2)))
        y = self.gated_fsmn(y.transpose(1, 2)).transpose(1, 2)
        return self.conv2(self.norm2(y)).transpose(1, 2) + x


class Blocks(nn.Module):
    def __init__(self):
        super().__init__()
        self.layers = nn.ModuleList([Attention() for _ in range(BLOCKS)])
        self.fsmn = nn.ModuleList([MemoryBlock() for _ in range(BLOCKS)])

    def forward(self, x):
        for attention, memory in zip(self.layers, self.fsmn, strict=True):
            x = memory(attention(x))
        return x


class Inner(nn.Module):
    def __init__(self):
        super().__init__()
        self.mossformerM = Blocks()
        self.norm = nn.LayerNorm(DIM, eps=1e-6)

    def forward(self, x):
        return self.norm(self.mossformerM(x))


class Middle(nn.Module):
    def __init__(self):
        super().__init__()
        self.intra_mdl = Inner()
        self.intra_norm = nn.GroupNorm(1, DIM, eps=1e-8)

    def forward(self, x):
        return self.intra_norm(self.intra_mdl(x.transpose(1, 2)).transpose(1, 2)) + x


class Positions(nn.Module):
    def __init__(self):
        super().__init__()
        self.scale = nn.Parameter(torch.ones(1))
        self.register_buffer("inv_freq", torch.zeros(DIM // 2))

    def forward(self, n):
        angles = torch.arange(n, device=self.inv_freq.device, dtype=self.inv_freq.dtype)[:, None] * self.inv_freq
        return torch.cat((angles.sin(), angles.cos()), dim=-1).T * self.scale


class MaskNet(nn.Module):
    def __init__(self):
        super().__init__()
        self.norm = nn.GroupNorm(1, DIM, eps=1e-8)
        self.conv1d_encoder = nn.Conv1d(DIM, DIM, 1, bias=False)
        self.pos_enc = Positions()
        self.mdl = Middle()
        self.conv1d_out = nn.Conv1d(DIM, DIM * VOICES, 1)
        self.conv1_decoder = nn.Conv1d(DIM, DIM, 1, bias=False)
        self.prelu = nn.PReLU()
        self.output = nn.Sequential(nn.Conv1d(DIM, DIM, 1), nn.Tanh())
        self.output_gate = nn.Sequential(nn.Conv1d(DIM, DIM, 1), nn.Sigmoid())

    def forward(self, x):
        """(1, DIM, frames) -> one mask for each voice, (VOICES, DIM, frames)."""
        x = self.conv1d_encoder(self.norm(x))
        x = self.prelu(self.mdl(x + self.pos_enc(x.shape[-1])))
        x = self.conv1d_out(x).reshape(VOICES, DIM, -1)
        return F.relu(self.conv1_decoder(self.output(x) * self.output_gate(x)))


class Encoder(nn.Module):
    def __init__(self):
        super().__init__()
        self.conv1d = nn.Conv1d(1, DIM, KERNEL, stride=KERNEL // 2, bias=False)

    def forward(self, x):
        return F.relu(self.conv1d(x))


class MossFormer2(nn.Module):
    def __init__(self):
        super().__init__()
        self.enc = Encoder()
        self.mask_net = MaskNet()
        self.dec = nn.ConvTranspose1d(DIM, 1, KERNEL, stride=KERNEL // 2, bias=False)

    def forward(self, audio):
        """``audio`` (samples,) at 16 kHz -> (VOICES, samples)."""
        n = audio.shape[-1]
        x = self.enc(audio.reshape(1, 1, n))
        out = self.dec(x * self.mask_net(x))[:, 0]
        return F.pad(out, (0, max(0, n - out.shape[-1])))[:, :n]


def load(path, device):
    state = torch.load(path, map_location="cpu", weights_only=True)["model"]
    model = MossFormer2()
    # The one rotary table is stored once for each layer.
    model.load_state_dict({k.removeprefix("module."): v for k, v in state.items()})
    return model.to(device).eval()
