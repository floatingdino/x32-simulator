---
id: X068
title: Daemon joins a running driver epoch at the read position; bridge drift-sign docs
stage: S6
status: todo
owner: -
depends: [X067]
branch: -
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
