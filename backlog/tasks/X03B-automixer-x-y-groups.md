---
id: X03B
title: Automixer (X/Y groups)
stage: S3
status: todo
owner: -
depends: [X036]
branch: -
---

## Goal
X32 gain-sharing automixer on channels 1-8 groups X/Y with weights (/config/amixenable, /ch/NN/automix).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Gain-sharing behaviour tests

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X03A, engine.md contract): automix params arrive but are unbound.
- 2026-11-01 coordinator: (from X039) automix meters: automix_cell(k) or AUTOMIX_GR_DB telemetry.
