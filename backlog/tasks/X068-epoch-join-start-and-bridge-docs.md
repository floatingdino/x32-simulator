---
id: X068
title: Daemon joins a running driver epoch at the read position; bridge drift-sign docs
stage: S6
status: done
owner: agent-X068
depends: [X067]
branch: task/X068
---

## Goal
1. When the daemon joins a running driver epoch it starts writing 512 frames ahead of the driver's latest write, so
   the driver's next read (one buffer earlier) gets zeros/stale ring data (not counted as an underrun; can be a
   click at daemon start/restart). Start writing at the driver's read position + engine latency instead; regression
   test on the simulated driver ring (first read after attach is fresh audio, bit-exact).
2. Fix the drift sign wording in x32-hostio bridge stats docs (a device N ppm fast -> estimate/correction ~ -N ppm).
3. Optional: 8 h soak with bridge + IO restarts (`tools/soak/soak.sh 480`) and record results in docs/soak.md.

## Acceptance criteria
- [x] Regression test; `make check` + `make doc` pass; soak 20 min with bridge passes

## Log
- 2026-11-02 coordinator: created from X067 follow-ups.
- 2026-11-02 agent-X068: started (worktree .claude/worktrees/x068). Items 1+2 committed (ef8b65c):
  `DaemonLink::next_block` adopts an epoch (non-record-only) at `join_cursor(w, it, delay)` = the driver's next
  read position `input_time - input_delay`, clamped to `[w - MAX_LAG_FRAMES, w]` and >= 0 (engine latency on the
  ring is 0: blocks run in place, X024). Regression test `x32-shm tests::mid_epoch_join_first_read_is_fresh_output`
  (quiet attach mid-epoch at 64/128/512/1024-frame buffers: every read from the first one the driver sees the
  daemon alive is the daemon's output, bit-exact, 0 underruns/overruns); it fails on the old `w - 512` start at
  512 (cycle 40 = first read not the daemon's output). Bridge stats docs: correction/drift ~ -N ppm for a device N
  ppm fast; ratio > 1 = device fast. Next: make check, make doc, soak 20.
- 2026-11-02 agent-X068: `make check` PASS (2:14), `make doc` PASS. 20-minute soak with bridge + IO restarts
  (`SOAK_LABEL=2026-11-02-20min-x068 tools/soak/soak.sh 20 --quiet`): **PASS** (0 driver underruns / daemon overruns /
  loopback cycles across 5 IO restarts, bridges 0 underruns, drift -39.9 ppm, margin 128 frames); recorded in
  docs/soak.md + docs/soak/2026-11-02-20min-x068{.csv,-summary.md} (9bc3c0f).
  Item 3 (optional 8 h soak): started 2026-11-02 08:31 AEST in the background (detached, nohup) from this worktree:
  `SOAK_LABEL=2026-11-02-8h-x068 nohup tools/soak/soak.sh 480 --quiet` (harness pid 65772, daemon pid 65791 with the
  dead-man `--seconds 30000`, private shm `/x32soak.65772`); 15 min warm-up + 8 h, expected end ~16:50 AEST. Interim:
  running, setup clean. Not waited for. When it ends: results are in
  docs/soak/2026-11-02-8h-x068{.csv,-summary.md} (uncommitted, in this worktree) and target/soak/2026-11-02-8h-x068/;
  add a Results entry to docs/soak.md and commit those paths. Rerun from scratch:
  `cd .claude/worktrees/x068 && SOAK_LABEL=2026-11-02-8h-x068 tools/soak/soak.sh 480 --quiet` (or `make soak MINUTES=480`).
  Files changed: crates/x32-shm/src/daemon.rs (`join_cursor`, next_block docs), crates/x32-shm/src/lib.rs (test
  `mid_epoch_join_first_read_is_fresh_output`), crates/x32-hostio/src/bridge.rs (BridgeStats sign docs),
  docs/soak.md, docs/soak/2026-11-02-20min-x068*. Driver unchanged (no protocol change needed).
  Test: `cargo test -p x32-shm --lib`, `make check`, `make doc`, `make soak`.
  Notes: the real driver (ShmLink.cpp) is already protected against stale data at a join (validFrom_ = the daemon's
  write_time at first observation, then kRecoverFrames healthy frames before crossfading from loopback), so the
  audible effect of the old start was confined to DriverSim, which does not model validFrom_/crossfade; the new start
  is never later than the driver's next read, so with the real driver the switch to daemon audio can only come
  sooner, never with stale data. The overrun resync (`target - RESYNC_BACKLOG_FRAMES`) is unchanged.
  Proposed follow-ups: (a) DriverSim: model the driver's validFrom_/kRecoverFrames/crossfade so Rust tests see the
  real driver's join behaviour; (b) to_daemon frames below an epoch's first WriteMix still hold the previous epoch's
  ring content (the daemon processes them at an IO restart; the driver output there is before the DAW's first output,
  usually never read as signal) - consider zeroing or treating them as silence.
- 2026-11-02 coordinator: merged items 1-2 (make check passes). 8 h soak running in worktree x068 until ~16:50 (pid 65772); coordinator will record results then. Follow-ups (a) DriverSim validFrom_/crossfade model, (b) stale ring data at IO restart -> X069 after the soak.
- 2026-11-02 coordinator: 8 h soak (bridge + 120 IO restarts) PASS; merged; done.
