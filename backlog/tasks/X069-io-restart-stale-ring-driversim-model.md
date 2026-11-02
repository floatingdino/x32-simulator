---
id: X069
title: Silence stale ring data at IO restart; DriverSim models the real driver's join/recover
stage: S6
status: in_progress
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
- [ ] Tests: no stale samples processed after an IO restart; DriverSim join matches ShmLink semantics
- [ ] `make check` + `make doc` pass; `tools/soak/soak.sh 20` passes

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
