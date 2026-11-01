# Verify the simulator against a real X32

The simulator assumes things about the X32 that X32-Edit cannot tell us (the list, by priority:
[docs/VERIFY-ON-HARDWARE.md](../../docs/VERIFY-ON-HARDWARE.md)). This kit measures them: one ~72 s test
signal is played through each generated scene on the console (card in 1 over the X-USB card) and the
card return is recorded; `x32-verify analyse` renders the same scene and signal through the simulator,
reports the differences per assumption and **fits the parameter values the console actually behaves
like** (e.g. "the scene says comp release 150 ms, the console behaves like 210 ms").

Quick tier: 14 scenes, about 20 minutes of recording. Full tier: 46 scenes, about 70 minutes.

Forked from wing-simulator's `tools/verify-hardware` (T072); X32 adds the REAPER session, the dry
alignment channel, the impulse section (reverbs, delays), parameter fitting and hypothesis ranking.

## One-time

- X32 with the X-USB card at 48 kHz, connected to the Mac. REAPER (or `brew install sox` for
  `capture.sh`).
- `tools/verify-hardware/verify.sh gen kit` (add `all` for the full tier). Creates `kit/`:
  - `suite.wav`: pilot noise, 20 Hz-20 kHz sweep, 1 kHz level staircase, level steps, noise bursts,
    1 kHz / 100 Hz tones, two impulses, end pilot.
  - `scenes/*.scn`: one X32 scene per assumption. Every scene: `PLAY` routing (card in N -> In N), card
    outs 1-16 = Outs 1-16, Out 1/2 = Main L/R post fader, main at 0 dB; **ch 1** = In 1, hard left,
    only the block under test on (FX: slot 1 as a post-fader insert); **ch 2** = the same In 1,
    unprocessed, hard right (card out 2 is the dry reference the analysis aligns on). Everything else
    at the power-on state.
  - `snippets/*.txt`: the same scenes as plain store lines (what differs from power-on).
  - `session.RPP`: REAPER project, every scene of the tier on one timeline (below).
  - `run-sheet.md`, `manifest.json`.
- Put the scenes into the console's scene library: copy `kit/scenes/` to a USB stick, then on the X32
  **Library > Scenes > import** (or X32-Edit: Library > import scene file). If the console refuses a
  file, note which and carry on with the others.
- **Save your current show first**: recalling a kit scene replaces the console's state, routing
  included.

## Record (REAPER, one pass)

1. Open `kit/session.RPP`. Audio device: the X32's X-USB, 48 kHz. Track `STIMULUS` plays `suite.wav`
   on hardware out 1 only (= card in 1); track `RETURN` is armed and records inputs 1/2 (= card outs
   1/2). Master send is off on both, so nothing goes to your monitors from REAPER.
2. Recall the first scene on the X32 (all scopes, safes off), start recording at the project start.
3. At each `RECALL <scene>` marker, recall that scene; its stimulus starts 14 s later in the region of
   the same name. Leave faders and the monitor section alone (the level is read from the card return).
4. Stop after the last region. The take is the stereo file REAPER wrote under `kit/rec/` (track `RETURN`).

Per scene instead: recall it, run `tools/verify-hardware/capture.sh kit <scene> rec` (sox; set
`X32_DEVICE` if the X-USB device has another name). Any other recorder works: play `suite.wav` into card
in 1, record card outs 1+2 at 48 kHz from 1 s before to 12 s after, save `rec/<scene>.wav`.

## Analyse

```
tools/verify-hardware/verify.sh analyse kit kit/rec/<take>.wav verify-report --update-doc   # REAPER take
tools/verify-hardware/verify.sh analyse kit rec verify-report --update-doc                   # per-scene files
```

For each scene with a recording: renders it through the simulator (the daemon's console, the `.scn`
you imported), aligns the recording on the dry channel's pilot bursts (the console's I/O latency shows
as `latency`; drift between the pilots means two clocks), gives the render the recording's noise floor
and measures:

| Test | Measures | Tolerance |
|---|---|---|
| `fr` | 1/3-octave band levels over the sweep (EQ, filters, tone) | 1 dB |
| `stairs` | settled level for -60..-4 dBFS (static curves, thresholds, pan law) | 1 dB, shape 0.75 dB |
| `steps` | 10-90 % settling after +30 / -30 dB steps (attack, release), 5 ms envelope | x2 time (6 dB), 4 dB |
| `bursts` | noise-burst levels and envelope (gates, detectors) | 1.5 dB, 4 dB |
| `tone` | H2-H5 and THD of 1 kHz / 100 Hz at -12 dBFS (saturation) | 6 dB |
| `ir` | RT60 500 Hz-2 kHz, first arrival, Schroeder decay of two impulses (reverbs, delays) | 15 %, 1 ms, 3 dB |
| latency | each scene's delay minus `00-thru`'s, beyond the simulator's own (FX / insert latency) | 1 sample |

Then, per scene: **fits** (coordinate descent, coarse grid + golden section on renders, two passes
when parameters interact) for the parameters the scene lists, and **hypotheses** (pan law, low-cut
slope, EQ discretisation near Nyquist, eq/2 under a crossover) ranked by how well each explains the
measured difference. Output: one line per scene on screen, `verify-report/report.md` with every metric,
fit and ranking, and (with `--update-doc`) the Results block of `docs/VERIFY-ON-HARDWARE.md`.

Read `00-thru` first: if it deviates (level, drift, a latency far from the other scenes), fix the chain
(wrong sample rate, clipping, wrong scene, card routing) before trusting anything else. A `DEVIATES`
row names the assumption to revisit: correct the model (or adopt the fitted value), then re-run.

## Dry run without a console

```
tools/verify-hardware/verify.sh gen kit
tools/verify-hardware/verify.sh simulate kit rec --set "13-dyn-peak:/ch/01/dyn/release 400" --set "20-fx-hall:/fx/1/par/02 2.2"
tools/verify-hardware/verify.sh analyse kit rec
```

`simulate` stands in for the console: it renders the kit's scenes with the `--set` lines on top
(`scene:/path value`, `*:` for every scene), a device delay (`--delay`, samples) and a -90 dBFS noise
floor (`--noise`), into stereo recordings; `--session` writes one REAPER-style take instead. `analyse`
must flag exactly the perturbed scenes and fit the perturbations back (this is what
`apps/x32-render/tests/verify_kit.rs` checks).

## What the kit cannot check

Listed in [docs/VERIFY-ON-HARDWARE.md](../../docs/VERIFY-ON-HARDWARE.md) section "Manual checks": meter
word layouts (`/meters/*`), RTA, monitor / solo / talkback semantics, automix, DCA and mute-group
behaviour, time-variant FX (chorus, flanger, phaser, rotary, pitch) beyond their latency, the
combination FX. The simulator's own fidelity against X32-Edit data is
[docs/fidelity-report.md](../../docs/fidelity-report.md) (`make fidelity-report`).

## Developing the kit

`apps/x32-render/src/verify/`: `suite.rs` (signal layout; bump `VERSION` when it changes), `scenes.rs`
(catalog: add a scene = one entry; `gen` checks every line against the schema), `analyze.rs` (FFT,
alignment, bands, envelopes, Schroeder), `reaper.rs` (session), `mod.rs` (gen, render, align, metrics,
fit, hypotheses, reports, simulate); CLI `src/bin/x32-verify.rs`. Tests:
`cargo test -p x32-render --test verify_kit` (fast); with `--release -- --include-ignored`, every
quick scene against an identical simulated console, perturbed fits and a whole simulated session take.
