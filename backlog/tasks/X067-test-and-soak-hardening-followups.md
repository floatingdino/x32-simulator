---
id: X067
title: Follow-ups: flaky recorder test, soak warm-up/RSS trend, host bridge in soak
stage: S6
status: done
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
- [x] recorder test passes 20x under load; 20-min soak with bridge passes; `make check` passes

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
- 2026-11-02 agent-X067: done, status review (not merged). Validation: recorder test
  `usb_recorder_follows_the_panel` 20/20 while `cargo build --release --workspace` looped in a scratch
  target dir (4-13 rustc running; deleted afterwards). 20-min soak `SOAK_LABEL=2026-11-02-20min-bridge
  tools/soak/soak.sh 20` (real multitrack) PASS: 0 driver underruns / overruns from the first sample and
  across 5 IO restarts (512 <-> 64); both bridges Running in all 116 settled samples, 0 bridge underruns /
  skews / resyncs, drift estimate -40.1 ppm (device +40), latency 16.9-17.1 ms; cycle p99 98 us; RSS -3.9 %;
  fds 6 -> 6, threads 23 -> 23; OSC p99 0.33 ms. `make check` and `make doc` pass; clippy on
  x86_64-unknown-linux-gnu passes for the touched crates.
  Files: apps/x32-sim/src/record/tests.rs; crates/x32-shm/src/{daemon,lib}.rs (attach_quiet,
  in_current_epoch + test); apps/x32-sim/src/audio.rs (quiet attach, epoch-gated heartbeat);
  apps/x32-sim/src/hostio.rs (SimDevice + test), main.rs (hidden --hostio-sim, not in USAGE);
  apps/x32-render/src/soak.rs (tail-trend memory check, bridge columns + check, tests),
  src/bin/x32-soak.rs (bridge on simulated devices, IO restarts, warm-up default, lead beyond one buffer);
  tools/soak/soak.sh (comment); docs/soak.md; docs/soak/2026-11-02-20min-bridge{.csv,-summary.md}.
  Test: `cargo test -p x32-sim --lib record`, `cargo test -p x32-shm --lib`, `cargo test -p x32-sim --bin
  x32-sim hostio`, `cargo test -p x32-render --lib soak`, `make soak`.
  Notes: the CSV column lead_frames now excludes the IO buffer (128, was 640 at 512). A fast device
  (+P ppm) gives a drift estimate / correction of about -P (the bridge stats docs say positive =
  consuming faster / ratio < 1 = device fast; the sign there looks inverted, docs only).
  Proposed follow-ups: (a) fix the sign wording of BridgeStats correction/ratio docs in x32-hostio;
  (b) on adopting an epoch mid-run the daemon starts at w - 512, so the driver's next read (about one
  buffer + input delay earlier) gets zeros / stale ring content, not counted as underruns: consider starting
  the cursor at input_time - input_delay; (c) an 8 h soak with the bridge and IO restarts.
- 2026-11-02 coordinator: merged (make check passes).
