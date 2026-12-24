# Receivers: other computers and cards that make speech

One Mimvox, the **host**, keeps the voices, books, texts and results. A **receiver** is Mimvox on another computer, or a
second graphics card of the same one, that only makes blocks of speech for a host. A **block** is one call of one voice
model: a piece of text, the voice's clip and the settings go there, a WAV comes back. With a trained voice the receiver
can give the block the sound of that voice as well. Everything else stays on the host: splitting, order, the judge that
has odd segments made again, the native accent, the mark, joining and files.

```mermaid
flowchart LR
    subgraph HOST["Host"]
        E["Engine<br/>lanes.py"] -- "one lane" --> L["its own models"]
        E -- "JSON lines, one process per receiver" --> K["mimvox-server link"]
    end
    K <-- "TCP or QUIC, Noise_NNpsk0" --> R
    subgraph RECV["Receiver"]
        R["the app in receiver mode<br/>or mimvox-server receive"] -- "engine protocol" --> B["Engine<br/>block.synth"]
    end
```

## Pairing

- The receiver listens on TCP port **7862** and makes a **code** once: 130 random bits, 26 characters of Crockford's
  base32, shown in groups. It stays the same until the user makes a new one, which cuts off every host.
- The host is given one line, the **address**: `mimvox://<host>:<port>/<code>`. Case, spaces and hyphens in the code do
  not matter. An IPv6 host is in brackets. The code alone is an address too, for a receiver at the
  [meeting point](#through-routers-and-firewalls).
- The connection is `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s` with the code's bits, stretched to 32 bytes by BLAKE2s with
  the label `mimvox receiver 1`, as the key. Without the code nothing but the port is seen: the receiver closes the
  connection without an answer. The code is never sent, and never logged, with one exception:
  `mimvox-server receive` prints the address with the code on its standard output on purpose, so a container's log has it.
- One host at a time. When a second one has said `hello`, the first is pinged: if a byte comes within 7 s, the second
  gets `busy` with the first one's name as `message`; if not, it takes the place, so that a host whose network changed
  gets back in at once.
- The code is in `<data>/receiver.json`, `{"code"}`, readable by its owner only; the app and `mimvox-server receive`
  share it.

- The receiver looks itself whether its firewall lets others in, before anybody connects, and says so (`firewall.rs`).
  Windows: the rules for this program and port in the kind of network it is in. **Allow** in the app adds one rule, for
  private networks only, through the administrator question of Windows; in a public network the app opens the network
  settings instead. macOS: the state of the application firewall. Linux: whether ufw is on, or firewalld without the port
  open. What cannot be read is not mentioned; the host's `reason` covers it. `mimvox-server receive` says the same and
  changes nothing.

## Through routers and firewalls

A receiver in another network is reached without an open port: a small server, the **meeting point**, tells both sides
the other's outside address, both send UDP packets there at once, so that each router takes the other's for answers, and
QUIC runs on the same socket. The meeting point only introduces: it never carries the connection, and when no packet gets
through there is no connection.

- Its address is `MEETING` in `crates/receivers/src/through.rs`, set by `MIMVOX_MEET` (`host:port`) when Mimvox is
  built; the same variable at the start names another one, or none when it is empty. Without one nothing below runs.
- A receiver is there while it listens. The link tries the port and this way at once, the port 0.5 s ahead, and keeps the
  one that connects first. With the code alone there is only this way.
- The host asks the meeting point only with the licence, as the engine starts no link to another computer without it. A
  second graphics card never asks it.
- Four keys come from the code as the key of Noise does, with the labels `mimvox receiver room 1` (its first 16 bytes are
  the **room**), `... seal 1`, `... punch 1` and `... quic 1`. The meeting point learns the room only, and cannot find the
  code from it.

**Packets.** UDP, all numbers big endian. Each begins with `01 6d 76 78` and a kind.
`crates/receivers/src/through/packets.txt` has one of each; the server is tested with the same file.

| Kind | From, to | After the kind |
| --- | --- | --- |
| 1 here | receiver, meeting point | room (16), cookie (16), length (1), sealed (at most 200) |
| 2 find | host, meeting point | the same |
| 3 cookie | meeting point | cookie (16), address and port the question came from (16 + 2, as in `peer`) |
| 4 waiting | meeting point, to `here` | |
| 5 nobody | meeting point, to `find` | |
| 6 peer | meeting point, to both | address (16, IPv4 as `::ffff:a.b.c.d`), port (2), what the other one sealed |
| 7 knock, 8 heard, 9 go | one side, the other | 16 bytes of BLAKE2s of the punch key, the kind, the side (host 1, receiver 0) and the attempt |

- `here` and `find` are filled with zeros to 256 bytes and no answer is longer, so the meeting point multiplies no flood.
  It answers a wrong cookie with the right one and does nothing else, so nobody registers with a forged address.
- **Sealed**: a nonce (12) and ChaCha20-Poly1305 with the seal key, the side as associated data, of an attempt (16 random
  bytes of the host, zeros from the receiver) and up to 8 addresses (16 + 2 each) inside its own network. With them two
  computers behind one router find each other.
- The receiver sends `here` every 15 s, as routers forget a UDP address after 20 s or more. The meeting point forgets a room
  after 50 s. A receiver that hears nothing asks again after 0.5, 1, 2 ... s, each address of the server's name in
  turn, says so after 3.5 s, and after 15 s begins anew with a new socket and a new question for the name.
- The host asks for at most 4 s, and twice more once it has its answer, as the `peer` to the receiver may be lost. Then
  both sides knock at every address of the other ten times a second for at most 8 s and answer a knock with `heard`. The
  host takes the first address it has `heard` from and says `go` there.
- After 8 s without a way the two try [many ports](#many-ports).
- An attempt counts once: the receiver keeps the last 256 and works on 8 at most at once.
- QUIC needs no certificates: the receiver's Ed25519 key is made from the QUIC key, and the host takes no other. Inside is
  one stream with the frames below, Noise included, as over TCP. Once it is open, the receiver takes no other connection on
  that socket.

### Many ports

Some networks, mostly of phones, give another outside port for each destination. The port that the meeting point sees is
then not the one the other side has to send to. When the way above has failed, both sides meet once more, in a room and
with an attempt made from the punch key and the attempt before:

1. **Is this network strict?** Each side asks from 4 new sockets at the meeting point's port and at the one after it.
   Each answer says which address the question came from. If a socket has two different ones, the network is strict. The
   second port answers every question like that and does nothing else. Without its answer a network counts as not strict.
2. Both say so to each other in the sealed part: a strict side gives the up to 8 addresses it was seen with, the other
   one none. This is done only now because only fresh ports help: such networks often give them one after another.
3. **One side strict:** it opens 256 sockets and knocks from each in turn at the other side's outside address. The other
   side knocks from its one socket at up to 512 ports from 1500 below to 1500 above those that were seen, then at random
   ones. Each side sends 250 packets a second, 2048 at most, for at most 10 s. The first knock that is heard ends the
   guessing. Knock, `heard` and `go` are the same as above, so an answer from a guessed port counts only with the code.
   The socket that met keeps the way, the others are closed.
4. **Both strict or none:** there is no way.

- A computer has 256 such sockets once at a time, and fewer where a program may open few files (a quarter of its limit,
  which is 64 sockets for an app on macOS; they miss random ports in 13 % of the tries). A host that gave up tries this
  again after 10 minutes at the earliest; the way above it tries each time.
- The knocks go only to the address that the meeting point and the sealed part both name.
- **Not seen:** a network that changes the port with the address but not with the port. A meeting point at a second address
  would see it.

Measured between two providers in network namespaces, 40 ms there and back, half of the runs with 2 % loss on each line,
12 runs of each kind and side:

| Outside ports of the strict network | Connected | After the two met again | Knocks of the other side |
| --- | --- | --- | --- |
| one after another | 48 of 48 | 0.3 to 0.8 s | 10 to 109 |
| random | 48 of 48 | 0.4 to 3.9 s | 27 to 895 |

It begins after the 8 s of the first way, so such a pair is connected 9 to 13 s after the start. Where nothing gets
through, it ends after 2048 knocks and 10 s. On real networks, a home router and a phone's hotspot, only a trial program
with the same method was measured: one socket on each side never connected (3 tries), many ports did in 3 of 3 tries,
after 20 to 43 knocks.

**What the meeting point and the network can do.** The meeting point sees the outside addresses, the times and the room.
Whoever knows a room, which is the meeting point and those who read the network on the way, can take the receiver's place there
and so keep the two apart. Without the code they can neither read an address inside the network, nor connect, nor
listen.

**What each side knows.** `Standing` of a receiver: not asked yet, known, no answer from the meeting point, or the last
host did not get through. The app shows the code alone only while it works. The link has the reasons `no_way`,
`no_server` and `unreachable`, see below.

## Frames

Every Noise message goes behind its length, a `u16` (big endian). Both messages of the handshake have an empty payload,
48 bytes; it ends after 10 s. The first of them can be a repeat of one that was listened to, so the host sends a `ping`
right after the handshake, and the receiver takes the code as proven once it has opened that.

After the handshake every message is a `u32` length (big endian) and that many bytes, sealed in Noise messages of at
most 65,535 bytes. The first byte is the kind: `0` a JSON object (`Message` in `crates/receivers/src/wire.rs`), `1` a
piece of the file announced last (at most 1 MiB); other messages may come between two pieces. A JSON
message is at most 1 MiB; more ends the connection.

| Host sends | Meaning |
| --- | --- |
| `hello` | `protocol`, `app`, `name`, `session`: random, the same as long as the link runs |
| `run` | `id`, `op`, `params`, `files`: `[{"role","name","sha256","size"}]` |
| `file` | `sha256`, `size`; its bytes follow |
| `cancel` | `id` |
| `got` | `id`: it has the answer to that block; until then a receiver that takes blocks ahead keeps it |
| `bye` | it ends the connection itself, so nothing is kept for it |
| `ping` | |

| Receiver sends | Meaning |
| --- | --- |
| `hello` | `protocol`, `app`, `name`, `system`, `state`, `ahead`: how many blocks it takes beside the one it works on |
| `state` | `device`, `models`, `busy`, `converts`: again whenever they change |
| `need` | `id`, `sha256` of the files it does not hold |
| `file` | a result; its bytes follow, then `done` |
| `done` | `id`, `result`, `files` |
| `error` | `id` (or null), `code`, `message`, `reason`; codes of the engine, plus `busy`, `protocol` |
| `pong` | |

- **Ahead.** A receiver whose `hello` has `ahead` takes that many `run` more while it works, and makes them one after
  another in the order they came. A host that sends a `session` is given each result as soon as it is made, and a `cancel`
  of a block that has not begun is answered at once. Without either of the two, as with an earlier Mimvox on one side,
  there is one block at a time and a second `run` gets `busy`. When the block a file was asked for with is cancelled,
  `need` asks for it again with another one.
- **A break.** What a host with a `session` has left at a receiver, blocks, clips and trained voices, waits for it for
  2 minutes: the receiver goes on with the blocks, and the host sends the same `run` again and gets only what it lacks,
  also an answer that was on its way when the connection broke. So no block is made twice, nor one that ended the engine. It
  waits for no other host: one that comes meanwhile gets the place. After a `bye` nothing is kept.
- Another `protocol` number is refused with `error`, `code: "protocol"` and both app versions.
- The `message` of `busy` is the name of the first host, that of `protocol` the receiver's version of Mimvox.
- Each side sends `ping` after 10 s in which it sent nothing and gives the connection up after 30 s without a byte.
- A receiver keeps files by their hash in a folder of its own under `<data>/tmp/receiver`, at most 2 GiB, and deletes the
  folder when the session ends, when helping is turned off or Mimvox closes, and what a crash left when it starts. A name from the host is only a label, one for each role: `reference`
  is `reference.wav`, `prompt` is `reference.omnivoice.json`, `timbre` is `timbre.wav`. Another one is refused, and none
  makes a path. A file is at most 64 MiB.
- **A trained voice** goes over with `run`, `op: "voice"`, `params` `{"sha256","size"}` of the whole and its parts as
  `files`: role `voice`, named `0`, `1` and so on, each 4 MiB but the last, together at most 1 GiB. `need` names the parts
  that are missing, `done` comes once all are there. It waits for no block and no block waits for it: clips go between two
  parts, and a break costs only the part on its way. `op: "forget"` deletes the trained voices at once. A receiver keeps at
  most 2 GiB of them, and its engine lets go of one in its memory when the session ends.
- What is sent of a trained voice is `voicefile.py`'s own file, in the layout of safetensors: the numbers of the network and
  of its index and a few settings, no name, no date, no recording. **A receiver never opens a pickle or a FAISS index that
  came over the network**: it reads numbers of known kinds and lengths, takes only settings an RVC voice can have, and builds
  the network and the index from them.
- The host picks the clip that speaks (`reference_<lang>.wav` or `reference.wav`) and sends it as `reference.wav`, with its
  transcript as `reference.omnivoice.json`. The same clip keeps its path and time on the receiver, which are the key of the
  model's prompt cache.
- A block is `run` with the `op` `synth` and the `params` of `block.synth` without `reference`, `timbre` and `out`; the
  `voice` of `convert` is the hash of a trained voice. When that is not there, the block comes back without its sound. `need` comes
  only when something is missing. The one file of `done` has the role `out`. A `cancel` ends in `error` with
  `code: "cancelled"`, or in `done` when the block was ready before. While `state` has no models, as before the
  receiver's engine has started, `run` gets `not_ready`.
- Texts and voices are never written to a receiver's log.

## Engine methods of a receiver

- `block.synth`: `{"backend","text","lang","commercial","reference","params":{...},"timbre"?,"convert"?,"out"}`, `params`: `temperature`, `quality`,
  `duration_factor`, `first`, `reference_text`, `style`. Answers `{"path","duration_s","elapsed_s","device"}` when the block is
  done, `elapsed_s` without the loading of the model. A request, not a job. As it comes from another computer, `lang` is
  letters and hyphens only, `quality` is `best` or `fast`, `style` one plain word, and numbers are in range; else it is a
  `bad_request`.
- `convert`, `{"voice","index_rate","pitch"}`, gives the block the sound of a trained voice of the host with the settings
  the host would use. The answer then has `converted`, and `elapsed_s` counts the conversion. A conversion that fails is no
  error: the block comes as it was made, `converted: false`, and the host converts it. `trouble` says why the host had
  better do that for a while: `memory`, also when the speech model had to leave the memory for the converter, `failed`, or
  `voice` when the voice is not there. `block.forget` lets go of such a voice in the memory.
- A receiver never writes down what a clip says, so it needs no Whisper: a block of a model that needs the text, without it,
  is a `bad_request`, and so is one whose transcript no Mimvox writes. The engine makes a transcript that came with a clip
  valid for the clip's new time.
- Sound longer than 10 minutes, or 5 in 48 kHz stereo, is not read: as a clip it is a `bad_request`, as a finished block the
  host makes that block itself.
- `block.cancel`: `{"id"}` of the request. The cancelled `block.synth` answers `cancelled` once the slot is free. The
  `block.*` requests are begun in the order they come in.
- `block.state`: `{"device","models":[{"id","status"}],"busy","converts"}`, and from then on the event `block.state` with the same data
  when it changes. `device` is the card's name, or `cpu`; `status` is `ready`, `idle`, `loading` or `paused`; `busy` means the
  receiver's own work, not a host's block. `converts` is `ready`, or `missing` without the Voice training part.
- They are for the receiver's own listener (`internal` in `methods.json`): `POST /rpc` answers `not_found` for them, and
  the API's description and the MCP server leave them out.
- The engine of a receiver works for one block at a time. While its own generation slot is taken it answers `busy`.

## The link

`mimvox-server --data-dir <data> link` is one worker process of the host's engine per receiver, driven by `workerproc.WorkerClient`: JSON
lines, `{"id","op",...}` in, `{"id","ok","result"}` or `{"id","ok":false,"code","error","reason"}` out, `cancel` and
`quit` without an answer. The address comes on stdin with the first line, `{"address":"mimvox://...","commercial"}`, never on the
command line, where other users of the computer could read it. The engine starts it as
`<program> --data-dir <its data folder> link`, the program being the one named in `MIMVOX_LINK`, set by whoever starts
the engine.

- `{"event":"ready"}` once it runs, before it is connected. It connects by itself, again after 1, 2, 4 ... 30 s.
- `{"event":"state","connected":true,"name","app","system","device","models","busy","ahead"?,"converts"?}` and
  `{"event":"state","connected":false,"reason"}`, `reason` one of `refused` (wrong code), `protocol`,
  `busy`, `lost` and those below; with `busy` also `by`, the name of the host it helps, with `protocol` also `app`, the receiver's version.
- A `state` is told only when it differs from the last one. Of a receiver's words the link passes on 32 models, 64
  characters of a name or a code and 300 of an error, without control characters. It reads no more from the receiver while
  64 lines wait for the engine.
- Without a connection the reason says what the network knows, so that the app can say what to do:
  - `closed`: the computer answers that nothing listens there.
  - `firewall`: no answer, or one that there is no way, from a computer that has answered for its address in this network
    (ARP: `/proc/net/arp`, `SendARP`, `arp -n`; IPv4 only). A closed port of Windows is as silent, so it can also be that
    no Mimvox waits there. Not said within 60 s of the end of a connection: the network then still knows a computer that
    was turned off.
  - `unreachable`: nobody answered for the address in this network, or its name is not known: off, asleep or moved.
  - `silent`: no answer from an address outside this network, off or behind a firewall.
  - `no_way`: both sides were at the meeting point and no packet got through.
  - `no_server`: the meeting point does not answer; said with the code alone, or in place of `silent`.
  - With the code alone, `unreachable` says that nobody waits at the meeting point with this code.
  - `not_allowed`: the system of the host refused, by its own firewall or, on macOS, without having asked the network, as
    it does while Mimvox has no permission for the local network.
- `synth`: `{"backend","text","lang","commercial","reference","params","timbre"?,"convert"?,"out"}` with paths of the host. The link sends what the
  receiver lacks, and writes the WAV to `out` only when it is whole and its hash is right.
- `voice`: `{"path"}` of a trained voice to send, answered with `{"sha256"}` once the receiver has all of it. `forget` has
  the receiver delete those it has. Both go beside the blocks.
- A clip goes over as `reference.wav`, the transcript beside it as `reference.omnivoice.json`, and only while its `sig` is
  that of the clip. Clips are hashed again when their time or size changes.
- `cancel` is answered at once with `code: "cancelled"`, without waiting for the receiver. The next block waits in the link
  until the receiver has given its slot back, or goes there at once when the receiver takes blocks ahead.
- A block whose connection breaks fails with `code: "lost"`, at once or, when the receiver takes blocks ahead, unless the
  connection is back within 2 minutes, which is never waited for with a second card, whose connection ends only with its
  engine; so does one asked for without a connection. The link never has a block made twice;
  the engine decides.

## Lanes

`lanes.py` decides where a block is made. `Lanes.synthesize(backend, text, lang, reference, params, turn)` is
`TtsBackend.synthesize` with `turn`, the converter's lock, taken around a block on the host's own card. It returns when the
block is on disk. `Lanes.width(backend, lang)` says how many blocks to ask for at once: one more than the lanes, 1 without a usable receiver;
`Lanes.listeners` are called when it may have changed. With a width of 1 everything runs as it did before receivers.

- A lane is usable for a block when its receiver is connected, turned on, and has the model `ready` or `idle`.
- **Order.** Callers ask for up to `width` blocks at once and use them in the order of the text (`ahead.py`). At most
  `3 * width` are asked for and not used yet, so a slow first block neither stops the other lanes nor fills the disk.
- **Never slower.** Each lane's speed is measured on its own blocks (seconds of work for a character of text). A block
  goes to a lane only when it should be done there sooner than by waiting for a faster lane. A block still running on a
  slow lane when a faster one is free is started there too; the first to finish is used, the other cancelled. A lane not
  measured yet gets a block when it is free, but nobody waits for it: a lane that has made another block meanwhile makes
  the earliest one of the text too. The unmeasured lane finishes its block all the same while the work goes on, so its
  speed is known after it, and so does one that is loading the model. The speed is the middle one of the last three blocks,
  as other work can hold up a single one. A lane that is left out as too slow gets a block now and then only to be measured;
  that block still waits for the lane it would have had. Of short texts of one block each no block ever waits: there a free
  lane makes the same block too, until it has three measures, later after a pause of ten times such a block, and the first
  to finish is used. The other finishes its block to be measured, unless a block, the converter or a training needs that
  computer. A model of the host that is still loading goes on loading for the next text, unless that needs
  another model. Every attempt writes a file of its own.
- **Ahead.** A lane that takes blocks ahead is handed more of them in two cases: when more than 5 % of a block's time goes
  to the way there and back (the middle one of the last three blocks, the time measured here against `elapsed_s`), and
  while made blocks wait for the host's converter. It is then handed about 120 s of its own work, and `Lanes.deeper` tells
  the callers to ask for so many more; `ahead.py` keeps at most 20 made ones beside the usual `3 * width`. A near network
  or a second card with a host that keeps up gets one block at a time. The way is measured again after 10 minutes. A block
  handed over that has not begun is still planned like one that waits: a lane that is free and would have it sooner takes
  it back. A block the work waits for, such as one the judge has made again, is `urgent`: what was handed over is taken
  back and handed over again behind it.
- **Never lost.** A block that fails on a receiver is made on another lane, in the end on the host. A failure on a
  receiver never fails a job, and a lane that failed at a block still waited for rests for 30 s, then twice as long each
  time, up to 10 minutes. After `busy` it rests for 30 s only, after `bad_request` not at all. A broken connection (`lost`)
  is no failure the first time: the lane works on once it is connected again, and may make the same block. Broken again
  before it finished a block, it rests like a failed one, and a block that was on it at two breaks is not given to it
  again. The end of the link's own program counts as such a break. A receiver that is turned off or removed leaves its
  block at once without any failure, and may make it when it is back. Only an error of the host itself ends a job, and
  only when no receiver can make the block. A file that is no whole WAV counts as a failure of the lane. A whole one of a wrong length is
  a bad take of the model, used as one of the host is.
- **The same voice.** Before a clip goes to a receiver the host writes down what it says, where the model needs that. When it
  cannot, the block stays on the host.
- **The host's own card** is a lane as well. When the host runs the model on the processor and a receiver has it on a
  graphics card, the host's lane is only the last resort, so it does not load the model for nothing. That is the one limit
  of "never slower": it takes such a host to be slower than any card. It helps all the same when its speed is known, from
  speech it made in the last 10 minutes, and is not worse than a receiver's. A model that is quicker on a Mac's processor
  than on its graphics card counts as one on a card. A receiver that answers with `device: "cpu"`, because its card had no
  room for the model, counts as one without a card for that model until it answers otherwise. It tries its card again with
  the first block after 5 minutes.
- **Trained voices.** `lanes.synthesize(conversion=)` says what a block still needs, and the lane that made it whether that
  is done. The first block of a work with a trained voice has the voice sent to each receiver that converts, unless it is a
  single short text; the host converts until it is there. Nothing more is sent once the work is over. After `memory` or
  `failed` the host converts for 5 minutes before it asks that receiver again. Dubbing, which first fits a
  sentence to its time, converts on the host.
- **The host's converter first.** What comes unconverted, and every block with the native accent, is converted on the
  host, one at a time and in order. While three made blocks in a row wait for that, the host makes no speech of its
  own, which would only slow the converter down on the same hardware; it does again as soon as fewer wait or no receiver
  is left. The converter then sets the pace of the whole job: receivers wait once `3 * width` blocks are unused.
- **Training** stops a model of the host that is still loading for a block another lane has made.
- Pause, cancel and quitting stop the blocks that are waited for on every lane.
- Training stays on the host.

A second card of the same computer is a receiver too: `mimvox-server link` with the address `mimvox-card://<n>` starts
an engine of its own that sees only card `n` (`CUDA_VISIBLE_DEVICES`, `HIP_VISIBLE_DEVICES` or `ZE_AFFINITY_MASK`), with
`<data>/cards/<n>` as its data folder and the computer's own `runtime.toml`, and the link and a receiver in one process.

## Methods and events of a host

- `receivers.list`: `{"receivers":[{"id","address","name","on","connected","reason","by","system","device","models","busy","blocks","speech_s","trained_voices","converting"}],"cards":[{"address","name"}]}`,
  the address without its code, empty for one known by its code alone, `by` the other host when `reason` is `busy`. `blocks` and `speech_s` count since the engine started. `cards`: the other NVIDIA cards of the
  computer, in the order CUDA numbers them. `trained_voices`: whether trained voices may be sent there; true unless it was
  turned off, and always for a second card. `converting`: null while it is not connected, else `ready`, `sending` (a voice is on its way),
  `missing` (it has no Voice training part), `old` (an earlier Mimvox), `memory` or `failed`; in all but `ready` the host
  converts.
- `receivers.add` `{"address"}`, `receivers.set` `{"id","on"?,"name"?,"trained_voices"?}`, `receivers.remove` `{"id"}` answer the same list.
  With `trained_voices: false` the receiver deletes those it has, and the next block is converted on the host.
  Adding a host and port that are there already gives them the new code and turns them on. A code alone and an address
  with the same code are one receiver, which keeps the address.
- Event `receivers` with that list, whenever a connection or a state changes.
- Kept in `<data>/receivers.json`, readable by its owner only, because it holds the codes. A drive without
  access lists, such as exFAT, cannot keep that; the log then says so.

## Commercial mode

Another computer helps only while the host's engine runs in Commercial mode. A second card of the host needs no licence
and works in both modes. `receivers.allowed` decides it for every client of the engine.

- In Personal mode `receivers.add` of another computer, and `receivers.set` with `on: true` for one, are `bad_request` with
  `reason: "needs_licence"`. The others stay in the list and can be named, turned off and removed. One that is turned on
  has `reason: "needs_licence"` and is not connected. It works again once the engine runs in Commercial mode.
- The mode lasts as long as the engine's process, so a licence that ends stops no running work.
- A receiver may be in either mode and asks for no licence. `commercial` of `block.synth`, which every host sends,
  says what holds for the block: the receiver refuses a model of `licence.BLOCKED` with `reason: "commercial"`, and
  its worker leaves out the stress dictionary of HolosTTS, also when `MIMVOX_STRESS_AUTO` is set there. The number of the
  licence is never sent.
- The engine of a second card runs under the host's licence number, `commercial` in the first line to the link. An engine
  that then says another mode is not used.
- Voices, clips, results, the mark and its number are checked and made on the host, as without receivers.
- The app offers a receiver only the voice models that Commercial mode may use.

The Mac App Store build has no receivers, on neither side: its encryption statement to Apple covers HTTPS and the
licence's signature only, so `crates/receivers` is not compiled into it.
