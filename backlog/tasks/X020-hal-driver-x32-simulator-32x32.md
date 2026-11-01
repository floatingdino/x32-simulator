---
id: X020
title: HAL driver: X32 Simulator 32x32
stage: S2
status: todo
owner: -
depends: [X001]
branch: -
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
