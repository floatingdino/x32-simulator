---
id: X041b
title: FX family: Lexicon-480L-style reverb engine
stage: S4
status: in_progress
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
- [ ] Generic FX tests per type: param round-trip, silence/NaN safety, bit-exact dry at mix 0, A/B independence for
      dual types, zero RT alloc, CPU budget bench, click-free type switching
- [ ] Type-specific tests from docs/research/models.md §9 (and reference curves from X007 where available)
- [ ] Family merge convention (backlog/README.md): own `pub mod`, one registration line per model, own `[[bench]]`
- [ ] `make check-full` passes

## Log
- 2026-11-01 coordinator: created from X004 models.md §9 decomposition.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 agent-X041b: started in worktree .claude/worktrees/x041b (branch task/X041b). Plan: fork wing
  fx_reverb core (@957b406) to models/reverb/core.rs with its large buffers (pre-delay rings, FDN lines, echo
  lines) in an `ArenaStorage`; add the shared per-slot arena `fx/pool.rs` (FxModel::arena_len /
  attach_arena, rack attaches one arena per FX slot to every stereo instance) so the 6 reverbs (and later
  delays/vintage reverbs) cost one model's memory per slot instead of the sum.
