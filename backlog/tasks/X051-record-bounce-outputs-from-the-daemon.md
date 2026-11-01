---
id: X051
title: Record/bounce outputs from the daemon
stage: S5
status: todo
owner: -
depends: [X03C]
branch: -
---

## Goal
Record any outputs to WAV from the daemon (like X32 USB stick recorder) without RT impact.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Recording test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (X065): /config/tape autoplay is inert (no USB file player); X051 should apply OutputRouter::REC_GAIN on its rec tap (already in engine).
