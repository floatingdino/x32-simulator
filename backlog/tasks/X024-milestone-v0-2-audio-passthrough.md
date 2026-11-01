---
id: X024
title: Milestone v0.2: audio passthrough
stage: S2
status: in_progress
owner: agent-milestones
depends: [X020, X022, X023, X025]
branch: task/X014-X024
---

## Goal
DAW plays 32 tracks into the X32 Simulator device, routed through the engine with unity strips, back out of card outs and to a host device.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Bit-exact unity loopback test
- [ ] Latency measured and documented

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X022): include live host-output check (card/31-32 -> default/Scarlett) and reload-hostio without restart; extend router.rs for AES50/P16 if X023 produces them.
- 2026-11-01 agent-milestones: started in worktree .claude/worktrees/x014-x024 (branch task/X014-X024, shared with X014/X024). Plan: e2e tests of the shipped x32-sim binary (connect + full node sync + two-client edits + scene save/recall + restart, Rivers.scn) and driver-ring/dummy-clock unity + latency tests; driver/verify.sh run; docs/milestones/v0.1.md + v0.2.md.
