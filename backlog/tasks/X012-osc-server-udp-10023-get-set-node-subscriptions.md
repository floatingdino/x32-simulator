---
id: X012
title: OSC server UDP 10023 (get/set/node/subscriptions)
stage: S1
status: in_progress
owner: agent-X012
depends: [X010, X002]
branch: task/X012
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
- 2026-11-01 agent-X012: started in .claude/worktrees/x012 (branch task/X012). Done: crates/x32-proto `osc`
  (codec forked from wing-proto osc/codec.rs @ 957b406; addresses without `/` allowed), `meters` (word table,
  MeterSource + ZeroMeters for X013), `service` (socket-free protocol: discovery, get/set, /node, /, /showdump,
  /xremote with per-client store origins, subscribe/formatsubscribe/batchsubscribe/meters/renew/unsubscribe,
  Library trait for X015), `server` (UDP socket, rx + tick threads; lock-free coalescing ChangeFeed on the store
  hook). Next: loopback tests, x32-sim wiring (--osc-port/--scene), x32edit_client.py test.
