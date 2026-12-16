# Test of the licence mark

Can the licence number still be read from the sound after somebody copies, converts or uploads it? Tested on
16 December 2026 with recordings of 40 readers.

In short:

- From one minute of speech the number was read in all 40 clips after MP3, AAC, Opus at 64 kbit/s, quiet music and
  YouTube, and in 39 of 40 after Opus at 48 kbit/s. It is less sure with 20 seconds and mostly fails with 10.
- No wrong number was named in any test, and speech without a mark gave none.
- The mark is evidence. It is not a lock and not proof of copyright, and somebody with the skill can remove it.

## What the mark is

Speech made with Mimvox carries a number twice: in the file's tag and in the sound. Under a commercial licence it is
the licence number, otherwise 0, "Mimvox, no licence". Anybody can read, change or remove a tag. The mark in the
sound is harder to lose by accident, and this page is about that one.

The mark makes 70 narrow bands of the sound (300 Hz to about 7 kHz) up to 0.5 dB louder or quieter, in a pattern that
repeats every 1.92 seconds. It only scales what is there, so pauses stay silent. The change is on average 28 dB below
the speech (27 to 31 dB over the 40 readers).

It is for one case: somebody uses your recording as theirs, and you want to show that it was made under your licence.
It does not stop the copying, and it does not find copies for you. You need a copy of the sound to check.

## When a number counts as read

The reader always has a likeliest number, also for sound without a mark. The app names it only above two limits:

| Limit | What it says | At least | Highest without a mark | Highest of a wrong number in marked speech |
| --- | --- | ---: | ---: | ---: |
| Height | how far the number is above the average number | 6.0 | 4.88 | 8 or more |
| Lead | how far it is above the next number | 1.8 (2.0 in the search for another speed) | 1.13 | 1.22 |

Both are in standard deviations of chance. In marked speech only the lead protects against a wrong number.

**Named** in the tables means over both limits. **Likeliest** means that the right number came first, whether or not
it was over the limits. The app does not show a number that is only the likeliest, so **Named** is the result.

The limits are used in two ways, and each table says which:

- **One window:** the whole clip is judged once. This is what `bench.py run` and `bench.py youtube-read` do.
- **Whole reader:** as in the app, which judges windows of 17, 29 and 58 seconds and of 10 minutes, and names every
  number that is over the limits in one of them. The tables with this rule leave out the app's search for another speed,
  which only runs when nothing was found.

## What was tested

- **Speech:** the 40 readers of LibriSpeech's `dev-clean` set, English audiobook recordings at 16 kHz. They are people,
  not voices made by Mimvox.
- **Clips:** the first 60 seconds of every reader, each with another random number, marked sentence by sentence as the
  app does it, at 44.1 kHz and at the strength that the app uses.
- **Programs:** ffmpeg 7.1.1 with its own AAC encoder, LAME 3.100 for MP3 and libopus 1.5.2, on a Mac with Apple
  silicon.

## Copies and conversions

40 clips of 60 seconds for each row. Rule: one window.

| Change | Named | Likeliest | Lowest lead of a right number |
| --- | ---: | ---: | ---: |
| None | 40 | 40 | 3.16 |
| MP3, 128 kbit/s | 40 | 40 | 3.57 |
| MP3, 64 kbit/s | 40 | 40 | 2.37 |
| AAC, 128 kbit/s | 40 | 40 | 3.28 |
| AAC, 96 kbit/s | 40 | 40 | 2.82 |
| Opus, 64 kbit/s | 40 | 40 | 3.30 |
| Opus, 48 kbit/s | 39 | 40 | 0.97 |
| AAC 128, then Opus 64 | 40 | 40 | 2.83 |
| Music 15 dB below the voice, then AAC 128 | 40 | 40 | 2.20 |
| Slower, 0.95 times, same pitch | 40 | 40 | 2.11 |
| Faster, 1.053 times, same pitch | 39 | 39 | 2.21 |
| Faster, 1.04 times, higher pitch | 40 | 40 | 3.27 |
| Cut to 10 seconds | 14 | 35 | 0.22 |

No wrong number was named. The music is made by the test itself: chords with a beat.

## How much speech it needs

The first seconds of each of the 40 readers, named by each rule:

| Change | Seconds | Named, one window | Named, whole reader |
| --- | ---: | ---: | ---: |
| AAC, 128 kbit/s | 20 | 37 | 37 |
| AAC, 128 kbit/s | 30 | 40 | 40 |
| Opus, 48 kbit/s | 30 | 38 | 40 |
| Opus, 48 kbit/s | 60 | 39 | 40 |
| Opus, 48 kbit/s | 90 | 40 | 40 |
| Opus, 48 kbit/s | 120 | 40 | 40 |

The whole reader can name more, because a shorter window inside the clip can be clearer than all of it.

**Use at least 60 seconds of speech, and 90 seconds when the copy is strongly compressed.** Pauses do not count as
speech. All 40 of 40 is not a promise: with 40 clips, a miss in up to about 7 of 100 cases could stay unseen.

## YouTube

The 40 clips were uploaded as one private video of 41 minutes, with the sound as AAC at 256 kbit/s. The owner then
downloaded it from YouTube Studio. That copy was encoded by YouTube: AAC-LC, 128 kbit/s, 44.1 kHz, stereo.

| Part of every clip | Clips | Likeliest | Named, one window | Named, whole reader |
| --- | ---: | ---: | ---: | ---: |
| All 60 seconds | 40 | 40 | 40 | 40 |
| First 30 seconds | 40 | 40 | 39 | 40 |
| First 20 seconds | 40 | 39 | 35 | 35 |
| Every 20 seconds (three parts of each clip) | 120 | 119 | 99 | 99 |

The lowest lead with 60 seconds was 3.99. Read as one file of 41 minutes, the app's reader found all 40 marks and no
other number, with each start and end right to about 12 seconds.

Before the upload 37 of 40 were named from the first 20 seconds, so most of the misses come from the short piece and
not from YouTube.

This is one upload and one of YouTube's copies, the one that the owner gets. Not tested: a copy that a stranger
downloads, YouTube's Opus sound, and a video that was downloaded and uploaded again.

## Short pieces in a long file

One marked part inside 10 minutes of other speech, 60 files for each cell, without a conversion. Rule: whole reader.

| Length of the marked part | Named, the rest has no mark | Named, the rest has another licence |
| ---: | ---: | ---: |
| 15 s | 40 of 60 | 42 of 60 |
| 20 s | 52 of 60 | 51 of 60 |
| 25 s | 52 of 60 | 51 of 60 |
| 30 s | 57 of 60 | 57 of 60 |
| 40 s | 60 of 60 | 60 of 60 |

No wrong number was named in these 600 files.

## Two licences in one file

Files of two minutes in which the licence changes after every 1 to 3 sentences, and files with one mark that is weaker
than the app makes it. Rule: whole reader.

| File | Files | Files with at least one right number | Licences found | Wrong numbers |
| --- | ---: | ---: | ---: | ---: |
| Two licences in turn | 400 | 400 | 758 of 800 | 0 |
| Three licences in turn | 400 | 391 | 838 of 1,200 | 0 |
| One licence at 20 to 60 % of the app's strength | 400 | 149 | 149 of 400 | 0 |

So a file with one named licence can contain speech of another one that was not heard: that happened in 42 of the 400
files with two licences.

## Speech and music without a mark

| Sound | Windows judged | Highest height | Highest lead | Numbers named |
| --- | ---: | ---: | ---: | ---: |
| 5 hours of speech | 9,260 | 4.75 | 1.07 | 0 |
| The same 5 hours after AAC 128 | 9,260 | 4.81 | 1.00 | 0 |
| 60 minutes of it, each searched at 80 other speeds | 4,800 | 4.41 | 1.12 | 0 |
| 5.4 hours of speech, read at 10 other speeds | 93,383 | 4.88 | 1.13 | 0 |
| 500 music loops, each repeated for 5 minutes, as they are and with the beat fitted to the mark | 1,000 | 4.60 | 0.83 | 0 |
| 150 such loops for 60 seconds at 80 other speeds | 12,000 | 4.66 | 1.04 | 0 |

Rule: the same two limits for every window. The first two rows and the music loops also went through the whole reader.
Music needs its own test because a beat of 125 a minute repeats together with the mark. The reader allows for that.

## Can you hear it?

One listener with headphones heard 20 pairs of 8 seconds, one recording of each pair marked, and had to say which. The
answer was right in 12 of 20. Guessing gives about 10, and 15 or more was set as the limit for "can be heard".

So this listener could not tell them apart reliably. That does not show that nobody can: it was one person, one pair
of headphones and English speech.

## What removes or breaks the mark

- **Somebody who wants to remove it.** The pattern is in the public source code. A person with the skill can remove the
  mark, or add another number, also to sound that Mimvox did not make. The test covers ordinary copying, not attacks.
- **Little speech.** See the tables above. The shortest window in the app is 17 seconds; a shorter file is judged whole.
- **Speed changes.** The app tries 0.9 to 1.1 times the speed, and only when it found nothing at the normal speed, on
  one minute at the start, the middle and the end. It misses larger changes, a speed that keeps changing, and a
  changed part elsewhere in a long file.
- **Not tested:** recording the sound again with a microphone, louder music or noise over the voice, noise removal,
  voice changers, separating the voice from music, bit rates lower than in the table, and platforms other than YouTube.

## Other marks that were tried

Both were tried with the same speech and the same numbers, which our own code put into them and read back. Few clips
were used, because neither came near what was needed. The results say nothing about other uses of these marks.

| Mark | What happened | Clips |
| --- | --- | ---: |
| AudioSeal 0.2.1 | At full strength, 29.5 dB below the speech, a listener heard it in 18 of 20 pairs, as a hum in the pauses. The right number came first in 8 of 8 clips after AAC 96, 7 of 8 after Opus 48, 5 of 8 with music and 5 of 8 cut to 10 seconds. The wrong numbers looked as sure as right ones. Made to follow the loudness of the speech, so that it is harder to hear, it gave at most 4 of 8 | 8 |
| WavMark 0.0.3 | Adding it took 0.38 to 0.47 seconds for a second of sound; the limit was 0.1. Our reader found no right number, even in unchanged sound. We did not look for the reason, so the fault may be in how we read it | 2 |

Mimvox's own mark takes about 0.001 seconds for a second of sound and needs no model.

## Repeat the test

You need [uv](https://docs.astral.sh/uv/), ffmpeg with LAME and libopus, and LibriSpeech's `dev-clean.tar.gz` from
[openslr.org/12](https://www.openslr.org/12). Unpack it so that `WORK/speech/LibriSpeech/dev-clean` exists, where
`WORK` is any folder outside the repository. Then, in the repository:

```
uv run tools/mark/bench.py run WORK
uv run tools/mark/bench.py unmarked WORK --hours 5
uv run tools/mark/bench.py youtube WORK
uv run tools/mark/bench.py youtube-read WORK FILE
uv run tools/mark/bench.py listen WORK
```

- `run` makes the table of copies and conversions. It took 54 minutes. Its `right` is **Likeliest** here.
- `unmarked` makes the first three rows of the table without a mark. It took 13 minutes on 15 cores.
- `youtube` writes `WORK/youtube.mp4`. Upload it, download it again, and give that file to `youtube-read`, which judges
  60 and 20 seconds of every clip.
- `listen` writes `WORK/listen/index.html`, the blind test.

The clips and numbers are the same in every run. The other tables come from short scripts around the same code
([`loudmark.py`](../engine/src/mimvox_engine/loudmark.py)) that are not in the repository: the lengths, 30 seconds from
YouTube, parts of a long file, several licences, weak marks, the 10 other speeds and the music loops.

## What the numbers do not say

- **"No mark found" does not mean that Mimvox was not used.** The piece can be too short, or the mark damaged or
  removed.
- **A number is evidence, not proof.** It says that the sound carries this licence number. It does not say who owns the
  rights to the text, the voice or the recording, and it can be added by somebody else. Keep your project files and the
  dates of your originals too.
- **Only English, only read speech, only people's recordings.** Other languages, lively or shouted speech, singing and
  the voices that Mimvox makes were not measured.
- **The limits were chosen with the same set of recordings** that the tables use. Other speech can behave differently.
- **40 clips are a small sample,** and the blind test had one listener.

## Data

[LibriSpeech](https://www.openslr.org/12) by Vassil Panayotov, Guoguo Chen, Daniel Povey and Sanjeev Khudanpur, from
LibriVox's public domain audiobooks, licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). For the
test the recordings were cut, joined, marked and converted. None of them is in this repository.
