---
id: X013
title: Meter transport (synthetic)
stage: S1
status: todo
owner: -
depends: [X012]
branch: -
---

## Goal
/meters/0..16 blobs at the right rates/layouts with synthetic values, wired so the engine can later publish real values lock-free.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] X32-Edit meters move with synthetic data
- [ ] Blob layout unit tests per meter bank

## Log
- 2026-11-01 coordinator: created.
