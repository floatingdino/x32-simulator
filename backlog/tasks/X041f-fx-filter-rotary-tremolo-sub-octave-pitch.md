---
id: X041f
title: FX family: Filter, rotary, tremolo, sub-octave, pitch
stage: S4
status: in_progress
owner: agent-X041f
depends: [X030, X040, X007]
branch: task/X041f
---

## Goal
Implement the X32 FX types FILT, ROTA, PAN, SUB, PIT, PIT2 (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator: user scenes use SUB (fixtures/rivers-reaper.scn, riversxsam.scn); pitch buffers via ArenaStorage.
- 2026-11-01 agent-X041f: started in worktree .claude/worktrees/x041f (branch task/X041f). Plan: family module `models/filtpitch/` (mood, rotary, panner, sub, pitch), forks of wing-blocks `fx_mod.rs` MOOD/ROTARY/PANNER and `fx_pitch.rs` SUB/PITCH/D-PITCH @ 957b406; pitch lines in an ArenaStorage (x32-dsp pitch made generic over a `LineRead` trait so it can read arena-backed rings).
