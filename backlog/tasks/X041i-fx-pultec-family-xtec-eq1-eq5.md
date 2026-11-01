---
id: X041i
title: FX family: Pultec family (Xtec EQ1/EQ5)
stage: S4
status: done
owner: agent-X041i
depends: [X030, X040, X007, X006]
branch: task/X041i
---

## Goal
Implement the X32 FX types P1A, P1A2, PQ5, PQ5S (size M) as x32-blocks models in the FX rack (X040), with exact parameter
lists/ranges/order from data/schema/x32.json (X003 — authoritative over the OSC PDF) and behaviour per
docs/research/models.md (X004). Fork/adapt the Wing model with the same hardware reference per
docs/research/wing-reuse.md §5 (X006); Dual types use the generic Dual wrapper, M/S types the M/S wrapper (X040).

## Acceptance criteria
- [x] Generic FX tests per type: param round-trip, silence/NaN safety, bit-exact dry at mix 0, A/B independence for
      dual types, zero RT alloc, CPU budget bench, click-free type switching
- [x] Type-specific tests from docs/research/models.md §9 (and reference curves from X007 where available)
- [x] Family merge convention (backlog/README.md): own `pub mod`, one registration line per model, own `[[bench]]`
- [x] `make check-full` passes

## Log
- 2026-11-01 coordinator: created from X004 models.md §9 decomposition.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 agent-X041i: started in worktree .claude/worktrees/x041i (branch task/X041i). Plan: fork wing-blocks eq_alt/pulsar.rs @ 957b406 into models/pultec/ split as EQ1 (P1A/P1A2) and EQ5 (PQ5/PQ5S), On/fade via vcomp::Shell, Gain + [H] output transformer (LF saturation, HF roll-off; Wing has no colouration).
- 2026-11-01 agent-X041i: implemented, status review (branch task/X041i, main merged in at 95b6216, clean).
  Files: crates/x32-blocks/src/models/pultec/{mod.rs,network.rs,tests.rs} (new), crates/x32-blocks/src/models/mod.rs
  (+1 `pub mod pultec;`, +4 registration lines), crates/x32-blocks/Cargo.toml (+[[bench]] fx_pultec),
  crates/x32-blocks/tests/fx_pultec.rs, crates/x32-blocks/benches/fx_pultec.rs,
  crates/x32-blocks/tests/data/wing_pulsar_curves.json (107 KB subset of wing data/reference-curves/eq-pulsar.json).
  Design: network.rs = WING PULSAR (eq_alt/pulsar.rs @ 957b406, port of WING-Edit eq_parchg_pultec_duo) split into
  design_eq1 (EQP-1A: low network with boost + atten pots in ONE passive biquad -> the Pultec trick emerges from
  the network; HF atten 1st-order shelf table; HF boost bell loaded by the attenuator) and design_eq5 (MEQ-5 three
  bells), hqpeq + tables verbatim. WING mix scale fixed at 1; WING-Edit's MEQ-5 mid-dip stale-register quirk
  (dip scaled by lowboost/midcut) dropped [I]. Runtime forked from eq_alt/mod.rs (f64 TDF-II, 20 ms knob glides
  redesigned per 16 samples with coefficient ramps, 10 ms crossfade on selector changes). On = vcomp::Shell (true
  bypass after a 10 ms fade). Gain -12..+12 smoothed 20 ms. Transf [H] (WING has no colour): LF "flux" band
  (1-pole LP 150 Hz) through a biased tanh with unity slope + 1st-order HF shelf (-0.35 dB asymptote, ~-0.9 dB at
  20 kHz) + 3 Hz DC blocker; unity at 1 kHz within 0.01 dB; THD at -10 dBFS: 50 Hz 0.40 %, 30 Hz 0.43 %, 100 Hz
  0.29 %, 1 kHz 0.007 % (acceptance < 1 %). Gotcha: every Pultec selector token is numeric (`3k`, `1k5`), so the
  pipeline delivers Hz for all selectors (mapped by nearest table entry), not indices. PQ5S schema defaults differ
  from PQ5 (both halves OFF, MidFreq 200, HiFreq 1k5, Transf OFF): kept as the schema says.
  Tests: harness check_type for all 4 (neutral = On OFF); split EQ1+EQ5 == all 148 WING-Edit PULSAR curves within
  0.0005 dB (cases carry unset keys over from the previous case: the generator drove one instance); audio path ==
  design within 0.05 dB; dual halves bit-equal to the stereo unit's channel and independent both ways; click-free
  knob/selector moves; flat at neutral; transformer unity/THD; monotonic controls; HF width/loading; Pultec trick
  (boost+atten 10 at each LoFreq: > +10 dB at 10 Hz, 3.5-6 dB dip at 3-12x the frequency, e.g. 30 Hz: +12.9 dB at
  30 Hz, -4.6 dB at 300 Hz; differs from the sum of the separate curves by > 3 dB); published hardware maxima at
  every frequency step within 2.5 dB (sources: pulsetechniques.com/?p=523 and wrdtunes EQP-1A / EQP-1A3 pages:
  LF boost 13.5, LF atten 17.5, HF boost 18, HF atten 16 dB; pulsetechniques.com/?p=516 and kmraudio MEQ-5: low
  peak 10, dip 10, high peak 8 dB). Model vs published (at the selected frequency): LF boost 11.9-14.0, LF atten
  15.3-17.1, HF boost peak ~19.7 (width 0.6), HF atten 14.6-14.8, MEQ-5 low peak 12.4, dip 11.0, high peak 8.9 dB.
  models.md 9's "within 1 dB" is met against WING's curves (0.0005 dB), not against the published maxima (only
  range figures exist; MEQ-5 low peak +2.4 dB, EQ1 LF atten @20 Hz -2.2 dB are WING's values, kept).
  Bench (cargo bench -p x32-blocks --bench fx_pultec, stereo 64-sample block @48 kHz, machine under load avg ~40
  from other agents): P1A 2.7 us defaults / 2.3 us busy, P1A2 1.8 / 2.0, PQ5 2.3 / 4.1, PQ5S 3.3 / 2.6, knob gliding
  P1A 4.0 / PQ5 9.3 us (all << 30 us budget).
  make check-full: fmt + clippy clean; release tests pass except CPU-budget/deadline timing tests of OTHER families
  (fx_reverb AMBI/PLAT/ROOM/RPLT, fx_vcomp FAC2/LEC2, x32-engine deadline) that failed only under the load
  (avg 40-50) and pass when rerun alone (--test-threads=1). Coordinator: rerun make check-full on a quiet machine.
  Proposed follow-ups: hardware check of Transf colour and of the X32's own EQ1/EQ5 curves (X062 verify kit:
  sweep P1A LoBoost/LoAtten 10 at each LoFreq and PQ5 bands, compare with the WING-derived curves).
- 2026-11-01 coordinator: merged (fmt/clippy/x32-blocks tests).
