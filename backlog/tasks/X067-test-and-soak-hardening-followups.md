---
id: X067
title: Follow-ups: flaky recorder test, soak warm-up/RSS trend, host bridge in soak
stage: S6
status: todo
owner: -
depends: [X061, X066]
branch: -
---

## Goal
1. Fix the intermittently failing `apps/x32-sim/src/record/tests.rs` `usb_recorder_follows_the_panel` (wait on
   conditions, not fixed sleeps). 2. Soak memory criterion: longer default warm-up and/or judge on the RSS trend over
   the last hours so start-up settling can't fail it. 3. Add the host-output bridge (X066) to the soak harness using a
   simulated device (never real speakers), checking bridge state Running, 0 underruns, drift bounded. 4. Optionally
   alternate the simulated driver buffer 64/512 to exercise IO restarts. 5. Fix the 2 start-up driver underruns on
   the first seconds of a session if they come from the daemon's ring priming (check daemon start-up fill).

## Acceptance criteria
- [ ] recorder test passes 20x under load; 20-min soak with bridge passes; `make check` passes

## Log
- 2026-11-02 coordinator: created from X061 follow-ups.
