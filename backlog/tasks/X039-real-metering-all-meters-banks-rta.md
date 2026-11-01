---
id: X039
title: Real metering (all /meters banks + RTA)
stage: S3
status: todo
owner: -
depends: [X013, X035]
branch: -
---

## Goal
Lock-free publication of pre/post meters, GR, gate state, bus/matrix/main meters, RTA (/meters/15), FX meters.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] X32-Edit meters reflect audio
- [ ] No RT allocation

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork wing-engine meters.rs (LevelBank) and the RTA ring.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): gate-state telemetry not pushed (would overwrite gate GR cell): give gate state its own meter cell if a bank needs it.
