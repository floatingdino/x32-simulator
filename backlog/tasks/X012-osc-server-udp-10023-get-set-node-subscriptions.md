---
id: X012
title: OSC server UDP 10023 (get/set/node/subscriptions)
stage: S1
status: todo
owner: -
depends: [X010, X002]
branch: -
---

## Goal
x32-proto server: /xinfo /status /info discovery replies, get/set any node, /node and node-style replies, /xremote client tracking with /renew expiry and broadcast of changes to other clients, /subscribe /batchsubscribe /formatsubscribe, /-prefs /-stat /-show stubs per X002.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Loopback tests for each message family
- [ ] Two clients see each other's changes
- [ ] Server never blocks the engine (bounded queues)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X002): implement docs/research/protocol.md checklist: report fw 4.06 (X32-Edit rejects <4.05); answer EVERY /node (X32-Edit resends every 500 ms); /formatsubscribe hidden/states must be a 204-byte blob at least every 10 s or X32-Edit shows Lost connection; subscription reply addresses have no leading slash; /showdump; use tools/protocol-probe/x32edit_client.py as integration test.
