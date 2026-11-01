---
id: X041b
title: FX family: Lexicon-480L-style reverb engine
stage: S4
status: done
owner: agent-X041b
depends: [X030, X040, X007, X006]
branch: task/X041b
---

## Goal
Implement the X32 FX types HALL, AMBI, RPLT, ROOM, CHAM, PLAT (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 agent-X041b: started in worktree .claude/worktrees/x041b (branch task/X041b). Plan: fork wing
  fx_reverb core (@957b406) to models/reverb/core.rs with its large buffers (pre-delay rings, FDN lines, echo
  lines) in an `ArenaStorage`; add the shared per-slot arena `fx/pool.rs` (FxModel::arena_len /
  attach_arena, rack attaches one arena per FX slot to every stereo instance) so the 6 reverbs (and later
  delays/vintage reverbs) cost one model's memory per slot instead of the sum.
- 2026-11-01 agent-X041b: review. Merged main (X041d delays, X041a TEQ) twice; only additive conflicts
  (models/mod.rs registrations, Cargo.toml [[bench]], fx-framework.md follow-up line).
  Files: `crates/x32-blocks/src/fx/pool.rs` (new shared facility: `SlotArena`, `ArenaStorage`),
  `fx/mod.rs` (`FxModel::arena_len`, `unsafe attach_arena`, default no-ops), `fx/rack.rs` (one arena per slot
  attached to its stereo instances in `with_filter`), `models/reverb/{mod,core,hall,ambi,rplt,room,cham,plat}.rs`,
  `models/mod.rs` (`pub mod reverb` + 6 registrations), `tests/fx_reverb.rs`, `benches/fx_reverb.rs`,
  `Cargo.toml` ([[bench]] fx_reverb), docs/research/fx-framework.md section 6 (arena) / 10.
  Engine: forked WING fx_reverb core @957b406 (FDN 8/16 lines, Jot 3-band absorbent gains, Hadamard, ER bank
  for Shape/Spread, recirculating / plain echoes). X32 changes: buffers in an ArenaStorage; echoes measured from
  the end of the pre-delay [I]; output Level gain; in-loop allpass gain reduced when the allpass is longer than
  the shortest line (X32 sizes down to 4 m); input diffuser gain capped so its own ring < Decay/4; size reduced
  so the longest loop gives >= 8 passes per T60 (only Decay < ~0.5 s, mirrors the 480L's size-dependent RT range).
  Without these, short decays / tiny sizes measured 15..30 % long. Mappings per type in each file's doc ([I]).
  Memory: 0.26-0.92 MB per reverb at 48 kHz; per FX 1-4 slot 0.92 MB shared instead of 4.06 MB.
  Tests (tests/fx_reverb.rs, 24): check_type for all 6; T60 (500/1k/2k octaves, L+R) within 10 % at 3 decays per
  type and at size extremes; slow full-range sweep (9 decays per type, 0.2..29 s) within 10 % (15 % below 0.45 s,
  worst measured +10.1 % ROOM 0.3 s); BassMult LF/mid ratio within 15 % (worst -9.8 %); damping HF T60;
  pre-delay exact to the sample (0/2/38/200 ms); LoCut/HiCut -3.01 dB at the corner (+-0.25 dB); IACC < 0.3
  with Spread max (0.23-0.27); Level +-12 dB exact; CHAM reflections and ROOM/RPLT echoes at set times/levels
  incl. feedback sign; silence tails exactly zero, no subnormal output/state, no CPU rise on the tail; Rivers.scn
  ROOM/HALL and rivers-reaper.scn / riversxsam.scn HALL (Decay 5 s) / PLAT parsed from the fixtures and rendered
  clean; rack switch HALL->ROOM->HALL through the shared arena starts each from silence.
  Bench (cargo bench -p x32-blocks --bench fx_reverb, M-series, stereo 64-sample block): HALL 8.7 µs, AMBI 4.6,
  RPLT 6.1, ROOM 4.3, CHAM 4.6, PLAT 6.3, ROOM@Rivers 4.4, HALL@Rivers 6.2, HALL size 100 6.5 (target < 30).
  `make check` and the check-full set pass (cargo test --workspace --release --include-ignored). Under heavy
  machine load (load avg 25 from parallel agents) x32-engine `deadline`, x32-sim `milestone_v0_2` and a harness
  CPU budget flaked once each and pass on rerun.
  Proposed follow-ups: (1) X041d delay.rs onto `ArenaStorage` (3 lines per model, see fx-framework.md 6) and
  later PIT / combos; (2) X062 hardware IRs to tune ER/echo levels, HF ratios, crossovers and the Size/Decay
  coupling (all [I]); (3) X041c/X041g can reuse `models::reverb::core` (V-REV rear outputs, 4-band decay and
  chorus kept from WING).
- 2026-11-01 coordinator: merged (make check passes).
