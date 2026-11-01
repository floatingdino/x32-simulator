---
id: X062
title: Fidelity suite + report
stage: S6
status: done
owner: agent-X062
depends: [X03C]
branch: task/X062
---

## Goal
Automated measurement report for every block/model.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/fidelity-report.md generated

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): hardware-measurement wishlist: EQ near Nyquist at 48k, 12/18 dB low-cut slopes, eq/2/eq/5 disabled under xover types, GEQ/TEQ curves, gate/dyn time constants. Fork wing tools/verify-hardware kit.
- 2026-11-01 coordinator (from X034): verify dyn detector constants (PEAK follower vs avg, RMS 20/2 ms), LIN/LOG shapes, auto, 1.0034 thr factor, makeup vs mix order, EXP floor.
- 2026-11-01 coordinator (from X031-X032): verify low-cut 12/18 dB slopes, delay position (inside Input slot: IN/LC tap and key include delay), key tap point, gate time constants (Wing-derived), key filter bilinear vs analog-matched at 48k.
- 2026-11-01 coordinator (from X033): settle EQ discretisation (eq::DEFAULT_DISCRETISATION Bilinear vs Matched): sweep PEQ +12 dB Q2 and HShv +12 at 10 kHz, read 15 kHz; check xover type on band 1 mutes band 2.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): verify X035 assumptions: PRE insert before PRE dyn, <-EQ tap includes PRE dyn, low cut mirrored under hadly, linked detection semantics.
- 2026-11-01 coordinator: (from X036) verify PAN_LAW (-3 dB centre const power), LCR law, GRP_USES_LEVEL=false, SENDS_FOLLOW_MUTE=true, STEREO_TO_MONO=0.5 (test: -20 dBFS ch1 centre -> -23 dBFS main L/R). (from X039) RTA peak hold/decay law, /meters/10 /14 per-FX layouts.
- 2026-11-01 coordinator (from X03B): verify automix tap (PRE detect, post-fader apply), 5 ms/100 ms detector, mute-leaves-group (signal-flow.md Q7).
- 2026-11-01 coordinator (from X038): verify PFL mono unity both sides, dimpfl, monitor source LR==LRAFL, osc/talkback add vs replace; not modelled: /config/solo/mute, masterctrl, talkback latch + comp.
- 2026-11-01 coordinator (from X040): solo of inserted FX (FX 5-8 node outputs + monitor per-slot source) not built; verify split-stereo insert latency (+64 samples) and per-type meter words on hardware.
- 2026-11-01 coordinator: (X041a) GEQ fixed Q 4.32 (1/3 oct), TEQ solver; (X041j) FAC/LEC/ULC curves + latency; (X041h) DES side bands, WAVD dB mapping, LIM squeeze/auto, CMB XOSpc/attack/lock/SBC; (X041b) reverb voicing via impulse responses; all FX meter layouts.
- 2026-11-01 coordinator: hardware items from X041e (PHAS octave mapping, chorus/flanger swing, DIMC table), X041i (transformer colour, EQ1/EQ5 curves), X041f (FILT reso/osc, ROTA accel/ratio, SUB ranges 200/400/800, PIT delay/gain).
- 2026-11-01 coordinator (X041c): impulse responses for GATE/RVRS envelope, VREV Vintage noise/bandwidth, QRS bandwidth, Attack/Rise units.
- 2026-11-01 coordinator (X041k): ENH/EXC/IMG/EDI/SON laws per task log; ENH/EXC console latency.
- 2026-11-01 coordinator (X065): verify main LR mute mutes M/C under mono/link; main holds level during Use-Master-Fader solo; main fader drives monitor only while soloed.
- 2026-11-01 coordinator (X041l): AMP voicing/cabinet sweep, AMP default level, DRV drive range/unity, Even=0 no H2, cut slopes, latency.
- 2026-11-01 coordinator (X041g): insert type switch fades through dry — can be louder than wet-only types on either side; check whether the X32 mutes the slot on type change (if so, switch via silence).
- 2026-11-01 agent-X062: started (worktree .claude/worktrees/x062). Done: `crates/x32-blocks/tests/fidelity_all.rs` (sampled variant in `make check`, ~3 s dev; `fidelity_all_full` #[ignore]) + `make fidelity-report` (release, ~30 s) -> docs/fidelity-report.md: lowcut/keyfilter/EQ/dyn/gate vs X007 curves, time constants as UNVERIFIED rows, all 61 FX types (gain, THD, latency contract, FR, RT60 vs Decay, delay taps, pitch, GEQ Q vs WING 4.32, LIM ceiling). 91 PASS / 0 FAIL / 167 UNVERIFIED / 6 STUB (X041g combos). Latency contract: reported latency in [impulse onset - 4, xcorr peak] (AMP/DRV2 min-phase band limits start 1-2 samples late; ULC linear-phase rings early). Next: verify kit (apps/x32-render/src/verify, bin x32-verify), docs/VERIFY-ON-HARDWARE.md.
- 2026-11-01 agent-X062: kit + docs done, main merged (X041g/X051/X056/X063; conflicts: Makefile .PHONY, x32-render lib.rs `pub use x32_sim::{taps, wav}` kept + `pub mod verify`). **Review.**
  Files: `crates/x32-blocks/tests/fidelity_all.rs`, `docs/fidelity-report.md` (generated), `Makefile` (`fidelity-report`), `Cargo.toml` (dev opt-level 2 for x32-engine + x32-render: renders ~27x real time instead of ~6x, kit analysis FFTs), `apps/x32-render/{Cargo.toml (x32-blocks dep, bin x32-verify), src/lib.rs, src/verify/{mod,suite,analyze,scenes,reaper}.rs, src/bin/x32-verify.rs, tests/verify_kit.rs}`, `tools/verify-hardware/{README.md, verify.sh, capture.sh}`, `docs/VERIFY-ON-HARDWARE.md`, `CLAUDE.md` (commands).
  Fidelity report (`make fidelity-report`, ~15 s release): **91 PASS, 0 FAIL, 179 UNVERIFIED, 0 STUB** (270 rows). PASS = X007 curves (lowcut 24 @96k/48k, keyfilter, every EQ band type + crossovers + combined, dyn static law + block, gate block), param specs (8 reverb RT60 vs Decay within 20 %, GATE span / RVRS peak vs Decay, DLY/3TAP/4TAP taps exact, PIT/PIT2 +12 st 0 cents, GEQ/GEQ2/TEQ/TEQ2 slider gain, TEQ neighbours, LIM ceiling), WING lineage (GEQ Q 4.32), latency contract for all 37 tone/dyn types. UNVERIFIED = measured values only a console can judge (time constants, near-Nyquist EQ, 12/18 dB slopes, FX gain/THD/FR/attack/release, combos).
  Kit (`x32-verify`): `gen` -> suite.wav (72 s: pilot, sweep, stairs, steps, bursts, tones, 2 impulses, end pilot), 46 scenes (14 quick = ~20.5 min incl. 15 s recall gaps; `.scn` + store-line snippets), `session.RPP` (REAPER: stimulus on HW out 1, armed stereo return, RECALL markers + regions per scene; read back by our own rpp importer in the test), run sheet, manifest. Scenes put ch 2 = same input, dry, hard right -> card out 2 = alignment reference (pilot alignment of FX-processed signal failed for delays). `analyse` (per-scene files or one session take): metrics fr/stairs/steps/bursts/tone/ir + latency vs 00-thru; render gets the recording's noise floor; **fits** (grid + golden section, coordinate descent, 2 passes) and **hypotheses** (pan law, low-cut slope, EQ discretisation, xover eq/2). `simulate` = offline console stand-in (perturbed lines, delay, noise, `--session`).
  Offline proof (`verify_kit`, release ignored set): identical console -> all 14 quick scenes OK, latency exact; perturbations flagged and recovered: gate release 500 (fit 497), comp thr -33 / release 400 (-33.0 / 426 = adjacent store step, residual 0.01 dB), HALL Decay 2.2 (2.19), DLY Time 250 (251), low-cut 80 Hz (79.8); simulated REAPER take round-trips (latency, pan perturbation flagged).
  Tests: `make check` OK (1:44); `make check-full` OK (4:50; adds ~2 min of kit renders); `make doc` OK. Fast kit tests 6 (<6 s each in dev), fidelity_all_sampled ~3 s.
  Human actions (no console here): run the quick tier per tools/verify-hardware/README.md, then `verify.sh analyse ... --update-doc` and commit the Results block.
  Proposed follow-ups: (1) kit scenes for combination FX and PIT (needs a pitch metric) / modulation (LFO rate metric); (2) an OSC `push` subcommand to recall kit scenes without a USB stick (`/-action/goscene` or line-by-line OSC); (3) meter-word capture (`/meters/10`, `/14`) during the kit run for item 34; (4) adopt fitted values into the models once a run exists (EQ discretisation, dyn constants).
- 2026-11-01 coordinator: merged (make check passes). 91 PASS / 0 FAIL / 179 UNVERIFIED (hardware).
