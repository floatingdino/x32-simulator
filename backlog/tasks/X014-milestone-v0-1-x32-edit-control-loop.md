---
id: X014
title: Milestone v0.1: X32-Edit control loop
stage: S1
status: todo
owner: -
depends: [X011, X012, X013]
branch: -
---

## Goal
x32-sim daemon loads Rivers.scn; X32-Edit 4.4.1 connects, shows the scene, and edits round-trip (verified by an automated OSC client test plus a scripted manual check recorded in docs/milestones/v0.1.md).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Automated end-to-end test
- [ ] Manual X32-Edit checklist recorded (human action if GUI needed)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X011): x32-sim must start from x32-model power_on() and switch --scene to the X011 loader (files.rs/scene.rs) instead of raw apply_line.
