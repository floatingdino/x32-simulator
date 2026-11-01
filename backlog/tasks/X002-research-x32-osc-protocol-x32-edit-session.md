---
id: X002
title: Research: X32 OSC protocol + X32-Edit session
stage: S0
status: in_progress
owner: agent-X002
depends: []
branch: task/X002
---

## Goal
Document the full X32 network protocol as used by X32-Edit 4.4.1: discovery (/xinfo, /status, /info broadcast on UDP 10023), get/set, /node and /-prefs,/-stat,/-show,/-libs, /xremote and /renew subscriptions, /batchsubscribe /formatsubscribe /subscribe, /meters/0..16 blob layouts and rates, /copy /load /save /add /delete, OSC type tags used. Capture a live X32-Edit session against a fake responder (python script in tools/protocol-probe/) to see the exact connect sequence and what X32-Edit needs before it shows 'connected'.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/research/protocol.md with message tables and the observed connect sequence
- [ ] tools/protocol-probe/fake_x32.py that makes X32-Edit connect (or a precise list of what is still missing)
- [ ] Meter blob layouts for every /meters/N used by X32-Edit

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X002: started in worktree .claude/worktrees/x002 (branch task/X002).
- 2026-11-01 agent-X002: read Maillot PDF (FW4.02 ed.) + X32.c emulator v0.88, strings of X32-Edit; wrote tools/protocol-probe/fake_x32.py (self-tested on 127.0.0.1:10033). Next: live capture.
- 2026-11-01 agent-X002: live: X32-Edit broadcasts '/xinfo ,' to 255.255.255.255:10023 every 2 s from one ephemeral UDP socket (captures/session2-discovery.log). GUI driving not possible (osascript lacks assistive access; user's desktop in use) so connect sequence reverse-engineered statically from the arm64 slice (otool -tV; symbols ConnectPage::checkAndConnectDevice, OscSub::run, OscSub::send_metersrequest/send_formatsubscribe, OscCom::run/handleMessage/check_node_request). Added x32edit_client.py (replays that sequence; passes against fake_x32.py). Next: write protocol.md.
