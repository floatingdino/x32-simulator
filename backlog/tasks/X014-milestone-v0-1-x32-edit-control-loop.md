---
id: X014
title: Milestone v0.1: X32-Edit control loop
stage: S1
status: in_progress
owner: agent-milestones
depends: [X011, X012, X013, X015, X025]
branch: task/X014-X024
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
- 2026-11-01 coordinator: now also depends on X015 (persistence/library) and X025 (single daemon console: power_on + scene loader + store attached); the milestone verifies the integrated daemon.
- 2026-11-01 agent-milestones: started in worktree .claude/worktrees/x014-x024 (branch task/X014-X024, shared with X014/X024). Plan: e2e tests of the shipped x32-sim binary (connect + full node sync + two-client edits + scene save/recall + restart, Rivers.scn) and driver-ring/dummy-clock unity + latency tests; driver/verify.sh run; docs/milestones/v0.1.md + v0.2.md.
