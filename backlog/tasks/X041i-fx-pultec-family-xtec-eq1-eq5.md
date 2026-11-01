---
id: X041i
title: FX family: Pultec family (Xtec EQ1/EQ5)
stage: S4
status: in_progress
owner: agent-X041i
depends: [X030, X040, X007, X006]
branch: task/X041i
---

## Goal
Implement the X32 FX types P1A, P1A2, PQ5, PQ5S (size M) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 agent-X041i: started in worktree .claude/worktrees/x041i (branch task/X041i). Plan: fork wing-blocks eq_alt/pulsar.rs @ 957b406 into models/pultec/ split as EQ1 (P1A/P1A2) and EQ5 (PQ5/PQ5S), On/fade via vcomp::Shell, Gain + [H] output transformer (LF saturation, HF roll-off; Wing has no colouration).
