---
id: X041g
title: FX family: Combination effects
stage: S4
status: in_progress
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
- [ ] Generic FX tests per type: param round-trip, silence/NaN safety, bit-exact dry at mix 0, A/B independence for
      dual types, zero RT alloc, CPU budget bench, click-free type switching
- [ ] Type-specific tests from docs/research/models.md §9 (and reference curves from X007 where available)
- [ ] Family merge convention (backlog/README.md): own `pub mod`, one registration line per model, own `[[bench]]`
- [ ] `make check-full` passes

## Log
- 2026-11-01 coordinator: created from X004 models.md §9 decomposition.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 coordinator (from X041d): reuse models/delay.rs delay line + crossfading read head (make crate-public).
- 2026-11-01 coordinator: reuse models::reverb::core for the chamber in combos and models/delay.rs; use ArenaStorage.
- 2026-11-01 coordinator (from X041e): build combos on public models::modulation::ModDelayCore (+ reverb::core, delay.rs).
- 2026-11-01 agent-X041g: started. Plan: `models/combo.rs` one `Combo` model (A effect, B effect fed by `x + xf (A - x)`, balance, mix) over delay.rs `Head`/`Cut`/`Smooth` (now `pub(crate)`, `Head` generic over a `Ring` trait), `ModDelayCore`, `ReverbCore<8>` (WING DEL/REV geometry). Delay lines live in an `ArenaStorage` side by side with the reverb core's (new additive API: `ArenaStorage::attach_at` / `share_owner`, `ReverbCore::attach_arena_at`).
