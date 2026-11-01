---
id: X034
title: Dynamics block (COMP/EXP, RMS/PEAK, LIN/LOG, key)
stage: S3
status: todo
owner: -
depends: [X030, X004, X007]
branch: -
---

## Goal
Compressor/expander with ratio list, knee 0–5, attack/hold/release, auto time, mix, makeup, key filter, key source, pre/post EQ position.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] GR curves + time constants tests
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing dynamics.rs COMP/EXP is xseries: adapt.
