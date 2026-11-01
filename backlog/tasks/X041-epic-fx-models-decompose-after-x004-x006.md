---
id: X041
title: FX milestone: all 61 FX types (umbrella)
stage: S4
status: done
owner: -
depends: [X041a, X041b, X041c, X041d, X041e, X041f, X041g, X041h, X041i, X041j, X041k, X041l]
branch: -
---

## Goal
Decompose into family tasks (reverbs, delays, modulation, GEQ/TEQ, vintage EQ/dyn, enhancers/exciters, amp/tube, pitch, combinations, de-esser/limiter/wave designer).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Family tasks created with acceptance tests

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): use wing-reuse.md section 5 (61 types -> Wing models, ~18.5 agent-days) together with X004 models.md to decompose.
- 2026-11-01 coordinator: decomposed into X041a-X041l (X004 models.md §9). This task now = all families merged + FX fidelity summary. Priority order: a, h, j, b, d, e, c, f, i, k, l, g.
- 2026-11-01 coordinator: all 12 families merged; 61/61 FX types registered. FX fidelity summary lives in X062.
