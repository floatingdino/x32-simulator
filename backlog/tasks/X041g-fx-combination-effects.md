---
id: X041g
title: FX family: Combination effects
stage: S4
status: done
owner: agent-X041g
depends: [X030, X040, X007, X041b, X041d, X041e]
branch: task/X041g
---

## Goal
Implement the X32 FX types D/RV, CR/R, FL/R, D/CR, D/FL, MODD (size M) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator (from X041d): reuse models/delay.rs delay line + crossfading read head (make crate-public).
- 2026-11-01 coordinator: reuse models::reverb::core for the chamber in combos and models/delay.rs; use ArenaStorage.
- 2026-11-01 coordinator (from X041e): build combos on public models::modulation::ModDelayCore (+ reverb::core, delay.rs).
- 2026-11-01 agent-X041g: started. Plan: `models/combo.rs` one `Combo` model (A effect, B effect fed by `x + xf (A - x)`, balance, mix) over delay.rs `Head`/`Cut`/`Smooth` (now `pub(crate)`, `Head` generic over a `Ring` trait), `ModDelayCore`, `ReverbCore<8>` (WING DEL/REV geometry). Delay lines live in an `ArenaStorage` side by side with the reverb core's (new additive API: `ArenaStorage::attach_at` / `share_owner`, `ReverbCore::attach_arena_at`).
- 2026-11-01 agent-X041g: review. Files: `crates/x32-blocks/src/models/combo.rs` (new: `Combo` for all six types,
  module doc = parameter tables, DSP diagram, [I] list), `models/mod.rs` (`pub mod combo` + 6 registrations),
  `Cargo.toml` (`[[bench]] fx_combo`), `benches/fx_combo.rs`, `tests/fx_combo.rs` (25 tests). Shared modules,
  additive and behaviour-preserving: `models/delay.rs` (`Head`, `Smooth`, `Cut`, `loop_gain` now `pub(crate)`;
  `Head::read/read_pair` generic over a new `Ring` trait implemented by `Line`), `fx/pool.rs`
  (`ArenaStorage::attach_at(arena, offset)`, `share_owner(&other)`; `attach` = `attach_at(.., 0)`; unit test),
  `models/reverb/core.rs` (`ReverbCore::attach_arena_at(arena, offset, owner)`).
  Design: A effect, B effect fed by `x + xf (A - x)`, balance `(min(1, 1 - b), min(1, 1 + b))` (centre 0 dB both),
  `out = (1 - mix) x + mix wet`. D types: A = delay (L = Time, R = Time x Pattern, X patterns cross the loop, FeedHC
  1-pole LP in the loop), xf = X-Feed. CR/R, FL/R: A = chorus/flanger, B = chamber in series. MODD: A = chorus(delay)
  (both sides Time x Factor, FeedLC/FeedHC in the loop, echo tapped 5 ms early into a 5 ms chorus so echoes land
  exactly), B = reverb, SER/PAR = xf 1/0 (glides). Chamber = `ReverbCore<8>` with WING DEL/REV geometry (`CHAMBER`);
  MODD AMB/CLUB/HALL = presets (`MODD_ROOMS`: 0.08/0.2/0.45 s T60 per Decay unit, size 0.3/0.6/1.2). Delay lines
  (any length, O(1) clear) + the chamber sit side by side in one arena layout; the model claims via the line storage.
  Tests (`cargo test -p x32-blocks --test fx_combo`): check_type x6 (neutral Mix 0); delay section == DLY bit-exact
  (<= 1e-6) at equivalent settings incl. X = Mode X; exact delay times for all 14 patterns and all 4 MODD factors;
  X cross-feed; feedback per repeat; chamber T60 within 15 % of Decay at 0.5/1.5/4 s for D/RV, CR/R, FL/R (measured
  +0.1..+3.4 %) and within 15 % of standalone CHAM; chorus/flanger == CRS/FLNG at equivalent settings (max diff 0)
  and LFO rate = Speed; balance extremes/linearity and mix law for all 6; X-Feed onset (B hears the input at 0, only
  the delay at 100, linear at 50); CR/R & FL/R series; MODD SER vs PAR; MODD AMB < CLUB < HALL (0.41/1.00/2.24 s at
  Decay 5, within 15 % of the preset); arena: parts start clean after another model used the arena, rack switch
  HALL <-> D/RV starts from silence.
  Bench (`cargo bench -p x32-blocks --bench fx_combo`, M-series, 48 kHz/64, under load from other agents): D/RV 10.2 us,
  CR/R 11.7, FL/R 11.0, D/CR 1.83, D/FL 2.28, MODD 6.1; D/FL cross full feed 2.36; MODD PAR HALL full depth 6.2.
  Memory (arena at 48 kHz): D/RV 1.55 MB, CR/R/FL/R 0.39 MB, D/CR/D/FL 1.15 MB, MODD 2.12 MB, so an FX 1-4 slot
  arena grows from 0.92 MB to 2.12 MB (+1.2 MB per slot, 4.8 MB total); chorus/flanger lines (<0.1 s) stay owned.
  `make check-full` (fmt, clippy, release tests incl. ignored) passed after merging main (X041k). Known load flakes
  seen in reruns, not chased (X064): `vrev_generic` CPU budget, `x32-engine` deadline test, `x32-sim` audio driver
  tests (Priming/xruns at 127 % load).
  Proposed follow-ups: (1) hardware check (X062) of the [I] items: A/B topology and X-Feed law, CR/R/FL/R series,
  balance law, MODD Factor on both sides, chorus centre/anti-phase, room presets and the Decay unit; (2) if slot
  memory matters, MODD could run one mono line (both sides share Time x Factor) to bring the slot arena to 1.55 MB;
  (3) docs/research/fx-framework.md section 6 memory note could list the combos (left unedited to keep merges small).
- 2026-11-01 coordinator: merged a598ac4; debug make check fails drv_generic/modd_generic click bound -> sent back for fix (in progress).
- 2026-11-01 agent-X041g: fix for main red after the X041g merge (~20 harness click failures across fx_combo, fx_delay,
  fx_filtpitch, fx_modulation, fx_reverb, fx_vintage; debug and release alike). Cause: not the shared-module
  changes but `harness::switch_partner`, which prefers an unimplemented (pass-through stub) partner type. The six
  combos were the last stubs, so with X041g every type's click check switches from a real type instead (FX 1-4:
  HALL). An inserted slot passes the **dry** input between the old type's fade-out and the new type's fade-in
  (fx-framework.md section 6), and with a wet-only or mostly-wet partner that dry passage is louder than both steady
  states, which `click_excess` did not allow (D/RV: max step 0.0030 = the dry sine's own slope, in the dry
  window; identical with and without any model change). Fix: `harness::click_excess_via_dry` (the dry input is
  a third steady state: bound = largest step of before / after / dry + the steeper of the before->dry and
  dry->after crossfade slopes + CLICK; never below the old bound) used by `click_free_switch`; unit test shows it
  accepts silence -> dry -> quarter fades and still flags a hard cut. Also a real model fix found on the way:
  `Combo` now fades its effects' input in over `INPUT_ONSET_S` (10 ms) after a reset (dry path untouched), so a
  switch onto a running signal is not repeated as a step by the delay seconds later
  (`a_reset_onto_a_running_signal_echoes_no_step`: 0.25 step without, < 2x sine slope with); test `render` adds a
  silent pre-roll. `cargo test --workspace` (debug) and `--release -- --include-ignored`, `--no-fail-fast`: all
  pass; fmt and clippy clean.
- 2026-11-01 coordinator: merged (make check passes after X041g harness fix).
