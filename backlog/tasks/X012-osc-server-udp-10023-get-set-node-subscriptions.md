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
