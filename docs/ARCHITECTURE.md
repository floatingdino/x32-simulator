# X32 Simulator — Architecture (v0, coordinator draft)

Goal: a macOS "virtual Behringer X32" that (1) appears to the OS as a 32x32 USB-style audio device (the X-USB card),
(2) is controlled by the unmodified **X32-Edit 4.4.1** app over the network exactly like a real console,
(3) processes all audio with faithful emulations of every X32 processing block and effect, and
(4) can route any of its outputs to a real host device (e.g. card out 31/32 -> a Scarlett 2i4's outputs 1/2).

Primary user story: a sound engineer has a multitrack recording of a show (REAPER, 32 tracks) and the console's scene
file (`.scn`, e.g. fixtures/Rivers.scn). They load the scene, play the multitrack into the virtual card ("virtual
soundcheck"), refine the mix from X32-Edit with every console feature behaving like the hardware, A/B scene versions,
bounce the result offline, and save a `.scn` that loads back onto the real console.

Status: (D) = decided unless research invalidates it; (?) = open and owned by a backlog task.

## Reuse of the Wing Simulator (D)

`/Users/sam/code/wing-simulator` is a working sibling project with the same shape (virtual device + RT engine +
network control + host output bridge + menu-bar app). We follow its architecture, process and conventions, and
**fork** its console-agnostic code into this repo (copy + rename `wing-*` -> `x32-*`, record the source commit in
the crate doc). We do not path-depend across repos: the two projects must evolve and release independently.

| Wing crate/dir | X32 use | Notes |
|---|---|---|
| wing-dsp | fork as `x32-dsp` | biquads, SVF, detectors, oversampling, smoothing, delays, SIMD, denormals |
| wing-shm | fork as `x32-shm` | shm ring layout; new shm name + channel counts (32x32) |
| driver/ (libASPL HAL plugin) | fork | device "X32 Simulator", own bundle id/UID so it coexists with Wing Simulator |
| wing-hostio | fork as `x32-hostio` | CoreAudio IO proc, SPSC ring, drift resampler, route config |
| wing-engine rt/sched/clock/stats/latency | fork into `x32-engine` | RT host, worker pool, os_workgroup; mix graph is X32-specific |
| wing-blocks models | port per model where X32 has the same hardware reference | see docs/research/wing-reuse.md (X006) |
| wing-proto/osc | reuse codec | X32's control protocol *is* OSC (UDP 10023); native binary protocol not needed |
| apps/wing-render, wing-diff, WingSimMenu | port | renderer, scene diff, menu-bar app |
| tools/backlog.py, merge-union.py, verify-hardware | reuse | process tooling |

## Process layout

```
 REAPER ──CoreAudio──► [X32 Simulator HAL driver]  (AudioServerPlugIn in coreaudiod, forked from Wing)
   ▲                     32 out (DAW -> X32 "card in") / 32 in (X32 "card out" -> DAW)
   │                          │ lock-free SPSC rings in POSIX shared memory
   │                          ▼
   └──────────────── [x32-sim daemon]  (Rust)
                        ├─ RT engine thread + N workers (os_workgroup, time-constraint policy)
                        ├─ control: OSC server UDP 10023 (X32-Edit, /xremote subscriptions, /meters, discovery)
                        ├─ parameter model (full X32 node tree, .scn/.chn/.efx/... load/save, shows/scenes/snippets)
                        └─ host output bridge: any X32 output -> any host device channel, drift-compensated
 X32-Edit ──UDP 10023──┘
```

- (D) X32 runs at 48 kHz (44.1 optional); engine block 32–64 samples; extra latency budget 1 block.
- (D) No allocation, locks, syscalls or logging on RT threads; control->RT via lock-free queues; smoothing on RT side.
- (D) Parallelism: per-block DAG — 32 ch + 8 aux + 8 FX-return strips in parallel -> 16 mix bus / LR / M-C sums ->
  FX slots -> bus/main/matrix strips -> 6 matrices -> output patch. Target: full scene incl. 8 FX at 48k/64 samples
  < 25% of one cycle on M4 Max.
- (D) Offline render: same engine driven faster than real time from WAVs (bounces, regression tests).

## X32 feature surface (must all be emulated; catalogue owned by X003/X004)

- Inputs: 32 channels (preamp gain/trim, phantom flag, polarity, low cut, delay), 8 aux ins, 8 stereo FX returns,
  input routing blocks (/config/routing IN/AES50/CARD/OUT/PLAY, user in/out patch, REC/PLAY switch).
- Channel strip: gate (EXP2/EXP3/EXP4/GATE/DUCK, key filter, key source), dynamics (COMP/EXP, RMS/PEAK, LIN/LOG,
  knee, mix, auto time, key filter, pre/post-EQ position), 4-band EQ (LCut/LShv/PEQ/VEQ/HShv/HCut), insert (pre/post,
  FX slot), pan/balance, fader, mute, solo, 16 sends (pre/post/GRP taps, pan for linked pairs), LR / mono-centre
  (LCR mode), DCA (8), mute groups (6), stereo links, automixer.
- 16 mix busses, main LR, mono/centre, 6 matrices: dynamics, 6-band EQ (+ 31-band GEQ via FX insert), insert,
  sends to matrices, linking.
- 8 FX slots (1–4 send/return or insert, 5–8 insert/dual), ~60 effect types (reverbs, delays, modulation, GEQ/TEQ,
  vintage EQs/compressors, enhancers, amp/tube, pitch, combination FX).
- Monitoring: solo bus (PFL/AFL, solo dim, mono, delay), control-room/phones outs, talkback A/B, oscillator.
- Metering: /meters/0..16 blobs (inputs, busses, GR, RTA, FX) at ~50 ms.
- Library: shows, scenes (100), snippets, cues, channel/effect/routing presets.

## Repository layout (target)

```
crates/x32-proto    OSC codec + UDP server (discovery /xinfo, /status, subscriptions, meters)
crates/x32-model    node tree schema (generated), typed values + float<->value tapers, .scn & preset load/save, shows
crates/x32-dsp      DSP primitives (forked from wing-dsp)
crates/x32-blocks   X32 processing blocks + all FX models
crates/x32-engine   graph, routing, busses, scheduling, metering, RT threading
crates/x32-shm      shm ring layout shared with the driver
crates/x32-hostio   host output bridge
apps/x32-sim        daemon; apps/x32-render offline renderer; apps/x32-diff scene diff; apps/X32SimMenu menu app
driver/             HAL plugin (C++/libASPL)
data/schema         extracted X32 node schema (JSON)
fixtures/           Rivers.scn, small test audio (zips/firmware/X32-Edit are gitignored)
docs/research       findings; backlog/ task system (backlog/README.md)
```

## Fidelity strategy

1. Exact parameter semantics, ranges, tapers and enum spellings from X32-Edit + the public X32 OSC documentation,
   validated by .scn round-trip of Rivers.scn.
2. Signal-flow order and tap points from the X32 manual/block diagram.
3. DSP: standard X32 blocks matched to published curves; effects emulated from the X32 effects manual and the
   hardware they reference, reusing Wing Simulator models where the same reference exists; firmware tables
   (X005) used where extractable. Every block has measurement tests (FR/phase/GR/time constants).
