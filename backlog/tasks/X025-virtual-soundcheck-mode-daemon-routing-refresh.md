---
id: X025
title: Virtual soundcheck mode + daemon routing refresh
stage: S2
status: in_progress
owner: agent-X025
depends: [X023, X03A]
branch: task/X025
---

## Goal
The core user story is "multitrack recording + the show's scene": scenes saved at the gig are usually in REC mode
(channels hear the stage box, e.g. Rivers.scn: AES50-B), so DAW tracks on card in 1-32 never reach the channels.
On the real console the engineer flips /config/routing to PLAY (virtual soundcheck). Provide that, plus the daemon
wiring that makes routing live:
1. Wire x32-engine `RoutingControl` into apps/x32-sim: refresh after scene loads and on routing-affecting changes
   (`affects(ParamId)`) from X32-Edit, off the RT thread.
2. Daemon option `--virtual-soundcheck` (and a control.sock command + status.json field for X054) that, without
   altering the scene's saved routing, makes the recorded sources play from card in: either by forcing PLAY mode in
   the engine or by mapping the scene's record sources (what card out 1-32 carried at the gig, per the /config/routing
   CARD/OUT blocks) back to card in 1-32 — so track N of a multitrack recorded from that console lands on the channel
   it came from even when the patch isn't 1:1. Document the rule; default ON for the simulator (configurable).
3. Saving the scene must keep its original REC/PLAY setting unless the user changed it in X32-Edit.

## Acceptance criteria
- [ ] Rivers.scn with virtual soundcheck: card in N reaches the channel whose source was recorded on card out N
- [ ] Toggling /config/routing from X32-Edit updates audio within a block, zero RT alloc
- [ ] Saved scene routing unchanged by the virtual soundcheck mode
- [ ] `make check` passes

## Log
- 2026-11-01 coordinator: created from X023 finding (Rivers is REC mode; DAW silent on channels as saved).
- 2026-11-01 coordinator (from X03A, engine.md contract): also attach the ParamStore + OSC server to the Console in apps/x32-sim (Console::attach_store); drive routing refresh from params::watch::ChangeWatch + RoutingControl::affects.
- 2026-11-01 agent-X025: started (worktree .claude/worktrees/x025). Engine side done: `routing/soundcheck.rs` (record map
  from /config/routing/CARD + user patch -> remap REC-mode input strips to card in N; PLAY untouched; outputs never
  remapped), `RoutingControl::{set_soundcheck, soundcheck_strips, affects_table, last_config}`,
  `ChangeWatch::hook_then` (wake after bump), `Console::{attach_store_consumer, detach_store}` (console rebuilds on a
  rate change keep the store's single RT consumer). Next: apps/x32-sim console_host.rs + wiring + e2e tests.
