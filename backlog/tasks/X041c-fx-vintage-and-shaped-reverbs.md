---
id: X041c
title: FX family: Vintage and shaped reverbs
stage: S4
status: done
owner: agent-X041c
depends: [X030, X040, X007, X006, X041b]
branch: task/X041c
---

## Goal
Implement the X32 FX types VREV, VRM, GATE, RVRS (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator: reuse models::reverb::core (X041b; keeps WING rear-output, 4-band decay, chorus); use fx::pool ArenaStorage (docs/research/fx-framework.md §6).
- 2026-11-01 agent-X041c: started in worktree .claude/worktrees/x041c (branch task/X041c). Plan: new family module
  `models/vintage/` (`pub mod vintage;`): VREV / VRM = fork of WING `fx_reverb/vintage.rs` (V-REV / V-ROOM wrapper:
  band-limit, transformer, freeze) on the X041b `reverb::core` (arena-backed); GATE / RVRS = linear shaped
  tapped-delay-line reverbs (input-independent envelope, Lexicon/AMS nonlin/reverse style) with their ring in an
  `ArenaStorage`. Tests tests/fx_vintage.rs, bench benches/fx_vintage.rs.
- 2026-11-01 agent-X041c: done, `status: review` (branch task/X041c, main merged in at 95b6216, no conflicts).
  Files: `crates/x32-blocks/src/models/vintage/{mod,vrev,vrm,shaped}.rs` (new family module, `pub mod vintage;`
  + 4 registrations in models/mod.rs), `tests/fx_vintage.rs`, `benches/fx_vintage.rs` (+ `[[bench]] fx_vintage`),
  and two small, isolated changes in X041b's `models/reverb/core.rs` (no X041b type reaches either path):
  (1) rear output tap vectors = Hadamard rows 2/3 x one sign vector (WING's sign(71)/sign(89) correlated by -0.5
  at 8 lines: VREV REAR L/R were half correlated); (2) a block with mod depth 0 (settled) and no size glide reads
  the FDN at whole samples (lossless; a frozen VRM drained ~0.25 dB/s through the fractional Lagrange read).
  Design: VREV / VRM fork WING V-REV / V-ROOM (`vintage.rs` @ 957b406) as `VintageReverb<N>` on the X041b core
  (arena-backed): input transformer, band-limit crossfade, freeze input mute, noise floor. X32 deltas [I]: VREV
  `Mod` = LFO depth (WING: rate); `Vintage` = whole EMT character (input transformer tanh(1.8x)/1.8, 12 kHz
  band-limit + HI CUT ceiling, -84 dBFS noise floor), OFF = clean full band so HiCut 10..20 kHz is usable;
  VRM Size 2..100 -> scale 0.2..1, Level +-12, no ADD, Freeze also stops modulation. GATE / RVRS are NOT the WING
  trigger-gate / capture-reverse models: they are linear shaped tapped-delay lines (AMS / Lexicon nonlin /
  reverse programs are input-independent envelopes): 4 short allpass diffusers -> ring (ArenaStorage) -> up to
  192 jittered taps per side over [PreDelay, PreDelay + Decay), gains = envelope x sign, unit energy; GATE
  envelope = Attack ms raised-cosine rise, 4 dB droop, 4 ms release ending at Decay; RVRS = reversed exponential,
  1.2 x Rise dB swell peaking at Decay, 3 ms cut; tap window ends 0.75 x diffuser ring early so the audible end
  is at Decay; parameter changes crossfade tap sets (20 ms). Mappings in each module doc. Arena: GATE/RVRS/VRM
  0.52 MB, VREV 0.39 MB at 48 kHz (all below X041b's largest: no extra slot memory).
  Tests (tests/fx_vintage.rs, 28 + 1 ignored): check_type x4 (round trip, silence/fuzz, no alloc incl. rack
  switch, CPU budget, click-free switch); schema order; VREV/VRM T60 vs Decay (Schroeder, 500 Hz-2 kHz) within
  15 % (measured within 6 %; full range in the ignored test, 0.1..20 s VRM within 4.1 %); LO/HI MULT ratios
  (within 13 %); VREV Vintage (H3 -128 dB OFF / -36 dB ON at -3 dBFS, noise floor -84.0 dBFS, 15 kHz -22 dB),
  REAR (tail corr 0.24 vs FRONT, L/R orthogonal, no ER), Mod 0 static; VRM ER L/R at RevDelay + ER exact (area
  0.58 vs 0.6), Freeze holds (-0.2 dB over 9 s, input muted, decays after unfreeze); GATE cut at Decay (measured
  140/313/571/1002 ms for 140..1000: < 0.3 %), > 40 dB down 10 ms after, hold flat, Attack shapes onset,
  density/spread/level; RVRS rises over Decay, peaks in the last window, depth and Rise timing (within 8 %),
  linear trigger behaviour (a -60 dBFS hit = same swell -60 dB, two hits superimpose, each cut at its end,
  sustained input gives steady output); sample-exact pre-delays x4; Level +-12; shelf/LoCut; silence -> exact
  zero; click-free tap-set crossfades (harness click_excess); rack HALL -> GATE/VRM/RVRS clean arena.
  `make check`: fmt + clippy clean, all x32-blocks tests pass; `make check-full`: all X041c tests pass incl.
  ignored. Failures seen only under machine load (load avg 30-50 from concurrent agents): x32-engine
  `deadline` (hot p99 14.6 ms, independent of x32-blocks), `ulc_generic` (debug CPU budget, X041j) and once
  `hall_generic` / `cham_generic` CPU budget in the parallel release run — all pass when re-run alone.
  Bench (cargo bench -p x32-blocks --bench fx_vintage, M-series, stereo 64-sample block, load ~28 so upper
  bounds): VREV 7.7 µs (Vintage ON + REAR 5.1), VRM 14.1 (size 100: 6.6, freeze 4.9), GATE 2.0 (density 50:
  3.1), RVRS 3.5, worst case every block crossfading + rebuilding taps in commit: GATE 8.3, RVRS 11.9 (< 30).
  Proposed follow-ups: X062 hardware IRs for all four (envelope shapes, Vintage noise/bandwidth, QRS bandwidth,
  Attack/Rise units are [I]); fx-framework.md map row for `models/vintage/` (left out to keep merges additive).
- 2026-11-01 agent-X041c: merged main again (bfee51f: X041e/f/i landed; models/mod.rs + Cargo.toml [[bench]]
  conflicts were purely additive, resolved with tools/merge-union.py). Implementing VRM broke two x32-sim audit
  tests that relied on the power-on FX 1 (VRM) being a dry stub (`insert_slot_bypass`,
  `fx_return_strips_with_a_dry_slot`): they now select a flat GEQ (bit-exact dry) first — apps/x32-sim/src/audit.rs,
  test-only. Final `cargo test --workspace --release --no-fail-fast -- --include-ignored` (load ~15): all pass
  except x32-sim `milestone_v0_2` (load flake, passes on rerun, as X041b noted); fmt + clippy clean.
- 2026-11-01 coordinator: merged.
