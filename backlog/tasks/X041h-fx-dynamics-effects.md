---
id: X041h
title: FX family: Dynamics effects
stage: S4
status: done
owner: agent-X041h
depends: [X030, X040, X007]
branch: task/X041h
---

## Goal
Implement the X32 FX types DES, DES2, WAVD, LIM, CMB, CMB2 (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator (X030): LrCrossover/BandSplitter only 24/48 dB/oct; add LR2 if CMB uses 12 dB/oct.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 agent-X041h: started in .claude/worktrees/x041h. LR2 (12 dB/oct, HP polarity inverted, 1st-order all-pass compensation) added to x32-dsp `LrCrossover`/`BandSplitter`. Models in `crates/x32-blocks/src/models/dynfx/` (deesser, wave, limiter, combinator), registered in models/mod.rs. Next: tests/fx_dynfx.rs (harness + type-specific), bench.
- 2026-11-01 agent-X041h: **review**. Branch task/X041h (main merged incl. X041d, X041a; models/mod.rs, Cargo.toml [[bench]] additive only).
  Files: `crates/x32-blocks/src/models/dynfx/{mod,deesser,wave,limiter,combinator}.rs` (forked from wing-simulator @ 957b406:
  DE-S2, WAVE, LIMITER, C5-CMB), `models/mod.rs` (+1 mod, +6 entries), `tests/fx_dynfx.rs`, `benches/fx_dynfx.rs`, Cargo.toml
  `[[bench]] fx_dynfx`, `x32-dsp/src/design.rs` (LR2 = order 2 in `LrCrossover`/`BandSplitter`, test), dsp-primitives.md follow-up 2.
  - Topologies: DES stereo (ST linked / M-S); DES2 dual `HalfMap::Table` (`LowA HighA LowB HighB MaleA MaleB`); WAVD dual Split(3);
    LIM stereo (STLink switch); CMB stereo; CMB2 dual Split(29). Exact params/ranges/order from the schema via TypeSpec/ParamBank.
  - Meter words: per-half layout (/10: 2 words, /14: 5 words) placed with the generic dual layout (A = L/mid, B = R/side);
    DES: LOW/HIGH band gains; WAVD: shaping gain, out peak; LIM: GR gain, out peak | in peak; CMB: max-band GR gain, out peak |
    5 band words per MeterSel (GR gain / band peak / SBC gain). GR via `gain_reduction_db`.
  - Latency: LIM constant 1 ms + 16 = 64 samples at 48 kHz (`latency` = `max_latency`, read via Registry::max_latency in tests);
    others 0. The LIM detector now uses the BS.1770 4x interpolator (TruePeakMeter): the WING Catmull-Rom estimate let 3 kHz /
    noise content over the ceiling by ~0.8 dBTP. Brickwall: running min of the required gain over [s-1, s+A-1], rebuilt from
    history on attack/link change (sample ceiling exact incl. automation, tested).
  - Click-free switch aids: LIM fades its output in over 256 samples after reset (delay-line fill); WAVD primes its followers
    to the first block's level after reset (no false onset when switched onto a running signal).
  - Tests (`cargo test -p x32-blocks --test fx_dynfx`, 25): check_type for all 6 (neutral: DES/DES2/WAVD defaults, CMB On OFF,
    CMB2 OnA/OnB OFF; LIM no neutral: look-ahead); LIM sample ceiling (4 settings + attack/link automation), true peak <= ceiling
    + 0.1 dB (programme, white noise, 12 kHz near-fs/4 sine; attack 0.05 and 1 ms), latency from the registry, attack = look-ahead
    ramp, release tau within 15 %, AutoGain on/off, STLink; DES 7 kHz cut vs 500 Hz bit-exact, level independence, amount cap,
    MALE/FEM bands, M/S side amounts, DES2 halves; WAVD crest factor and onset/body +-, sustain tail +-, steady tone unity, out
    gain; CMB flat sum (12/48, XOSpc -50/0/+50, < 0.05 dB), per-band GR + static curve (ratios 2/4/LIM), solo, SBC + Lock, off
    bit-exact, CMB2 halves; scene settings of Rivers/rivers-reaper/riversxsam (LIM 6.0 -1.0|-0.5 ..., DES2 4 21 14 27 MALE MALE).
  - Bench (M-series, 64-sample block, `cargo bench -p x32-blocks --bench fx_dynfx`; machine shared, noisy): DES ST stereo 1.3 us,
    DES M/S 2.0 us, LIM 5.8 us, CMB LR8 5.3 us, CMB LR2 3.3 us, DES2 half 1.1 us, WAVD half 0.7 us, CMB2 half 2.9 us.
  - `make check-full` passes (merged tree).
  - Assumptions [H]/[I] to verify on hardware (tools/verify-hardware, X062): DES positions 3/4 = side amounts (X32-Edit names
    LowS/HighS; OSC PDF says R) and ST = linked; DES band centres (FEM 6.5/11 kHz, MALE 5/8.5 kHz), onset/slope/20 dB max,
    0.5/40 ms attack/release; WAVD % -> dB law (+-15 dB attack, +-24 dB sustain) and all follower time constants; LIM Squeeze
    (release speed-up) and AutoGain semantics (OFF = output compensated by -InGain), knee shape, attack = look-ahead ramp, X32
    latency of the split stereo LIM insert on buses 13/14; CMB crossover law for XOSpc (spacing around 632 Hz, 79.6..5024 Hz at 0),
    Attack unit (ms, 0 -> 0.05 ms), Lock = excluded from SBC (WING has a band bypass there), SBC strength/speed law, MeterSel word
    meaning, hard knee, linked detection; /meters/10 and /14 word layouts for all six types.
  - Proposed follow-ups: per-type meter layouts once protocol.md 12.6 is resolved; vectorise the LIM interpolator (TruePeakMeter
    128 MACs/channel-sample, most of LIM's 5.8 us).
- 2026-11-01 coordinator: merged (make check passes).
