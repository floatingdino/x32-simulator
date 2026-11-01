---
id: X03A
title: Control->RT parameter pipeline
stage: S3
status: todo
owner: -
depends: [X010, X021]
branch: -
---

## Goal
Model changes -> param ids -> lock-free queue -> RT blocks with smoothing; scene recall bulk updates.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Scene recall of Rivers.scn applies within 2 blocks without glitches

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork wing-engine params/pipeline.rs and params/strip.rs (ModelSlot, FaderGain) rather than rewrite; set_param/telemetry restored in X021.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): replace stand-in params::ParamQueue; keep Processor::set_param/telemetry hooks (x32-engine params/).
- 2026-11-01 coordinator (from X010): port wing-engine param pipeline onto x32-model store RtConsumer / Change::def; /fx/N/type change reloads par/01..64 defaults (store notifies all 64).
