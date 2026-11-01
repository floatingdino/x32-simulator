---
id: X062
title: Fidelity suite + report
stage: S6
status: in_progress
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
- [ ] docs/fidelity-report.md generated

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
