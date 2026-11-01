---
id: X041l
title: FX family: Amp and tube
stage: S4
status: done
owner: agent-X041l
depends: [X030, X040, X007]
branch: task/X041l
---

## Goal
Implement the X32 FX types AMP, AMP2, DRV, DRV2 (size M) as x32-blocks models in the FX rack (X040), with exact parameter
lists/ranges/order from data/schema/x32.json (X003 — authoritative over the OSC PDF) and behaviour per
docs/research/models.md (X004). Fork/adapt the Wing model with the same hardware reference per
docs/research/wing-reuse.md §5 (X006); Dual types use the generic Dual wrapper, M/S types the M/S wrapper (X040).

## Acceptance criteria
- [ ] Generic FX tests per type: param round-trip, silence/NaN safety, bit-exact dry at mix 0, A/B independence for
      dual types, zero RT alloc, CPU budget bench, click-free type switching
- [ ] Type-specific tests from docs/research/models.md §9 (and reference curves from X007 where available)
- [ ] Family merge convention (backlog/README.md): own `pub mod`, one registration line per model, own `[[bench]]`
- [ ] `make check-full` passes

## Log
- 2026-11-01 coordinator: created from X004 models.md §9 decomposition.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 agent-X041l: started in worktree .claude/worktrees/x041l (branch task/X041l). Plan: `models/amp/` (AMP fork of
  WING RACKAMP `fx_amp.rs`, DRV new even/odd tube stage), Dual halves via `Build::Dual`, latency via `latency()`.
  Note: schema order for AMP is PreAmp Buzz Punch Crunch Drive **Level Low High** Cabinet (models.md 8.12 lists
  Level 8th; the schema is authoritative).
- 2026-11-01 agent-X041l: implementation done (commits 9011e33..), main merged (X064 harness). Files:
  `crates/x32-blocks/src/models/amp/{mod.rs,guitar.rs,tube.rs}` (new family module, `pub mod amp;` + 4 registration
  lines in `models/mod.rs`), `crates/x32-blocks/tests/fx_amp.rs`, `crates/x32-blocks/benches/fx_amp.rs`, `[[bench]]
  fx_amp` in `crates/x32-blocks/Cargo.toml`.
  - AMP / AMP2 (`guitar.rs`): fork of WING `fx_amp.rs` RACKAMP voice @ 957b406 (pre-EQ Buzz/Punch/Crunch -> 4x OS two
    asymmetric cubic stages + power stage, ADAA2 -> post-EQ Low/High -> cabinet -> Level). Cabinet = 6-biquad
    minimum-phase cascade (test checks every pole/zero |z| <= 1), -6 dB edges 57 Hz / 4.2 kHz, 10 ms on/off
    cross-fade. Level `(L/5)^2` x make-up -22 dB: defaults ~ +0.5 dB on -20 dBFS guitar-like noise / 440 Hz.
    Latency 47 (45.5 OS + 6/4 alignment).
  - DRV / DRV2 (`tube.rs`, new): Lo/Hi Cut (12 dB/oct) -> 4x OS shaper `u + (1-o)(L-u) + o(T-u) + e K T^2`
    (`L` = algebraic limiter, headroom 4; `T = 2 tanh(u/2)`; `K` = 0.25) with ADAA1 on the remainder only ->
    Lo/Hi shelves -> Gain -> DC blocker. Even only ever makes even harmonics, Odd only odd (Even 0: H2/H4
    < -100 dBc). Drive = 0..+26 dB into the shaper, inferred from the defaults (Drive 25 % + Gain -6.5 dB = unity;
    measured -0.01 dB). Latency 46 (45.5 + 2/4).
  - Both: post-`reset` onset ramp (5 ms starting at the latency) so a type switch's fade-in does not see the
    oversampler's start-up step (DRV failed the harness click check without it).
  Tests (`tests/fx_amp.rs`, 16): `check_type` for AMP/AMP2/DRV/DRV2 (neutral None: no mix/bypass parameter);
  aliasing at 5000.24 Hz, -6 dBFS, full drive: AMP worst -83.1 dBc (cab off, Pre 10 Drive 10) / <= -91.7 dBc cab
  on; DRV <= -102 dBc (all Even/Odd extremes); Even/Odd parity and monotonic H2 / H3 response; Drive / PreAmp
  raise THD; gain staging (DRV defaults unity, AMP defaults within 6 dB); Level / Gain monotonic (DRV Gain exact
  6 dB steps); DRV cuts -3 dB at the corner, shelves +-12 dB; cabinet band limits and removes > 20 dB of HF
  fizz, on/off switch click-free; registry latency == impulse delay (+ minimum-phase group delay); dual halves
  bit-exact with the stereo model per channel and through `process_mono`. Unit tests: schema positions / ranges,
  EQ centre flat, cabinet minimum phase, antiderivatives vs remainder, curve parity.
  Bench (`cargo bench -p x32-blocks --bench fx_amp`, M-series, stereo 64-sample block): AMP 9.4 us, AMP2 10.1 us,
  DRV 8.3 us, DRV2 9.5 us (busy / gliding the same within 0.2 us) -- all < 30 us.
  Hardware-verification items (X062 / tools/verify-hardware): (1) AMP knob voicing (PreAmp/Drive dB ranges, EQ
  corners 180/400/2.8k/120/3.3k Hz) and cabinet curve vs a sweep through the real AMP at Cabinet ON/OFF; (2) AMP
  level at defaults (make-up -22 dB is [I]); (3) DRV Drive range (0..+26 dB inferred) and small-signal unity at
  defaults; (4) DRV Even/Odd: does Even 0 really give no H2 on the X32 (sweep a 1 kHz sine, read H2/H3 vs both
  knobs); (5) DRV Lo/Hi Cut slopes (12 dB/oct assumed) and shelf corner definition; (6) both types' latency (X32
  reports none; ours 47 / 46 samples) and type-switch muting behaviour.
  Checks: `make check` and `make check-full` pass (2026-11-01, after merging main incl. X041k enhance family;
  merge conflicts were additive only: `pub mod`, MODELS lines, `[[bench]]`). Status -> review.
  Proposed follow-ups: none required; models.md 8.12 should list AMP's Level before Low/High (schema order).
- 2026-11-01 coordinator: merged (make check passes).
