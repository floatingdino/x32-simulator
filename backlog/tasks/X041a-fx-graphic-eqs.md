---
id: X041a
title: FX family: Graphic EQs
stage: S4
status: in_progress
owner: agent-X041a
depends: [X030, X040, X007]
branch: task/X041a
---

## Goal
Implement the X32 FX types GEQ, GEQ2, TEQ, TEQ2 (size S) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): no GEQ/TEQ oracle in X32-Edit; hypothesis: Wing fx_parchg_geq Q = 4.32*10^(|g|/40); flag for hardware verification.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): GEQ/GEQ2 reference models exist (models/geq.rs, Wing proportional Q, unverified): verify Q law, add TEQ/TEQ2.
- 2026-11-01 agent-X041a: started in .claude/worktrees/x041a (branch task/X041a). Plan: keep GEQ on the WING STD law (no public X32 data contradicts it), TEQ = WING TRU Q law with internal gains solved (Levenberg-Marquardt on the 31 centre responses) on a shared background solver thread, coefficients handed to the RT side through a seqlock mailbox; an instant closed-form WING TRU estimate is applied on commit until the solve lands.
