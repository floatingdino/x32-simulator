---
id: X002
title: Research: X32 OSC protocol + X32-Edit session
stage: S0
status: done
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
- [x] docs/research/protocol.md with message tables and the observed connect sequence
- [x] tools/protocol-probe/fake_x32.py that makes X32-Edit connect (or a precise list of what is still missing)
- [x] Meter blob layouts for every /meters/N used by X32-Edit

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X002: started in worktree .claude/worktrees/x002 (branch task/X002).
- 2026-11-01 agent-X002: read Maillot PDF (FW4.02 ed.) + X32.c emulator v0.88, strings of X32-Edit; wrote tools/protocol-probe/fake_x32.py (self-tested on 127.0.0.1:10033). Next: live capture.
- 2026-11-01 agent-X002: live: X32-Edit broadcasts '/xinfo ,' to 255.255.255.255:10023 every 2 s from one ephemeral UDP socket (captures/session2-discovery.log). GUI driving not possible (osascript lacks assistive access; user's desktop in use) so connect sequence reverse-engineered statically from the arm64 slice (otool -tV; symbols ConnectPage::checkAndConnectDevice, OscSub::run, OscSub::send_metersrequest/send_formatsubscribe, OscCom::run/handleMessage/check_node_request). Added x32edit_client.py (replays that sequence; passes against fake_x32.py). Next: write protocol.md.
- 2026-11-01 agent-X002: DONE -> status: review (branch task/X002, worktree .claude/worktrees/x002).
  Files: docs/research/protocol.md (new, 13 sections), tools/protocol-probe/fake_x32.py (fake console),
  tools/protocol-probe/x32edit_client.py (replays X32-Edit's connect sequence and checks a server),
  tools/protocol-probe/captures/session{1,2-discovery,3}.log (live X32-Edit 4.4.1 captures).
  How to test: `python3 tools/protocol-probe/fake_x32.py --port 10033 --seconds 8 &` then
  `python3 tools/protocol-probe/x32edit_client.py --port 10033 --seconds 4` -> prints OK (verified). No Rust yet, so
  `make check` does not exist on main (X001); scripts compile with python3 -m py_compile.
  Findings: (1) discovery = '/xinfo ,' broadcast to 255.255.255.255:10023 every 2 s from one ephemeral socket [LIVE];
  reply /xinfo ,ssss ip name model fw; X32-Edit rejects fw < 4.05 [RE]. (2) Connect sequence reverse-engineered from
  the unstripped binary: formatsubscribe hidden/states (22 paths, tf4), hidden/solo (/-stat/solosw/** 1..80, tf20),
  hidden/prefs (15 paths, tf10), /-action/setclock, Synchronize dialog (Mixer->PC = /showdump + stop-and-wait /node
  with 500 ms retransmit; PC->Mixer = '/' node sets), batchsubscribe meters/0,16,5,2,6. (3) Keep-alive: /xremote and
  /renew every 2 s, meters fully re-requested every ~6 renews; X32-Edit's ONLY liveness signal is the hidden/states blob,
  which must be exactly 204 bytes (layout documented) - none for 10 s => "Lost connection!". (4) Alias table of 35
  subscription names (no leading slash; used as reply addresses). (5) Meter ids X32-Edit uses: 0-6, 9-12, 14-16;
  word counts and int16 packing for 15/16 documented. (6) On quit X32-Edit sends '/unsubscribe ,' [LIVE].
  Not done: live capture of a full connect, because GUI driving was impossible (osascript has no assistive access and
  the desktop was in use); exact human steps are in protocol.md §10.2. X32-Edit and the probe were stopped.
  Open questions: protocol.md §12 (exact Mixer->PC /node list, meter tf default, meters/5 args '3 0', formatsubscribe
  LE length word on real hardware, /meters/9,10,14 per-FX layouts).
  Proposed follow-ups: (a) a human runs protocol.md §10.2 and commits the log (15 min) - then update §3/§5.3;
  (b) x32-proto task should use x32edit_client.py as an integration test against x32-sim;
  (c) X003 should generate the /node reply formatting and the full node list (Maillot X32ds_node.h has 2281 paths)
  so x32-sim can answer every /node X32-Edit asks during sync.
- 2026-11-01 coordinator: merged. Live connect capture is HUMAN-ACTIONS #5.
