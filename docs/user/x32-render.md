# x32-render: bounce mixes and stems from a multitrack, faster than real time

`x32-render` plays a multitrack recording through an X32 scene and writes the console's outputs as WAV files: the
main mix, bus stems, the control-room feed, physical outputs. It runs exactly the processing of the live simulator
(`x32-sim`): the same console construction, the same blocks, the same routing and virtual soundcheck. A render is
bit-identical to what the daemon outputs for the same input, just without waiting for a clock (about 36x real time for 32
tracks on an M-series Mac).

```
x32-render --rpp "P&W 2025-10-13 GRACE+ELLY.RPP" --scene rivers-reaper.scn \
           --out mainlr=mix.wav --out bus/01-02=drums.wav --format s24
```

A real 92-minute, 32-track session (44.1 kHz recordings, converted to 48 kHz on the fly):

```
card  1 <- track 3 "KICK" (P&W RECORDING TEMPLATE_1#01.wav) ch1 (at 0.000 s, file from 0.000 s, 5520.000 s)
...
note: REAPER tracks mapped by their hardware outputs (hardware output n = card in n)
note: track 6 "P&W RECORDING TEMPLATE_4#01": muted, skipped
note: track 38 "AMB R": hardware output 33 is beyond card in 32: ignored
note: 21 files (P&W RECORDING TEMPLATE_1#01.wav, ...): 44100 Hz converted to 48000 Hz (64-tap polyphase sinc)
100.0%    5520.0 / 5520.0 s   36.4x real time
scene rivers-reaper.scn: 2117 lines, 8479 values applied, 0 unknown, 0 rejected
routing: virtual soundcheck on, /config/routing REC, 32 strips from card in (0 by virtual soundcheck)
mainlr         peak   -0.74 dBFS  true peak   -0.73 dBTP   -23.2 LUFS  LRA  22.7 LU  -> ./mix.wav
bus/01-02      peak  -14.34 dBFS  true peak  -14.25 dBTP   -35.0 LUFS  LRA  20.7 LU  -> ./drums.wav
rendered 5520.0 s in 151.76 s (36.4x real time, 48000 Hz, 7 engine workers, 4 input threads)
busy: input 80.33 s, engine 150.74 s, output 46.62 s (console built in 0.01 s)
```

Build it with `cargo build --release -p x32-render` (binary `target/release/x32-render`).

## Inputs

The multitrack plays on **card in 1-32** (the X-USB card the DAW plays into in the live simulator).

| Option | Meaning |
|---|---|
| `--inputs DIR\|FILES` | WAV files, or every `*.wav` of a folder (repeatable, comma-separated). If every file name carries a distinct track number (`03-Kick.wav`, `12 Vox.wav`, the X32 recorder's `Name_12#01.wav`) that number is the card input; otherwise files take card inputs in name order. Stereo files take two inputs (L, R). |
| `--map card:1=kick.wav,card:3-4=keys.wav,card:5=ovh.wav:2` | Explicit assignment (`:N` picks channel N of a file, `:mix` its mono mix). Names are relative to the first `--inputs` folder. |
| `--rpp project.RPP` | A REAPER project (read only, never written). See below. |

**REAPER projects.** By default (`--rpp-map auto`) tracks are mapped by their **hardware outputs** if any track has
one (with REAPER on the "X32 Simulator" device, hardware output *n* is card in *n*), else by **track order**: the
*n*-th track that has media items plays on card in *n*. Hardware outputs past card in 32 are ignored with a note. Track order matches the usual X32 recording template (one
track per recorded card channel; folder tracks without items do not count; muted tracks keep their number and stay
silent). Force a mapping with `--rpp-map tracks` or `--rpp-map hwout`. Every item of a track is placed on the
timeline with its position, start offset and length (split and edited items play as edited). Not imported, because
the X32 scene does the mixing: fades, item/take/track volume and pan, REAPER FX, envelopes, play rate (noted).
Non-WAV media is skipped with a note.

Everything the importer decided is printed before the render (one `card N <- ...` line per input, plus notes);
`--dry-run` stops there.

**Sample rates.** The console renders at 48 kHz (default) or 44.1 kHz (`--rate 44100`), the X32's two rates.
Files at another rate are converted on the fly (the host-output bridge's 64-tap polyphase windowed-sinc
converter; split items of one recording stay sample-continuous). `--no-resample` turns a rate mismatch into an
error instead. A 44.1 kHz recording rendered with `--rate 44100` needs no conversion and is a little faster.

WAV input: 8/16/24/32-bit PCM and 32/64-bit float, mono to multichannel, RIFF and RF64.

## The scene

`--scene show.scn` is recalled onto the X32 power-on state, exactly like `x32-sim --scene`. Without it the console
is at its power-on state. `--set "/path value"` (repeatable) changes a parameter after the scene, in the scene
file's syntax:

```
--set "/dca/1/on ON" --set "/ch/05/mix/fader -10" --set "/config/routing PLAY"
```

Mind what the scene was saved with: a scene saved at the end of a service often has DCAs or mute groups muted, and
renders as silence until you unmute them with `--set`.

**Virtual soundcheck** is on by default, as in the daemon: card in *N* plays into the channel whose source was
recorded on card out *N* while the scene is in `REC` mode, so a scene saved during the gig plays the multitrack
back on the right channels without editing its routing. `--no-virtual-soundcheck` uses the scene's routing as is
(e.g. with `--set "/config/routing PLAY"`).

## Outputs

`--out TAP[=FILE]` (repeatable; default `mainlr`). Without `=FILE` the file is named after the tap
(`bus/01-02` -> `bus-01-02.wav`); relative names go to `--out-dir` (default: the current folder).

| Tap | Channels | Signal |
|---|---|---|
| `mainlr` | 2 | main LR, post fader (what the main outs carry) |
| `mc` | 1 | mono / centre, post fader |
| `bus/N`, `bus/N-M` | 1 per bus | mix bus 1-16 post fader (`bus/01-02`: a stereo stem) |
| `mtx/N[-M]` | 1 per matrix | matrix 1-6 post fader |
| `ch/N[-M]` | 1 per channel | input channel 1-32 post fader (pre pan) |
| `auxin/N[-M]`, `fxrtn/N[-M]` | 1 per strip | aux in 1-8, FX returns 1-8 (1L, 1R, 2L, ...) |
| `cr`, `phones` | 2 | control room / phones (monitor section, follows solo) |
| `card/1-32`, `local/1-16`, `aux/1-6`, `p16/1-16`, `aes50a/1-48`, `aes50b/1-48` | as listed | physical outputs after the output patch (same syntax as the host-output routes) |

Strip taps take a tap point: `@in` (after the input stage), `@preeq`, `@posteq`, `@pre` (pre fader), `@post`
(default). Examples: `--out ch/01-32@pre` (all channel direct outs), `--out mainlr@pre`.

`--format f32` (default, 32-bit float: the engine's samples unchanged) or `--format s24` (24-bit PCM, rounded, no
dither, so renders stay reproducible). Files over 4 GiB are written as RF64.

## Range, threads, report

| Option | Meaning |
|---|---|
| `--start S`, `--length S` / `--end S` | Render a part of the timeline (seconds). The console starts fresh at `--start` (as if the show started there): reverb tails and compressor states from before are not carried in. |
| `--tail S` | Keep rendering S seconds past the end of the inputs (reverb and delay tails). |
| `--workers N` | Engine worker threads (default: the daemon's, cores - 1 up to 7). The result does not depend on it. |
| `--io-threads N` | Threads decoding and converting the input files (default 4). |
| `--report FILE.json` | Everything above as JSON: inputs, notes, per-output peak, true peak, integrated loudness, loudness range, max short-term loudness, speed and per-stage busy time. |
| `--quiet` | Only the summary. |

Loudness is ITU-R BS.1770-4 / EBU R128 (integrated with gating, LRA per EBU Tech 3342) for 1- and 2-channel
outputs; true peak is 4x oversampled (BS.1770-4 Annex 2). A mono output is measured as one channel.

## Exactness

The render and the live daemon share one implementation (`x32_sim::session`): the scene recall, stereo-link
mirroring, routing and virtual soundcheck, the console blocks and the 32-cycle warm-up. The test
`apps/x32-render/tests/live_equivalence.rs` feeds the same WAVs through the daemon's driver ring and per-block
service function and compares main LR, M/C, a bus stem, a matrix, control room, a channel tap and all 32 card outs:
bit for bit equal. Renders do not depend on the number of engine workers, input threads or the start chunk.

What is not modelled: the console's own conversion and analogue stages (a render is the digital mix, as the X32's
card outs would carry it), parameter automation during the render (the scene is static; no scene or snippet
changes), and the FX processing still missing from the engine (see the fidelity notes in the project docs).
