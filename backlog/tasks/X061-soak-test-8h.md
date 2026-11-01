---
id: X061
title: Soak test 8h
stage: S6
status: done
owner: agent-X061
depends: [X03C]
branch: task/X061
---

## Goal
Long run without xruns/leaks/drift.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/soak.md (harness, 20-min run and 8 h run: both PASS)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 agent-X061: started in worktree .claude/worktrees/x061. Harness committed (0bfb936):
  `x32-soak` (apps/x32-render/src/bin/x32-soak.rs; logic + verdict in apps/x32-render/src/soak.rs),
  `tools/soak/soak.sh [MINUTES]` / `make soak MINUTES=N`; the engine keeps a cumulative cycle-time
  histogram (x32-engine stats.rs) served by the new daemon control command `cycles`. Smoke runs (2 min,
  multitrack and synthetic) PASS. Next: 20-min validation run, then 8 h in the background.
- 2026-11-01 agent-X061: 20-min validation run PASS (docs/soak/2026-11-01-20min.csv / -summary.md): 0 xruns,
  cycle p99 98 us (7.4 %), max 213 us, RSS 67.0 -> 64.4 MB, fds 6 -> 6, threads 21 -> 21, OSC p99 0.23 ms,
  meter gap max 214 ms, margin 640 frames constant; 60 k OSC sets, 4 scene loads, 27 A/B, 121 FX switches.
  `make check` passes (one run hit a flaky existing test, record::tests::usb_recorder_follows_the_panel,
  tests.rs:326 `tetime` still 1 right after STOP; passes 3/3 alone and on the rerun; untouched by X061).
  8 h run started 23:07 in the background:
  `SOAK_LABEL=2026-11-01-8h tools/soak/soak.sh 480 --quiet` (in the worktree; writes
  docs/soak/2026-11-01-8h.csv + -summary.md, live log target/soak/2026-11-01-8h/soak.log). If no result is
  recorded below, rerun that command (`make soak MINUTES=480`) and commit the two docs/soak files.
  Files changed: crates/x32-engine/src/{stats,lib}.rs (cycle histogram), apps/x32-sim/src/{control,main,audio}.rs
  (`cycles` command), apps/x32-render/{Cargo.toml,src/lib.rs,src/soak.rs,src/bin/x32-soak.rs}, tools/soak/soak.sh,
  Makefile (`soak`), docs/soak.md, docs/soak/. Test: `cargo test -p x32-render --lib soak`,
  `cargo test -p x32-engine --lib stats`, `make soak`.
  Proposed follow-ups: fix the flaky usb_recorder_follows_the_panel race; optionally alternate HAL buffer
  sizes (64/512 IO restarts) and add the host bridge (simulated device) to the soak once X066 lands.
- 2026-11-02 agent-X061: 8 h run interim at 3.3 h (t = 11,740 s, 1,169 samples): 0 xruns after the warm-up
  (the 2 in the counters came during the warm-up's attach), RSS 59.0 MB at the first sample -> 61.7 MB (max 61.7),
  fds max 11 (floor 6), threads max 22 (floor 21), worst 10 s cycle max 229 us, OSC round trip max 6.3 ms,
  meter gap max 346 ms; scenes alternating (21 loads by 1.8 h), A/B, FX switches and recordings running.
- 2026-11-02 agent-X061: 8 h run finished 07:08: **PASS** (docs/soak/2026-11-01-8h.csv, -summary.md; docs/soak.md).
  21.6 M cycles, 0 xruns / overruns / loopback, cycle p99 98 us (7.4 %), max 229 us; RSS 59.0 -> 61.7 MB
  (+4.45 %, limit 5 %; flat at 61.1-61.7 MB from 1.5 h to 8 h, i.e. warm-up, not a leak); fds 6 -> 6,
  threads 21 -> 21; margin 640 frames throughout (no drift / latency growth); OSC p99 0.23 ms, 0 lost;
  meter gap max 346 ms; 1.44 M OSC sets, 96 scene loads, 640 A/B toggles, 2,880 FX switches, 48 recordings,
  0 control errors, clean quit. Status review; not merged.
  Proposed follow-up (added): the 60 s warm-up leaves the memory baseline in the daemon's settling phase;
  consider a longer default warm-up (e.g. 15 min) or a tail-slope criterion for runs >= 2 h.
- 2026-11-02 coordinator: merged. 8 h PASS: 0 engine xruns after warm-up (2 start-up underruns inside warm-up), p99 7.4%, RSS +4.45% (settled by 1.5 h).
