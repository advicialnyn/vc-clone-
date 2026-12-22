# Receivers: other computers and cards that make speech

One Mimvox, the **host**, keeps the voices, books, texts and results. A **receiver** is Mimvox on another computer, or a
second graphics card of the same one, that only makes blocks of speech for a host. A **block** is one call of one voice
model: a piece of text, the voice's clip and the settings go there, a WAV comes back. Everything else stays on the host:
splitting, order, the judge that has odd segments made again, voice conversion, the mark, joining and files.

```mermaid
flowchart LR
    subgraph HOST["Host"]
        E["Engine<br/>lanes.py"] -- "one lane" --> L["its own models"]
        E -- "JSON lines, one process per receiver" --> K["mimvox-server link"]
    end
    K <-- "TCP, Noise_NNpsk0" --> R
    subgraph RECV["Receiver"]
        R["the app in receiver mode<br/>or mimvox-server receive"] -- "engine protocol" --> B["Engine<br/>block.synth"]
    end
```

## Pairing

- The receiver listens on TCP port **7862** and makes a **code** once: 130 random bits, 26 characters of Crockford's
  base32, shown in groups. It stays the same until the user makes a new one, which cuts off every host.
- The host is given one line, the **address**: `mimvox://<host>:<port>/<code>`. Case, spaces and hyphens in the code do
  not matter. An IPv6 host is in brackets.
- The connection is `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s` with the code's bits, stretched to 32 bytes by BLAKE2s with
  the label `mimvox receiver 1`, as the key. Without the code nothing but the port is seen: the receiver closes the
  connection without an answer. The code is never logged and never sent.
- One host at a time. A second one gets `busy` with the first one's name.

## Frames

After the handshake every message is a `u32` length (big endian) and that many bytes, sealed in Noise messages of at
most 65,535 bytes. The first byte is the kind: `0` a JSON object (`Message` in `crates/receivers/src/wire.rs`), `1` a
piece of the file announced last (at most 1 MiB). A JSON message is at most 1 MiB; more ends the connection.

| Host sends | Meaning |
| --- | --- |
| `hello` | `protocol`, `app`, `name` |
| `run` | `id`, `op`, `params`, `files`: `[{"role","name","sha256","size"}]` |
| `file` | `sha256`, `size`; its bytes follow |
| `cancel` | `id` |
| `ping` | |

| Receiver sends | Meaning |
| --- | --- |
| `hello` | `protocol`, `app`, `name`, `system`, `state` |
| `state` | `device`, `models`, `busy`: again whenever they change |
| `need` | `id`, `sha256` of the files it does not hold |
| `file` | a result; its bytes follow, then `done` |
| `done` | `id`, `result`, `files` |
| `error` | `id` (or null), `code`, `message`, `reason`; codes of the engine, plus `busy`, `protocol` |
| `pong` | |

- Another `protocol` number is refused with `error`, `code: "protocol"` and both app versions.
- Each side sends `ping` after 10 s of silence and gives the connection up after 30 s without a byte.
- A receiver keeps files by their hash in a folder of its own under `<data>/tmp/receiver`, at most 2 GiB, and deletes the
  folder when the connection ends and when it starts. A name from the host is only a label: it is checked against a fixed
  list (`reference.wav`, `reference_<lang>.wav`, `reference.omnivoice.json`, `timbre.wav`) and never makes a path.
- Texts and voices are never written to a receiver's log.

## Engine methods of a receiver

- `block.synth`: `{"backend","text","lang","reference","params":{...},"out"}`, `params` as `SynthParams` without paths,
  `timbre` a path of its own. Answers `{"path","duration_s","elapsed_s","device"}` when the block is done. A request, not a job.
- `block.cancel`: `{"id"}` of the request.
- `block.state`: `{"device","models":[{"id","status"}],"busy"}`, and from then on the event `block.state` with the same
  data whenever it changes.
- They are for the receiver's own listener (`internal` in `methods.json`): `POST /rpc` answers `not_found` for them, and
  the API's description and the MCP server leave them out.
- A receiver works for one block at a time. While its own generation slot is taken it answers `busy`.

## The link

`mimvox-server link` is one worker process of the host's engine per receiver, driven by `workerproc.WorkerClient`: JSON
lines, `{"id","op",...}` in, `{"id","ok","result"}` or `{"id","ok":false,"code","error","reason"}` out, `cancel` and
`quit` without an answer. The address comes on stdin with the first line, `{"address":"mimvox://..."}`, never on the
command line, where other users of the computer could read it. The engine finds the program in `MIMVOX_LINK`, set by
whoever starts the engine.

- `{"event":"ready"}` once it runs, before it is connected. It connects by itself, again after 1, 2, 4 ... 30 s.
- `{"event":"state","connected":true,"name","app","system","device","models","busy"}` and
  `{"event":"state","connected":false,"reason"}`, `reason` one of `unreachable`, `refused` (wrong code), `protocol`,
  `busy`, `lost`.
- `synth`: `{"backend","text","lang","reference","params","out"}` with paths of the host. The link sends what the
  receiver lacks, and writes the WAV to `out` only when it is whole and its hash is right.
- A block whose connection breaks fails with `code: "lost"`. The link never repeats a block; the engine decides.

## Lanes

`lanes.py` decides where a block is made. `Lanes.synthesize(backend, text, lang, reference, params)` has the signature of
`TtsBackend.synthesize` and returns when the block is on disk. `Lanes.width(backend, lang)` says how many blocks to ask
for at once, 1 without a usable receiver. With a width of 1 everything runs as it did before receivers.

- A lane is usable for a block when its receiver is connected, turned on, and has the model `ready` or `idle`.
- **Order.** Callers ask for up to `width` blocks at once and use them in the order of the text.
- **Never slower.** Each lane's speed is measured on its own blocks (seconds of work for a character of text). A block
  goes to a lane only when it should be done there sooner than by waiting for a faster lane. A block still running on a
  slow lane when a faster one is free is started there too; the first to finish is used, the other cancelled.
- **Never lost.** A block that fails on a receiver is made on another lane, in the end on the host. A failure on a
  receiver never fails a job, and a lane that failed rests for 30 s, then twice as long each time, up to 10 minutes. Only an error that the
  host would give too (`bad_request`) is passed on.
- **The host's own card** is a lane as well. When the host runs the model on the processor and a receiver has it on a
  graphics card, the host's lane is only the last resort, so it does not load the model for nothing.
- Pause, cancel and quitting stop the blocks on every lane.
- Training stays on the host.

A second card of the same computer is a receiver too: `mimvox-server link` with the address `mimvox-card://<n>` starts
an engine of its own that sees only card `n`, with `<data>/cards/<n>` as its data folder, and speaks to it directly.

## Methods and events of a host

- `receivers.list`: `{"receivers":[{"id","address","name","on","connected","reason","by","system","device","models","busy","blocks","speech_s"}],"cards":[{"address","name"}]}`,
  the address without its code, `by` the other host when `reason` is `busy`. `blocks` and `speech_s` count since the
  engine started. `cards` are the graphics cards of this computer that the engine does not use itself.
- `receivers.add` `{"address"}`, `receivers.set` `{"id","on"?,"name"?}`, `receivers.remove` `{"id"}` answer the same list.
- Event `receivers` with that list, whenever a connection or a state changes.
- Kept in `<data>/receivers.json`, readable by its owner only, because it holds the codes.

## Commercial mode

Until the licence says how other computers count, receivers are off in Commercial mode on both sides: the host uses its
own models only, the app says so, and a receiver does not listen.

The Mac App Store build has no receivers, on neither side: its encryption statement to Apple covers HTTPS and the
licence's signature only, so `crates/receivers` is not compiled into it.
