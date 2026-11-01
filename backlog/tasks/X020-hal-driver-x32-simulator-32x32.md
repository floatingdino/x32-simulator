---
id: X020
title: HAL driver: X32 Simulator 32x32
stage: S2
status: in_progress
owner: agent-X020
depends: [X001]
branch: task/X020
---

## Goal
Fork the Wing libASPL HAL plugin as 'X32 Simulator' (own bundle id, UID, shm name), 32 in/32 out at 44.1/48k, coexisting with the Wing Simulator driver. Build script, install/uninstall/verify scripts (install requires sudo: human action).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] driver builds; probe tool passes against the installed driver (after human install)
- [ ] Both Wing and X32 devices visible simultaneously

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: from X001 — add driver/include/x32_shm.h + driver/tools/x32_shm_selftest.cpp matching crates/x32-shm (name /x32sim.audio.v1, magic 'X32S' 0x5332_3358, 32x32); this enables the currently-skipped x32-shm tests layout.rs and cpp_selftest.rs.
- 2026-11-01 agent-X020: started in worktree .claude/worktrees/x020 (branch task/X020). Forked wing-simulator driver/ @ 957b406 (mechanical rename + 32 ch, magic 'X32S', Card In/Out names, new factory UUID 61BD454A-4E34-4C41-934D-02AA555E1BB5, bundle com.x32sim.driver). driver/build.sh --test: 3/3 ctest pass; cargo test -p x32-shm: layout + cpp_selftest now run and pass. Removed the X020 skip guards from x32-shm tests. Next: docs/research/driver.md, make check.
