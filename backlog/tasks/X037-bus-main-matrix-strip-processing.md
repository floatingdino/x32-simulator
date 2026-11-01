---
id: X037
title: Bus/main/matrix strip processing
stage: S3
status: todo
owner: -
depends: [X036]
branch: -
---

## Goal
Dynamics, 6-band EQ, insert, fader/mute on busses/main/matrices.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Tests per strip type

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X033): use EqKind::Bus / EqKind::MainMatrix (xover types on bands 1/6 silence 2/5) via the X035 adapter.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): bus/main/M-C/mtx strips already have Dyn + 6-band EQ via assembly adapters; add linked detection for bus/mtx pairs, insert, full behaviour.
- 2026-11-01 coordinator: (from X036) outputs copied from local outs via routing blocks (AES50/card) not delayed; remove or keep unused ParamMapBuilder::send_group; ParamStore::new() starts all strips off -> use power_on() in tests.
