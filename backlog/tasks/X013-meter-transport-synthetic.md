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
- 2026-11-01 coordinator (from X002): meter banks used by X32-Edit: 0-6, 9-12, 14-16 (layouts in protocol.md §meters; 15/16 are 16-bit packed; 9/10/14 depend on FX type).
- 2026-11-01 coordinator (from X012): implement x32-proto MeterSource and pass via ServiceConfig.meters (ZeroMeters is the stub).
