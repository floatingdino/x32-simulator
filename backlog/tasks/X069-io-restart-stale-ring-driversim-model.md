---
id: X069
title: Silence stale ring data at IO restart; DriverSim models the real driver's join/recover
stage: S6
status: done
owner: agent-X069
depends: [X068]
branch: task/X069
---

## Goal
(From X068.) 1. At a driver IO restart (e.g. REAPER buffer-size change) the driver->daemon ring still holds the
previous epoch's data below the DAW's first write of the new epoch; the daemon may process it as audio. Treat it as
silence (zero on epoch change or track the DAW's first-write position) — daemon side only unless a driver change is
unavoidable (if so, stop and report: driver changes need a sudo reinstall). 2. Make the Rust `DriverSim` model the
real driver's `ShmLink.cpp` behaviour at a daemon join (validFrom_, kRecoverFrames, crossfade from loopback), so Rust
tests see what the user hears. Regression tests for both; 20-min soak still passes.

## Acceptance criteria
- [x] Tests: no stale samples processed after an IO restart; DriverSim join matches ShmLink semantics
- [x] `make check` + `make doc` pass; `tools/soak/soak.sh 20` passes

## Log
- 2026-11-02 coordinator: created from X068 follow-ups.
- 2026-11-02 agent-X069: started (worktree .claude/worktrees/x069). Finding: the real driver already zero-fills
  to_daemon below the DAW's first write of an epoch (`ShmLink::WriteOutput` gap fill since X020: at an epoch start
  write_time is 0, so the first write zeroes [0, t)); the stale previous-epoch data X068 saw was DriverSim-only (it had
  no gap fill). No driver change needed. DriverSim now ports WriteOutput (gap fill, unsupplied channels zeroed) and
  ReadInput (validFrom_, kRecoverFrames hysteresis, kFadeFrames crossfade with held samples, underruns only while the
  daemon is relied on) plus `DriverSim::stats()` (= GetStats). New `tests/driversim_equiv.{rs,cpp}`: one
  deterministic script through the real ShmLink.cpp and DriverSim, every input sample + counters compared (passes;
  fails on RECOVER_FRAMES 512 or without the gap fill). Next: existing tests that assumed the old instant switch.
- 2026-11-02 agent-X069: done, status review (not merged; branch task/X069).
  Item 1 (stale ring data at an IO restart): no daemon or driver change needed for the data itself: the real driver
  zero-fills to_daemon below the DAW's first write of every epoch (WriteOutput gap fill); DriverSim lacked it. Ported;
  test `x32-shm tests::io_restart_never_processes_stale_ring_data` (ring filled with a marker in epoch 1, restart at
  64/128/512/1024, daemon adopting before or after the first write: 0 marker samples processed by the daemon or heard
  by the DAW; with `write_output_raw` (no gap fill) the daemon does read them) and the C++ equivalence test's last
  epoch (real ShmLink.cpp: loopback below the first write is exactly 0).
  Item 2 (DriverSim = ShmLink): `crates/x32-shm/src/sim.rs` ports WriteOutput + ReadInput (validFrom_, resync on pid
  change / write_time going back / jump > 2048 + buffer, RECOVER_FRAMES 1024 hysteresis, FADE_FRAMES 128 crossfade with
  held samples, underruns only while relied on, loopback_active = !target, read_time, record-only signal) and adds
  `stats()` (= GetStats), `daemon_is_source()`, `daemon_weight()`. Not modelled: the second-client read cache.
  `crates/x32-shm/tests/driversim_equiv.{rs,cpp}`: one deterministic script (mid-epoch join, stall, pid change, daemon
  death and return with stale from_daemon data, IO restarts at 512/64/256 with early/late/ahead adoption, record-only,
  32/34-channel IO) through the real ShmLink.cpp (compiled with c++, as cpp_selftest) and DriverSim: every input sample
  (<= 1e-6: FMA in the crossfade) and every counter after every read equal. Fails on RECOVER_FRAMES 512 or without
  the gap fill.
  Discovered with the faithful model (fixed, daemon side): the driver relies on a daemon only from the from_daemon
  write position it first observes in an epoch (validFrom_), and that first observation can never be a good block.
  A daemon that adopted a new epoch only after the DAW's first write (the soak's first IO cycle follows StartIO
  immediately) cost a fallback to loopback at every IO restart (the DAW recorded its own playback for ~1024 frames +
  crossfade) and, at buffers <= the input delay, an underrun: the first 20-min soak FAILED (3 underruns, 62
  loopback/crossfade cycles over 5 restarts). Fix in `DaemonLink::next_block`: when the driver's IO stops
  (io_running 1 -> 0 within the adopted epoch) the daemon publishes from_daemon epoch + 1 at write_time 0 and stops
  producing for the old epoch; BeginEpoch makes it current, the driver observes the daemon at 0 on its first
  (pre-zero) read, the daemon continues contiguously from 0 when it adopts. Taken back if IO resumes without a new
  epoch; a mismatching next epoch (two BeginEpochs) just adopts as before. Tests: `io_restart_late_daemon_wake_is_seamless`
  (64..1024, 3 restarts each, daemon waking after the first write: bit-exact daemon output from sample 0, 0
  fallbacks/underruns; fails without the change) and the equivalence script's "ahead" epochs (real C++ driver: no
  counter change across them).
  Existing tests that relied on the old instant switch now model the real order (daemon services at the epoch's
  wake): x32-shm `loopback_then_daemon_gain_roundtrip`; `mid_epoch_join_first_read_is_fresh_output` rewritten as
  `mid_epoch_join_crossfades_to_fresh_output` (loopback bit-exact, <= one crossfade, then fresh daemon output
  bit-exact; switch within RECOVER_FRAMES + fade + 3 cycles; 0 underruns); x32-sim audio tests
  `driver_ring_unity_passthrough`, `driver_ring_unity_strips_bit_exact`, `driver_rivers_soundcheck_mix_reaches_host_output`
  (card-out check only on blocks served by the daemon alone); x32-render `live_equivalence`.
  Soak: x32-soak counts as loopback every HAL cycle whose input was not the daemon's alone (driver weight < 1), so the
  verdict covers fallbacks/crossfades, not only heartbeat loss. 20-min soak (`SOAK_LABEL=2026-11-02-20min-x069
  tools/soak/soak.sh 20 --quiet`) **PASS**: 0 underruns/overruns, 0 loopback/crossfade cycles across 5 IO restarts,
  bridges 0 underruns/skews/resyncs, drift -39.9 ppm, cycles p99 98 us; docs/soak.md + docs/soak/2026-11-02-20min-x069*.
  `make check` PASS, `make doc` PASS, clippy x86_64-unknown-linux-gnu (x32-shm, x32-render) PASS. No background
  processes left; driver/ untouched.
  Files: crates/x32-shm/src/{sim,daemon,lib}.rs, crates/x32-shm/tests/driversim_equiv.{rs,cpp}, apps/x32-sim/src/audio.rs,
  apps/x32-render/{tests/live_equivalence.rs,src/soak.rs,src/bin/x32-soak.rs}, docs/soak.md, docs/soak/2026-11-02-20min-x069*.
  Test: `cargo test -p x32-shm`, `cargo test -p x32-sim --bin x32-sim audio`, `cargo test -p x32-render --test
  live_equivalence`, `make check`, `make soak`.
  Human check (hardware, optional): after REAPER buffer-size changes with x32-sim running, Console.app log of the
  driver ("X32 Simulator: StopIO; totals: to-fallback N ...") should show to-fallback not growing per restart.
  Proposed follow-ups: (a) the first StartIO after the daemon attaches (IO never seen running) still relies on the
  daemon winning the race against the first IO cycle; a driver-side fix (validFrom_ from a daemon-published join
  position) would cover it but needs a driver reinstall (sudo); (b) a mid-epoch join could start ~2 cycles sooner if
  the daemon held its output at the driver's next read until first observed (needs a valve for output-only IO);
  (c) 8 h soak with the faithful driver model.
- 2026-11-02 coordinator: merged (make check passes). Follow-up (a) needs a driver change + sudo reinstall -> HUMAN-ACTIONS #17 (user decision).
