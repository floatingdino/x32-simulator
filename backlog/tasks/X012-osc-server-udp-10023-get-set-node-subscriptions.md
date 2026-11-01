---
id: X012
title: OSC server UDP 10023 (get/set/node/subscriptions)
stage: S1
status: done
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
- [x] Loopback tests for each message family
- [x] Two clients see each other's changes
- [x] Server never blocks the engine (bounded queues)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X002): implement docs/research/protocol.md checklist: report fw 4.06 (X32-Edit rejects <4.05); answer EVERY /node (X32-Edit resends every 500 ms); /formatsubscribe hidden/states must be a 204-byte blob at least every 10 s or X32-Edit shows Lost connection; subscription reply addresses have no leading slash; /showdump; use tools/protocol-probe/x32edit_client.py as integration test.
- 2026-11-01 agent-X012: started in .claude/worktrees/x012 (branch task/X012). Done: crates/x32-proto `osc`
  (codec forked from wing-proto osc/codec.rs @ 957b406; addresses without `/` allowed), `meters` (word table,
  MeterSource + ZeroMeters for X013), `service` (socket-free protocol: discovery, get/set, /node, /, /showdump,
  /xremote with per-client store origins, subscribe/formatsubscribe/batchsubscribe/meters/renew/unsubscribe,
  Library trait for X015), `server` (UDP socket, rx + tick threads; lock-free coalescing ChangeFeed on the store
  hook). Next: loopback tests, x32-sim wiring (--osc-port/--scene), x32edit_client.py test.
- 2026-11-01 agent-X012: done, status review.
  Files: crates/x32-proto/{Cargo.toml, src/lib.rs, src/osc.rs, src/meters.rs, src/service.rs, src/server.rs,
  tests/loopback.rs}; apps/x32-sim/{Cargo.toml, src/main.rs, src/control.rs, tests/x32edit_client.rs}.
  What: discovery (/xinfo /info /status: fw 4.06, model X32, name = live /-prefs/name, IP configurable or
  detected); get/set of every parameter (,i ,f ,s; enums by index or name; node-level multi-arg set and
  composite get); /node text replies for nodes, single leaves and unknown paths (always answered); `/` text
  set + echo; /showdump (show line + existing cues/scenes/snippets); /xremote (10 s, max 8 clients, per-client
  store Origin so the sender gets no echo; simulator changes go to all); /subscribe, /formatsubscribe (`*`
  expansion, 32-byte strings, X32-Edit's string leaves forced to 32 bytes -> hidden/states is 204 bytes),
  /batchsubscribe, /meters, /renew [alias], /unsubscribe [alias] (bare = drop client); all 10 s, 50 ms x tf;
  /-action/setclock and all /-prefs /-stat /-show /-libs leaves via the store; /-stat/solosw -> /-stat/solo.
  Interfaces for later tasks: `MeterSource` (X013; `ZeroMeters` streams zero blobs of the right size now),
  `Library` (X015; without one /copy /add /save /load /rename /delete answer `,si <type> 0`).
  RT safety: store changes reach the network via `ChangeFeed` (lock-free coalescing BoundedQueue + per-param
  dirty/origin atomics; hook allocation-free, gated off without /xremote clients). Server threads: x32-osc
  (recv) and x32-osc-tick (5 ms: blobs, pushes, expiry). x32-sim: --osc-port (default 10023, 0 = ephemeral,
  printed as `osc listening on ...`), --osc-bind, --name, --ip, --no-osc, --scene FILE (apply_line per line
  until X011's loader; Rivers.scn: 2123 lines, 0 rejected).
  How to test: `cargo test -p x32-proto` (13 unit + 11 loopback tests, ephemeral 127.0.0.1 ports);
  `cargo test -p x32-sim --test x32edit_client` (runs tools/protocol-probe/x32edit_client.py against x32-sim;
  skipped without python3). Manual: `cargo run -p x32-sim -- --dummy-clock --no-rt --osc-port 0 --osc-bind
  127.0.0.1 --scene fixtures/Rivers.scn` then `python3 tools/protocol-probe/x32edit_client.py --port <port>`.
  Results: make check passes (~36 s); x32edit_client.py OK (hidden/states 204 B at 5/s, prefs 64, solo 324,
  meters 0/16/5/2/6 sizes); clippy clean for linux-gnu and windows-msvc targets (x32-proto, x32-sim).
  Human step (not done, GUI rule): `cargo run --release -p x32-sim -- --dummy-clock --scene fixtures/Rivers.scn`,
  open X32-Edit 4.4.1, Setup -> Connection, connect to X32-SIM, choose Mixer -> PC; confirm no "Lost connection"
  after 30 s and that fader moves appear in a second X32-Edit/client.
  Proposed follow-ups: (1) when X011 lands, switch --scene to its loader; (2) X013 implements MeterSource and
  passes it via ServiceConfig.meters; (3) X015 implements Library and /-action/goscene|gocue|gosnippet; real
  /-show/showfile cue "exists" rule; (4) usb/dirnamesK blobs are zero-filled 32-byte names (no USB model);
  (5) consider sending pushes only for values that X32-Edit displays when the meter task makes ticks busy.
- 2026-11-01 agent-X012: merged main (X022) into task/X012. X022's apps/x32-sim/src/control.rs stays the daemon
  control socket/status.json; the OSC-side module is now apps/x32-sim/src/osc.rs (`OscOptions`, `start`,
  `report`). main.rs = X022's loop + OSC flags (--osc-port --osc-bind --name --ip --no-osc --scene); the OSC
  ServerHandle lives in `Daemon` and is stopped on shutdown. status.json gains an optional `osc` block
  (`addr`, `name`, `ip`, `xremote_clients`, `subscriptions`, `requests`; `skip_serializing_if` None, so
  fixtures/control/status.json is unchanged and still matches). The x32edit_client integration test now uses
  a temp --state-dir and --no-hostio (never touches the user's control socket) and checks status.json `osc`.
  Cargo.lock taken from main (rebuilt). make check passes; clippy clean for linux-gnu/windows-msvc.
  Follow-up for X054: the menu app may show `osc.xremote_clients` / `osc.addr` (field optional).
- 2026-11-01 coordinator: merged after main re-merge (make check passes).
