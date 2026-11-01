---
id: X040
title: FX rack framework (8 slots, send/insert, stereo/dual)
stage: S4
status: todo
owner: -
depends: [X036, X03A]
branch: -
---

## Goal
/fx/N/type, source, par/01..64; slots 1-4 send/return to FX returns, 5-8 insert; insert assignment on ch/bus/main; dual-mono FX; type switching without RT alloc; latency reporting.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Slot routing tests
- [ ] Type switch is glitch-free and alloc-free

## Log
- 2026-11-01 coordinator: created.
