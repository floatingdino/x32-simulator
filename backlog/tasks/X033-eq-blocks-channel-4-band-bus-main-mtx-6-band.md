---
id: X033
title: EQ blocks: channel 4-band, bus/main/mtx 6-band
stage: S3
status: todo
owner: -
depends: [X030, X004, X007]
branch: -
---

## Goal
LCut/LShv/PEQ/VEQ/HShv/HCut band types with X32 curve shapes, Q/gain mapping; 4-band channel and 6-band bus versions.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Magnitude responses match reference curves within 0.2 dB
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing eq.rs STD is xseries: adapt; only the X32 VEQ band type is new.
