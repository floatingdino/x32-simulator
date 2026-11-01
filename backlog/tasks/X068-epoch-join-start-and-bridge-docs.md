---
id: X068
title: Daemon joins a running driver epoch at the read position; bridge drift-sign docs
stage: S6
status: in_progress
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
- [ ] Regression test; `make check` + `make doc` pass; soak 20 min with bridge passes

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
