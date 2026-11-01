---
id: X041j
title: FX family: Vintage compressors (Fair/Leisure/Ultimo)
stage: S4
status: done
owner: agent-X041j
depends: [X030, X040, X007, X006]
branch: task/X041j
---

## Goal
Implement the X32 FX types FAC, FAC1M, FAC2, LEC, LEC2, ULC, ULC2 (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 agent-X041j: started (deps X030, X040, X007, X006 done). Worktree .claude/worktrees/x041j.
- 2026-11-01 agent-X041j: implemented all 7 types, committed 18ea38b, then bench/clippy; merged main (X041d) 77da818
  (merge-union duplicated the GEQ registration lines: fixed by hand). **Ready for review.**
  Files: `crates/x32-blocks/src/models/vcomp/{mod,fair,leisure,ultimo}.rs` (new, `pub mod vcomp`),
  `models/mod.rs` (+1 mod line, +7 registrations), `tests/fx_vcomp.rs`, `benches/fx_vcomp.rs`, Cargo.toml `[[bench]] fx_vcomp`.
  Design: forked from wing-simulator @ 957b406, comp_opto.rs (F670 -> Fair, LA -> Leisure) and comp_fet.rs (76LA -> Ultimo,
  NSTR and side chain removed, generalised to 1/2 channels). A shared `Shell<Core>` handles `On` (10 ms fade; fully off =
  bit-exact dry, zero latency, model not run, state reset on re-enable), the ParamBank, GR telemetry and meter words (GR gains
  in /meters/10 words 0/1 per half, so dual / M-S show A in 0-1 and B in 2-3). Duals: `Build::Dual` + `HalfMap::Split(7/5/6)`.
  FAC1M: `Fac1m` = generic `MidSide` (Table map, `On` = `Route::Both`) of two one-channel Fair halves, plus a bypass once the
  halves have faded out, because the M/S matrix itself is not bit-exact (rounding).
  X32 knob laws (sources in module docs): LEC from Drew Brashler's X32 Leisure measurements (Gain 40 = -0.45 dB,
  100 = +28 dB, 0 = mute; PeakRed 36 starts compressing at -18 dBFS; ~25 dB maximum GR; release 60 ms to 50 %, then 1-15 s);
  ULC from his X32 Ultimo measurements (In unity -33 dB with onset at -15 dBFS, Out unity -21 dB, ALL +1 dB, knobs 7 = fastest).
  FAC: Balance/DCBias semantics from the UAD 670 manual quoted in his Fair tutorial (DCBias clockwise = lower ratio, wider knee,
  lower threshold; Balance centre = calibrated, minimum thud, opposite thud polarity either side). FAC_AMP_DB = 16.5 [H]
  makes the X32 defaults and the Rivers FAC2 setting unity below threshold. Time 1-6 = 670 manual table.
  ULC control path runs at 8x (384 kHz) instead of Wing's 16x (Wing's measurement: -86 vs -100 dBc aliasing); this halves the
  cost because ULC2 runs two independent paths. Latency 53 samples while on, reported via `max_latency` / registry; FAC/LEC 0.
  Tests: harness `check_type` for all 7 (neutral = On OFF; ULC uses a debug-only budget of 300 µs because x32-dsp is not
  opt-level 2 in dev; release keeps the 30 µs default). Unit tests: Fair static law settles, vari-mu ratio rises with GR,
  Input/Thresh/DCBias/Out move the curve as documented, Time 1-4 release within 5 %, positions 5/6 programme dependent, Balance
  thud polarity, On bypass; Leisure Gain law vs X32 measurements, PeakRed onset/range, COMP 3:1 / LIM 20:1, attack 5-30 ms,
  50 % release 40-80 ms and complete 0.7-1.8 s (short history) vs 9-16 s (long); Ultimo knob endpoints, X32 unity/onset,
  ratio slopes incl. ALL dip, tone follows the static curve, attack/release constants at control rate, latency alignment,
  10 kHz aliasing < -80 dBc (8:1 and ALL, fastest), THD 0.05-0.6 % at ~9 dB GR. Integration: FAC1M M/S (mono in -> mono out,
  pure side untouched, shared On bit-exact, identity when both pass), latency from the registry, dual meter words, Rivers FAC2
  (mtx pair) / LEC2 (channels) plausible GR, and every vintage-compressor line in fixtures/*.scn (Rivers, rivers-reaper,
  riversxsam) round-trips and renders with < 15 dB GR.
  Results: `make check-full` passes (2:21). `make check`: one failure, `x32-sim audio::tests::driver_rivers_soundcheck_mix_reaches_host_output`
  ("card outs carry the stage box", 0.32), under load average ~24; it passed in check-full and in 3 reruns. Timing flake,
  not FX related (see follow-ups).
  Bench (`cargo bench -p x32-blocks --bench fx_vcomp`, M-series, stereo 64-sample block; machine shared with other agents,
  load average 18-24, so best of runs): FAC 2.0 µs, FAC1M 3.8, FAC2 3.8, LEC 3.1, LEC2 6.0, ULC 7.2, ULC2 ~22 (noisy),
  Rivers FAC2 + LEC2 together ~10 µs quiet (19.6 under load). All under the 30 µs per-slot budget.
  Hardware verification (tools/verify-hardware, X062): (1) FAC: static curve at Thresh 0/5/10 and DCBias 0/50/100, unity point
  of In/Out (FAC_AMP_DB hypothesis), Balance thud amount at +-100 and why the default is 55, Time 5/6 programme dependence;
  (2) LEC: COMP vs LIM curve at PeakRed 100, release tail after 20 s of 10 dB GR; (3) ULC: per-ratio threshold offsets / knee
  widths, ALL dip/overshoot, programme-dependent release, X32 latency of the ULC insert (we add 53 samples); (4) meter layout
  of /meters/10 and /14 for these types (protocol.md 12.6); (5) does X32 mute/fade on FX On toggle and does On=OFF keep latency.
  Proposed follow-ups: `[profile.dev.package.x32-dsp] opt-level = 2` (oversampler-heavy FX are ~30x slower in debug tests);
  look into the x32-sim soundcheck flake under load.
- 2026-11-01 coordinator: merged (make check passes).
