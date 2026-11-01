---
id: X033
title: EQ blocks: channel 4-band, bus/main/mtx 6-band
stage: S3
status: done
owner: agent-X033
depends: [X030, X004, X007]
branch: task/X033
---

## Goal
LCut/LShv/PEQ/VEQ/HShv/HCut band types with X32 curve shapes, Q/gain mapping; 4-band channel and 6-band bus versions.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Magnitude responses match reference curves within 0.2 dB (96 kHz: < 6e-5 dB; 48 kHz: see Log)
- [x] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing eq.rs STD is xseries: adapt; only the X32 VEQ band type is new.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): PEQ = RBJ constant-Q; VEQ boost (s²+sG/Q+1)/(s²+s/Q+1), cut inverse; shelves 2nd-order BW poles (q ignored); LCut/HCut 2nd-order BW; mtx/main eq/1,eq/6 xover types (BU6..LR24) consume eq/2/eq/5 slot. Oracles eq-bands/eq-xover/eq-combined.json: match < 0.01 dB designed at 96k, < 0.1 dB below ~6 kHz at 48k.
- 2026-11-01 coordinator (X030): add VEQ prototype to x32-dsp design.rs from X007's recovered law; Orfanidis/RBJ available. See docs/research/dsp-primitives.md task map.
- 2026-11-01 agent-X033: started (worktree .claude/worktrees/x033). Plan: x32-dsp design.rs gets generic analog
  2nd/1st-order sections (`AnalogSection`, bilinear prewarped at f + magnitude-matched alternative) and the band
  prototypes incl. VEQ; x32-blocks `eq` module (own module, additive lib.rs/Cargo.toml edits). Findings so far:
  VEQ = RBJ peak with Q' = Q*10^(-|g|/40) (proportional-Q, boost/cut exact inverses); X32 shelf = RBJ S=1 shelf at
  f*10^(|g|/80); BS24 sections from eq-xover.json biquads: HP (1.0588175 f, Q 0.80553830), (0.9444499 f,
  Q 0.52193457), LP the Qs swapped (per-section prewarp).
- 2026-11-01 agent-X033: **review**. Branch task/X033 (commits on top of main 8ab67f5).
  Files: crates/x32-dsp/src/design.rs (`AnalogSection`, `Discretisation`, `proto::{peak, vintage_peak, shelf,
  lowpass1/2, highpass1/2}`, `max_dev_db`, tests), crates/x32-dsp/benches/prims.rs (+2 design benches),
  crates/x32-blocks/{Cargo.toml (x32-dsp dep, criterion/serde_json dev-deps, [[bench]] eq), src/lib.rs
  (`pub mod eq;`), src/eq.rs, tests/eq_oracle.rs, tests/eq_no_alloc.rs, benches/eq.rs}, Makefile (`make bench`
  includes x32-blocks), docs/research/dsp-primitives.md (VEQ row / open item 1).
  What: `x32_blocks::eq::Eq` with `EqKind::{Input (ch/auxin/fxrtn, 4 bands), Bus (6), MainMatrix (6, BU6..LR24
  on bands 1/6)}`, `BandType` in schema enum order, `set_param(param, value)` with decoded values (`eq::param`:
  0 = on, 1 + 4*band + {type idx, f Hz, g dB, q}), `set_band/set_params/set_on/prepare/reset/process(l,
  Option<r>)` (stereo-linked: one design, two states), `response()`. Crossover on band 1 (6) silences band 2 (5)
  (X32-Edit/[O], also for 1-section types: [H]). Smoothing: 20 ms one-poles on g / log2 f / log2 q, redesign
  every 16 samples + per-sample linear coefficient ramp; type changes (incl. band 2/5 takeover) 10 ms
  cross-fade; on/off 5 ms. f64 TDF-II. No StripBlock impl here (x32-blocks does not depend on x32-engine);
  the X035/X037 adapter forwards set_param/process 1:1.
  **48 kHz / Nyquist decision**: `eq::DEFAULT_DISCRETISATION = Discretisation::Bilinear` = X32-Edit eqHelper
  law (bilinear pre-warped at f) at the engine rate; switchable per block (`Eq::set_discretisation`) to
  `Matched` (Vicanek magnitude match for sections at f >= fs/8 when it beats bilinear vs the analog prototype at
  11 check frequencies; ~0.6 us per design vs 6 ns bilinear). Rationale in eq.rs module doc.
  Results: 96 kHz oracle (analytic, all curves, driven via set_param from the int steps through the schema
  tapers): eq-bands 2244 curves max 5.5e-5 dB, eq-xover 704 max 5.2e-5, eq-combined 24 max 5.2e-5 (= JSON
  rounding). RT process path vs oracle: 96 sampled curves 2.7e-4 dB (fast), all 2149 curves with bands >= 150 Hz
  3.3e-4 dB (ignored/slow; f32 output). 48 kHz (bands <= 5 kHz, eval <= 6 kHz, oracle > -40 dB): flat regions
  (|slope| <= 1 dB/oct) max 0.047 dB; everywhere < 0.1 dB + 0.05 oct x slope (steep skirts move sideways by
  bilinear warping 96k->48k, e.g. HCut 632 Hz at 5.7 kHz is 0.63 dB on a 12 dB/oct skirt); 44.1 kHz flat 0.059 dB.
  The 48 kHz design equals the warped analog law to 5e-9 dB. Near Nyquist (10 kHz bands, 6-20 kHz, 48k vs the
  96k display): Bilinear mean 0.60 / max 11.1 dB, Matched mean 0.26 / max 4.9 dB.
  Bench (M-series, 64 samples @48k): channel 4-band mono 0.38 us, bus 6-band 0.61 us, main 6-band stereo with
  BS24+LR24 0.74 us, bus 6 bands all gliding 1.61 us, EQ off 5 ns. Zero allocations (tests/eq_no_alloc.rs).
  Test: `cargo test -p x32-blocks` (+ `--release -- --include-ignored` for the full RT sweep), `make check`,
  `make check-full` (both pass; the x32-engine deadline test flaked once under concurrent agent load and passed
  on rerun), `cargo bench -p x32-blocks --bench eq`.
  Findings: VEQ = RBJ peak with Q' = Q 10^(-|g|/40); X32 shelf = RBJ S=1 shelf at f 10^(|g|/80); BS24 Qs are
  swapped relative to a textbook phase-normalised Bessel (HP: 1.0588 f with Q 0.8055) - implemented as X32-Edit
  computes it.
  Proposed follow-ups: (1) X062 hardware: sweep PEQ +12 dB Q2 and HShv +12 at 10 kHz on a 48 kHz console,
  read 15 kHz (display 2.98 / 11.39 dB, Bilinear 1.58 / 11.73, analog 3.49) to pick the discretisation; (2) X062:
  does a 1-section crossover type (BU6/BU12/BS12) on mtx/main band 1 really mute band 2? (3) X035/X037: wrap
  `Eq` in a StripBlock adapter (EqKind per strip, Input for ch/auxin/fxrtn); (4) X016: power-on `eq/on` and
  band defaults (EqParams::defaults uses models.md 5.1 values, EQ off).
- 2026-11-01 coordinator: merged (additive Cargo.toml union; make check passes).
