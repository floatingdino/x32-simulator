---
id: X041
title: EPIC: FX models (decompose after X004/X006)
stage: S4
status: todo
owner: -
depends: [X004, X006, X007, X040]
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
