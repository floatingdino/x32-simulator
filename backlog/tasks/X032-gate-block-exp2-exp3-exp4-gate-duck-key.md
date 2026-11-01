---
id: X032
title: Gate block (EXP2/EXP3/EXP4/GATE/DUCK + key)
stage: S3
status: todo
owner: -
depends: [X030, X004, X007]
branch: -
---

## Goal
X32 gate with all modes, range, attack/hold/release, key filter, key source (any channel/bus).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Static curves + time constants match spec
- [ ] Key source routing test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing gate.rs GATE/DUCK is the xseries algorithm (X32 lineage): adapt, don't rewrite.
