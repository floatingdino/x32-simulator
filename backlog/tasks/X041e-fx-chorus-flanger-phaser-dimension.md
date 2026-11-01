---
id: X041e
title: FX family: Chorus, flanger, phaser, dimension
stage: S4
status: done
owner: agent-X041e
depends: [X030, X040, X007]
branch: task/X041e
---

## Goal
Implement the X32 FX types CRS, FLNG, PHAS, DIMC (size M) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 agent-X041e: started in worktree .claude/worktrees/x041e (branch task/X041e). Plan: one family module
  `models/modulation.rs` forking WING `fx_mod.rs` (`ModDelay` CHORUS/FLANGER, `Phaser`, `DimensionChorus`) onto the
  X32 schema positions; crate-public `ModDelayCore` (settings struct, no ParamBank) for X041g's combos.
- 2026-11-01 agent-X041e: **review**. Branch task/X041e (main merged at d855c07, no conflicts).
  Files: `crates/x32-blocks/src/models/modulation.rs` (new: `ModDelayCore` + `ModDelaySettings` + `ModKind`
  (crate-public, for X041g), `ModDelayFx` CRS/FLNG, `Phaser` PHAS, `DimensionChorus` DIMC, entries `CRS FLNG PHAS
  DIMC`), `models/mod.rs` (+1 `pub mod modulation;`, +4 registration lines), `Cargo.toml` (+`[[bench]] fx_modulation`),
  `benches/fx_modulation.rs`, `tests/fx_modulation.rs` (18 tests).
  DSP / assumptions ([I], see the module doc): CRS/FLNG delay = Delay * (1 + s * Width * lfo), s = 0.5 / 0.9; CRS
  Wave tri->sine, Spread = wet L/R cross-mix; FLNG triangle, Feed +/-90 % loop gain with 12 dB FeedLC/HC in the loop;
  LoCut/HiCut 12 dB on the wet; Mix linear; wet fades in over 50 ms after a reset (the empty line would otherwise
  step in one delay after a type switch: the harness click check caught it for FLNG). PHAS: Base = sweep bottom
  50 Hz * 2^(6 Base/50) (50 Hz..3.2 kHz), Depth up to +5 oct, EnvMod +/-5 oct at full envelope (AHR on max |L|,|R|,
  full at -6 dBFS; Attack/Hold/Release as set), Reso = chain feedback 0..0.8, Wave skews the triangle, Stages
  changes crossfade chain taps.
  DIMC (SDD-320 table, WING DIMCRS values [I]): BBD centre 5 ms, L/R BBDs swept in antiphase by one triangle LFO,
  10 kHz BBD low-passes + soft clip, L = dry*xL + 0.5(A-B), R = dry*xR - 0.5(A-B) (wet cancels in mono). Buttons:
  1 = 0.25 Hz / +-0.4 ms, 2 = 0.25 Hz / 0.7 ms, 3 = 0.25 Hz / 1.0 ms, 4 = 0.5 Hz / 1.2 ms; combinations take the
  fastest rate and the summed swing capped at 2.5 ms: 1+2 0.25/1.1; 1+3 0.25/1.4; 2+3 0.25/1.7; 1+2+3 0.25/2.1;
  1+4 0.5/1.6; 2+4 0.5/1.9; 1+2+4 0.5/2.3; 3+4 0.5/2.2; 1+3+4, 2+3+4, 1+2+3+4 0.5/2.5. No button or On = OFF =
  bypass (dry only, bit-exact); Dry OFF = wet only; Mode M feeds (L+R)/2 to both BBDs.
  Tests (`cargo test -p x32-blocks --test fx_modulation`): check_type for all 4 (neutral: Mix 0 / DIMC On OFF);
  LFO rate = Speed within 1 % (spectral peak of the modulated delay / phaser break frequency), swing = Width law
  within 1 %, L/R phase = Phase within 2 deg (CRS + FLNG at 3 settings, PHAS at 2); CRS wave h3/h1 (tri 1/9, sine
  ~0), Spread 0 = mono wet; FLNG delay bounds base*(1 -/+ 0.9 w), Feed +70/-70 % peaks at k/d vs (k+1/2)/d match
  1/(1 -/+ g) within 5 %, comb notch at 1/(2d); PHAS Stages 2..12 -> Stages/2 notches at the closed-form
  positions tan(w/2) = tan(pi fb/fs) tan((2k+1) pi / (2N)) (|H| < -40 dB), EnvMod +/-100 shifts by 2^(+/-5),
  Reso raises the peaks; DIMC all 15 combinations (rate within 1 %, swing within 0.01 ms, A/B antiphase), 4 single
  modes distinct, bypass bit-exact, mono-sum cancellation, Dry OFF L = -R, M = ST fed (L+R)/2; `ModDelayCore` alone
  equals the CRS model.
  Bench (`cargo bench -p x32-blocks --bench fx_modulation`, 64 samples stereo @ 48 kHz, machine loaded by other
  agents, load avg ~30): CRS 3.0 us, FLNG 4.9 us (full width / -90 % feed 4.2 us), PHAS 1.4 us (12 stages + env +
  reso 4.5 us), DIMC 1.7 us (all buttons 1.9 us): all far under the 30 us budget.
  fmt + clippy (-D warnings, all targets) clean; `make check` / `make check-full`: every x32-blocks test passes
  (incl. `fx_harness` over all 61 types); with the machine at load average 30-50 (other agents) only real-time
  timing tests failed: `x32-engine` `tests/deadline.rs` (hot p99 12-31 ms vs 1.33 ms; x32-engine does not depend on
  x32-blocks), `x32-sim` driver-ring tests (`audio::tests::driver_*`, `milestone_v0_2`
  `daemon_driver_mode_unity_passthrough_bit_exact`: zero frames = daemon missing its period), once `fx_dynfx`
  `cmb2_generic` CPU budget (passed on rerun). Coordinator: rerun `make check-full` on an idle machine before
  merging.
  Proposed follow-ups: X062 hardware captures for CRS/FLNG width/feedback laws, PHAS Base/Depth/EnvMod octave
  mapping and the DIMC button table (SDD-320 schematic values); X041g reuses `ModDelayCore` (set mix 100 % and blend
  outside, or use `mix_pct`).
- 2026-11-01 coordinator: merged (fmt/clippy/x32-blocks tests pass; full make check deferred to idle machine, X064).
