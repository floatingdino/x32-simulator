---
id: X067
title: Follow-ups: flaky recorder test, soak warm-up/RSS trend, host bridge in soak
stage: S6
status: in_progress
owner: agent-X067
depends: [X061, X066]
branch: task/X067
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
- 2026-11-02 agent-X067: started in worktree .claude/worktrees/x067. Committed so far:
  (1) record/tests.rs `usb_recorder_follows_the_panel` waits on conditions (tape path set after REC is
  reported, etime tape/urec written one after the other, etime reset after STOP, pause checked over counted
  audio cycles instead of a 200 ms sleep). (5) The 2 start-up underruns were the attach heartbeat:
  `DaemonLink::attach` published a heartbeat, the daemon then built its console (~21 ms = 2 HAL cycles)
  and the driver counted an underrun per cycle (daemon alive, epoch not adopted). Fix: daemon uses
  `DaemonLink::attach_quiet` and the RT loop heartbeats only `in_current_epoch()` (x32-shm test
  quiet_attach_mid_epoch_starts_without_underruns); short soak: 0 underruns from the first sample.
  (2) memory check: runs >= 1 h judged on the RSS trend of the second half (pro-rata limit); default
  warm-up minutes*6 s clamped 120..900 s. (3) hidden daemon `--hostio-sim ppm=,buffer=,rate=`
  (hostio::SimDevice, a thread rendering the bridge consumer on the host clock, never a device); the soak
  runs `cr` + card 31/32 on two simulated devices (+40 ppm, 256 frames) and checks the bridges.
  (4) soak IO restart every 4 min alternating 512/64 (StopIO, 400 ms, new epoch, StartIO); lead_frames is
  now the margin beyond one IO buffer (128 = the input delay). 3-min trial with restarts every minute PASS:
  0 xruns, 0 bridge underruns/skews/resyncs, drift estimate -40.6 ppm (device +40 => expected -40),
  bridge latency 16.9..17.1 ms. Next: recorder test 20x under build load, 20-min soak, docs/soak.md.
