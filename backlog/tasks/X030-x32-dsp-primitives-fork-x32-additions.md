---
id: X030
title: x32-dsp primitives (fork + X32 additions)
stage: S3
status: done
owner: agent-X030
depends: [X001, X004]
branch: task/X030
---

## Goal
Confirm forked primitives cover X32 needs; add any missing (e.g. X32-specific EQ prototypes, true-peak/RMS detectors, LUFS).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Unit tests + benches for added primitives

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X030: start. Worktree .claude/worktrees/x030 on task/X030. Plan: gap analysis of x32-dsp vs X031-X034, X039, X041a-l, X056; port generic primitives buried in wing-blocks models (LFO/noise/drift, AHR envelope, crossfading tap, Schroeder allpass/comb/Hadamard, lane biquads, grain pitch shifter, ADAA shapers, gain computer + sliding max, Orfanidis/Massberg/Bessel/LR-crossover designs) and wing-render loudness (made RT-safe) + new true-peak/correlation meters; doc docs/research/dsp-primitives.md.
- 2026-11-01 agent-X030: done, status review (branch task/X030, not merged).
  Gap analysis + task map: docs/research/dsp-primitives.md (new). Added to crates/x32-dsp:
  - new modules: src/design.rs (Orfanidis decramped PEQ, Massberg analog-matched LP 1st/2nd, Bessel 1-8 with
    phase/-3 dB/delay normalisation, shelf1/tilt, allpass_of, LrCrossover LR4/LR8, BandSplitter 2-6 bands flat sum),
    src/lfo.rs (Lfo, wave shapes, Rng, Drift, SampleHold), src/diffuse.rs (SchroederAllpass, DampedComb, hadamard,
    householder, sign, t60_gain), src/pitch.rs (GrainVoice/ShiftCfg/Shifter/search_jump/grain_step/ratio),
    src/shaper.rs (soft_clip, ln_cosh, audio_taper, Adaa1, BiasedTanh, Curve+Adaa2, RectAdaa), src/dynamics.rs
    (soft_knee, compressor/expander gain, limiter_gain, isp_peak, SlidingMax, MovingAverage), src/loudness.rs
    (RT-safe BS.1770 LoudnessMeter M/S/I/LRA with histogram gating, TruePeakMeter 4x/128 taps, CorrelationMeter).
  - additions: detector::AhrEnvelope, smooth::SlewGlide, delay::{CrossfadeTap, Interp, FixedDelay},
    bank::LaneBiquads; lib.rs module map + re-exports.
  - tests/no_alloc.rs: new test x030_primitives_do_not_allocate (all process paths + design fns).
  - benches/prims.rs (+ [[bench]] prims in Cargo.toml): 26 benches.
  Sources: wing-simulator @ 957b406 fx_mod/fx_delay/fx_reverb core/fx_pitch/fx_enhance/fx_amp/comp_opto/
  fx_eqdyn limiter+combinator/wingcoef lp12/lp6, apps/wing-render loudness.rs (noted per module doc). Wing model
  code (laws, engines, presets, wingcoef tables) deliberately not ported.
  How to test: `make check-full`; `cargo test -p x32-dsp`; `cargo bench -p x32-dsp --bench prims`.
  Results: make check and make check-full pass (x32-dsp: 77 unit tests, 2 no-alloc tests); clippy clean also for
  --target x86_64-unknown-linux-gnu and x86_64-pc-windows-msvc; all 45 x32-dsp benches run (`-- --test`); timings
  in dsp-primitives.md §2.2 (e.g. pitch voice 1.2 us, true peak stereo 2.3 us, loudness stereo 0.41 us per 64).
  Proposed follow-ups: (1) VEQ prototype in design.rs once X007/X033 measure it; (2) LR2 (12 dB/oct) option for
  LrCrossover/BandSplitter if X041h CMB's 12 dB slope needs it (HP polarity inversion); (3) tabulate Bessel poles
  if Db3 designs (32 us) are ever needed per block; (4) SIMD TruePeakMeter if X056 meters many busses.
- 2026-11-01 coordinator: merged. VEQ law is known from X007 (reference-curves.md) -> X033 adds it to design.rs.
