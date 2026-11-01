---
id: X022
title: Host output bridge + routing config
stage: S2
status: todo
owner: -
depends: [X001, X021]
branch: -
---

## Goal
x32-hostio: map any X32 output (local out 1-16, aux out 1-6, card out 1-32, AES50 A/B 1-48, P16 1-16, CR/phones) to any channel of any host CoreAudio device with drift compensation; config file + control socket.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Drift simulation tests pass
- [ ] Live test: card out 31/32 audible on a host device

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: from X001 — x32-hostio tap set is still Wing's (mon, main 1-4, bus, mtx 1-8, local_out); replace with X32 outputs. Also fix rustdoc link to private REBALANCE_CYCLES in x32-engine sched docs.
