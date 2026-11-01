---
id: X006
title: Research: Wing Simulator reuse audit + DSP licensing
stage: S0
status: todo
owner: -
depends: []
branch: -
---

## Goal
Audit /Users/sam/code/wing-simulator (read-only) for reuse in X32: per crate/module/model state whether it forks as-is, needs adaptation, or is Wing-specific. Map Wing FX/dynamics/EQ models to X32 equivalents (same reference hardware). Review wing docs/research/dsp-reuse.md and check licences of third-party X32 resources (e.g. pmaillot X32 tools/emulator, OSC docs).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/research/wing-reuse.md with a table per crate/model and effort estimates
- [ ] docs/research/dsp-reuse.md (licensing verdicts)

## Log
- 2026-11-01 coordinator: created.
