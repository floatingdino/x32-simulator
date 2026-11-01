---
id: X064
title: Harden load-sensitive timing tests
stage: S3
status: done
owner: agent-X064
depends: [X038, X040]
branch: task/X064
---

## Goal
`make check` must be deterministic even with several agents building (load ~20). Known flaky under load:
crates/x32-engine/tests/deadline.rs (hot p99), apps/x32-sim/tests/milestone_v0_2.rs (RT driver passthrough: one
block of zeros), earlier audio::tests driver_rivers_soundcheck (fixed by waiting for bridges). Make each robust
(wait on conditions, not fixed sleeps; tolerate a bounded number of startup blocks) or move strict timing
assertions to `#[ignore = "slow: ..."]` / an env-gated perf suite with a fast functional variant in `make check`.

## Acceptance criteria
- [x] 10 consecutive `make check` runs pass while a parallel `cargo build --release` loop runs
- [x] Strict timing assertions preserved in the perf suite (X060): `make perf`

## Log
- 2026-11-01 coordinator: created from repeated flakes reported by X03A, X033, X036, X039, X03B, X054, milestones.
- 2026-11-01 agent-X064: started in .claude/worktrees/x064 on task/X064.
- 2026-11-01 agent-X064: DONE -> review (branch task/X064, main merged incl. X050/X052).
  Approach: functional tests wait on conditions / tolerate driver-reported underruns; strict timing lives in an opt-in
  perf suite: `#[ignore = "perf: ..."]` tests named `perf_*` plus `X32_PERF=1` gating (`make perf` =
  `X32_PERF=1 cargo test --workspace --release -- --include-ignored`; `make check-full` now adds `--skip perf_`).
  Files:
  - Cargo.toml: `[profile.dev.package.x32-dsp] opt-level = 2` (FX oversamplers no longer ~30x slower in debug).
  - Makefile: `perf` target; check-full skips `perf_*`. CLAUDE.md: one `make perf` line in Commands.
  - crates/x32-engine/tests/deadline.rs: strict p50/p99 test -> `perf_synthetic_48_strip_load_meets_48k_64_deadline`
    (ignored, perf); new functional `synthetic_48_strip_load_runs_in_parallel` (serial min >= busy time, best parallel
    cycle < 0.75 x serial work, 100 paced RT cycles complete).
  - crates/x32-blocks/src/fx/harness.rs: `cpu_us_per_block` = best of 5 batches; new `perf_mode()`, `check_cpu()`,
    `FUNCTIONAL_CPU_SLACK` (8x): exact budgets (debug 4x as before) only with X32_PERF=1. Fixes the coordinator's
    ULC `fx_vcomp ulc_generic` flake at load 48 (harness.rs:118). fx_vcomp.rs's own debug ULC budget left untouched.
  - crates/x32-blocks/tests/fx_delay.rs: reset timing = best of 5 x 200 resets < 10 ms (same per-reset bound).
  - apps/x32-sim/tests/milestone_v0_2.rs: records per-block driver underrun / loopback / daemon overrun counters;
    tolerates only silent frames of blocks the driver counted as underruns; runs until the daemon served 160 blocks;
    restarts the window if the daemon resynced (to_daemon.overruns, only on a starved machine); OSC edit waited on as a
    condition; any other mismatch fails. Under X32_PERF=1: <= 8 underrun blocks and 0 resyncs.
  - apps/x32-sim/tests/meters_loopback.rs: `subscribe_until` re-subscribes until levels settle (<= 20 s), daemon
    `--seconds 60`; the same assertions follow.
  - apps/x32-sim/src/audio.rs tests: `poll_until` helper (30 s); driver_session_reconfigures_host_outputs_live and
    driver_rivers_soundcheck_mix_reaches_host_output wait for levels/bridge state instead of fixed 500 ms / 1.5-8 s;
    rivers card-out check ignores blocks the driver looped back itself (stalled daemon heartbeat);
    rt_loop_follows_driver_and_stops writes each block after the previous was consumed (a burst could exceed
    MAX_LAG_FRAMES and trigger a legitimate skip-ahead).
  - apps/x32-sim/src/ab.rs (X052 test): stable-signal wait 5 s -> 30 s.
  Zero-alloc tests unchanged (still strict).
  Results: series 1 (4 parallel release-build loops, load 17-46, before the second round of fixes): failures in
  milestone_v0_2 (underruns), rivers (driver loopback), then also meters_loopback (meter sag), rt_loop (skip-ahead) at
  load 48-82 -> fixed above. Final series (1 `cargo build --release` loop, clean rebuild each iteration, own
  CARGO_TARGET_DIR in scratchpad, plus other agents' builds): 10/10 `make check` PASS, 58-107 s each, load 1-min
  avg 8.8-25.7 (5-min 14.8-32.7). deadline perf test passes in release on a quieter machine (hot p99 380 us, paced
  0/750 over); full `make perf` not run (machine never idle).
  Proposed follow-ups: (1) run `make perf` on an idle machine and record numbers (X060); (2) at load >> core count
  (50-80) the debug `--no-rt` daemon cannot run in real time at all (rivers bridge stuck Priming, 98 % load): an
  option is to run those integration tests against the release daemon; (3) fx_reverb `decaying_tail_costs_no_more_cpu_than_audio`
  compares medians and held up here, but is relative timing: candidate for perf gating if it flakes.

- 2026-11-01 agent-X064: merged main again (X041c vintage reverbs); `make check` passes after the merge.
- 2026-11-01 coordinator: merged (make check passes at load ~10). make perf on idle machine -> X060.
