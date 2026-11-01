---
id: X021
title: Engine RT host + parallel scheduler (X32 graph skeleton)
stage: S2
status: todo
owner: -
depends: [X001]
branch: -
---

## Goal
x32-engine: RT host driven by the driver clock via x32-shm, worker pool joined to os_workgroup, DAG for X32 topology (48 input strips, 16 bus, LR, M/C, 6 mtx, 8 FX), dummy blocks.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Scheduler test with synthetic load meets deadlines
- [ ] Zero-alloc test on RT path

## Log
- 2026-11-01 coordinator: created.
