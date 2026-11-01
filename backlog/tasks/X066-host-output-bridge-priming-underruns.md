---
id: X066
title: Host output bridge stuck in Priming / underruns on the live daemon
stage: S6
status: done
owner: agent-X066
depends: [X060]
branch: task/X066
---

## Goal
X060 read the user's live daemon status (driver mode, Rivers, REAPER playing, ~1.5 h): host-output bridge stuck in
"Priming" with 12 underruns (plus 20 engine xruns on the pre-X060 build). Reproduce (simulated device + driver ring;
real default device only read-only/silent), find why the bridge never leaves Priming (resampler drift estimator,
ring fill targets, device buffer size vs driver period mismatch, sample-rate mismatch e.g. 44.1k host device vs 48k
engine), fix, and keep unchanged device bridges running across `reload-hostio` (X022/X063 follow-up). Expose bridge
state/fill/drift/underruns clearly in status.json and the menu app.

## Acceptance criteria
- [x] Repro test of the stuck-Priming condition, fixed; bridge reaches Running within 1 s under the user's config shape
- [x] 1 h drift simulation at ±200 ppm with mismatched buffer sizes: 0 underruns after priming
- [x] Unchanged devices keep running across reload-hostio
- [x] `make check` passes

## Log
- 2026-11-01 coordinator: created from X060 observation of the user's live daemon.
- 2026-11-01 agent-X066: started in worktree .claude/worktrees/x066 (branch task/X066). Live snapshot (status.json,
  daemon pid 56600 no longer running, file stale): default = Scarlett 2i4 USB 48 kHz / 512 (read-only device query),
  bridge Priming, fill -16.2 ms vs target 26.3 ms (= 512 burst + 512 device + 5 ms), drift est -125 ppm, 13 underruns.
  A negative fill estimate while priming means the producer-position model put the producer *behind* the reader:
  the consumer's host time is far behind the producer's stamps. Suspect: `coreaudio/output.rs::timebase()` reduces
  ns/1e9 to a u32 fraction; for the Apple-silicon timebase 125/3 that is 20833333333/500000000 and the numerator
  overflows u32 (-> 3653464149), so IO-proc `now_ns` = mHostTime * 7.31 instead of * 41.67 (5.7x too small).
- 2026-11-01 agent-X066: **done, review.** Root cause confirmed: `x32-hostio/src/coreaudio/output.rs::timebase()`
  (forked from wing-hostio, same bug there) reduced ns-per-1e9-ticks to `(u32, u32)`; on Apple silicon (125/3) the
  numerator 20833333333 overflows u32, so every IO-proc `now_ns` was mHostTime x 7.31 instead of x 41.67 (0.175x the
  producers' `host_time_ns()`). Effects on the bridge: every burst stamp lay far in the consumer's future, so (a) the
  fill estimate was clamped to ring content minus two bursts (the live -16.2 ms while priming = 248 frames left in
  the ring after the producer stopped), (b) the controller's dt was 5.7x short, so the FLL drift measurement had 5.7x
  gain: +-800 ppm limit cycle, fill off by up to 1045 frames (drift est -125 ppm in the snapshot), (c) "producer
  alive / on time" was always true, so every DAW/driver stop counted an underrun and the bridge sat in Priming
  showing a negative fill until the DAW resumed ("stuck in Priming"; the status file X060 read was also stale: the
  daemon had exited). A second, clock-independent cause of false underruns: a dry ring was judged "on time" from the
  last stamp's age, which with device buffer = burst (512/512) is always < 2 bursts at the moment of a stop.
  Fixes:
  * coreaudio/output.rs: `io_now_ns()` uses `device::host_ticks_to_ns` (cached timebase, u128 maths); test
    `io_now_is_on_the_producer_clock`.
  * bridge.rs: clock-skew guard (stamp in the consumer's future > 50 ms + 2 callbacks, or a fresh stamp > 1 s old ->
    `clock_skews` counter, clock-free fallback: nominal dt, stamps timed by when first seen, alive by consumer time);
    a dry ring is judged when the next burst arrives (within 100 ms = underrun, later = stop); flushed stamps are not
    fresh; new stats `clock_skews`, `receiving`.
  * router.rs: `Feed` ids + `Feed::inherit[_for_taps]`: the RT side moves an unchanged device's producer into the new
    set at `poll()` (pointer move, no alloc; `router_alloc` test extended), `publish()` does the same from a
    superseded never-adopted set; a channel-count mismatch is never inherited.
  * apps/x32-sim/src/hostio.rs: `HostIo::set` keeps outputs whose `DevicePlan` + buffer request are unchanged and
    whose device started (no reopen, no re-prime); summary says `(kept running: "default")`. `BridgeReport` +
    status line: `ring_ms`, `receiving` ("(no input)"), `device_rate`, `device_buffer`, `burst_frames`, `callbacks`,
    `reconnects`, `clock_skews`. fixtures/control/status.json, Swift `BridgeReport` (new fields optional: older
    daemons decode), `BridgeReport.summary`/`deviceText` ("Waiting for audio", fill/target, drift, underruns,
    "clock mismatch"), menu row orange on trouble.
  Tests (crates/x32-hostio/tests/drift.rs, harness gained `host_clock_scale`, `first_running`, `Scenario::user`):
  `x066_user_shapes_reach_running_within_1s` (48k/44.1k x device 512/1024 x REAPER 512/1024/2048 x -22/+150 ppm,
  live jitter + late wake-ups: Running after 0.044-0.152 s, 0 underruns, fill within 42 frames),
  `x066_one_hour_pm200_mismatched_buffers` (4 x 1 h: 0 underruns/resyncs, mean correction within 0.1 ppm),
  `x066_skewed_host_clock_still_runs` (the bug's 0.175x clock: was +-800 ppm / 1045-frame swing, now detected and
  bounded, 0 underruns); bridge `producer_stop_with_skewed_clock`; router `inherited_feeds_keep_their_bridge`;
  hostio `reload_keeps_unchanged_devices_running`; Swift `bridge summaries` + fixture expectations.
  Results: `make check` pass (2 min); `make doc`-equivalent for x32-hostio/x32-sim clean; clippy linux target clean;
  `swift test` 36/36 pass. The user's daemon / REAPER were not touched (daemon pid 56600 had already exited).
  Human check (after rebuilding + restarting the daemon, REAPER playing into "X32 Simulator", default route
  `cr -> "default" 1/2`): `x32-sim --ctl status` shows the bridge `Running` within a second, `clock_skews` 0,
  `receiving` true, `callbacks` advancing, fill close to target, drift a few ppm; stop REAPER's audio device ->
  menu shows "Waiting for audio", underruns unchanged; restart -> Running again; `x32-sim --ctl reload-hostio` with
  the same routes -> reply ends `(kept running: "default")`, no audible gap.
  Proposed follow-ups: (1) wing-simulator wing-hostio has the identical `timebase()` overflow (read-only here: port
  the fix there); (2) drift estimate noise at 2048-frame bursts (1 h -200 ppm / dev 512 / REAPER 2048: correction
  172..238 ppm, settles > 20 ppm off at times; no underruns) - longer FLL windows when burst >= 1024.
- 2026-11-01 coordinator: merged (make check passes). Root cause: u32 timebase overflow on Apple silicon in output.rs timebase() (also present in wing-simulator wing-hostio).
