---
id: X060
title: Perf suite: full scene 32ch + 8 FX
stage: S6
status: done
owner: agent-X060
depends: [X03C, X041]
branch: task/X060
---

## Goal
Bench full scene incl. all FX worst case; document headroom on M4 Max.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/perf.md; < 25% of cycle at 48k/64 (worst case paced p99 5.9 %)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): choose worker count from measured load: 7 workers have worse paced p99 than 3-5 on light graphs.
- 2026-11-01 coordinator (from X023, docs/research/routing.md): re-run console bench: graph now 6 levels after X023.
- 2026-11-01 coordinator (from X03A, engine.md contract): tests/deadline.rs is load-sensitive (failed once with many agents building); make it robust or #[ignore] in make check with a sampled variant.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): full-scene (all channel/bus blocks on, FX bypassed) measured: serial 99 µs (7.4%), 5 workers paced p99 47 µs (3.6%); 7 workers worse than 5.
- 2026-11-01 coordinator (from milestones): make check failed once right after the milestones merge while 3 agents were building and passed twice on rerun: harden load-sensitive timing tests (deadline.rs etc.).
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 coordinator: (X041j) add [profile.dev.package.x32-dsp] opt-level=2 so oversampled FX don't run ~30x slower in debug tests; move delay.rs buffers onto ArenaStorage; user's live daemon showed 16 xruns at 8.6% load under machine load ~19 (X03C) — investigate RT thread priority/workgroup under contention.
- 2026-11-01 coordinator (X064): run make perf on an idle machine and record numbers; consider running daemon integration tests against the release daemon.
- 2026-11-01 agent-X060: started in worktree .claude/worktrees/x060 (branch task/X060). Plan: full-scene bench with 8 heavy FX + inserts, RT contention investigation, docs/perf.md.
- 2026-11-01 agent-X060: (1) delay.rs lines moved into ArenaStorage (DLY/3TAP/4TAP share the FX slot arena; unit
  test `lines_live_in_the_slot_arena`). (2) `x32-perf` bin + `x32_render::perf` (worst-case scene, FX survey,
  per-node profile + level bound, hot / paced / burst regimes; `x32_sim::workgroup` now in the lib). First numbers
  (load 4-6): worst scene serial 209 us (15.7 %), paced p99 5.8 % at 5 workers; worst-linked serial 225 us; 7+ workers
  worse paced p99 than 3-5 again. (3) FOUND an xrun cause: the daemon's work-interval deadline = full driver buffer;
  at 512+ frames (>= ~8 ms) the OS performance controller runs the RT thread + workers ~7x slower (Rivers cycle
  33 us -> 230 us, burst 512 = 18-21 % of the buffer, worst scene 35 % p99 per cycle). Fixed: deadline capped at
  2.5 ms (`workgroup::interval_deadline_ns`). Next: adaptive worker count in the scheduler, contention runs, docs.
- 2026-11-01 agent-X060: (4) adaptive worker count: `Engine::set_adaptive_workers(Some(AdaptiveWorkers::default()))`
  (x32-engine sched.rs: every 64 cycles the level-schedule bound from the LPT node costs; only as many workers as keep
  it within 1.25x of all-workers or under 5 % of the period take part, the rest park on their own futex; up at once,
  down after 8 estimates). On in the daemon (`AudioOptions::build_console`; `--workers` = pool size; status line
  "workers N"). Picks: worst 4/7, Rivers 1, power-on 0. Under 12 RT competitors + 16 spinners, burst 512: Rivers
  cycle p99 16.8 % -> 6.4 %, worst burst p99 12.2 % -> 7.7 %. Normal-priority load alone does not hurt RT threads.
- 2026-11-01 agent-X060: REVIEW. Final numbers on an idle machine (load 1.5-2.7): worst-case scene (all 32 ch + aux +
  FX returns every block on, all sends, 16 bus/6 mtx/main/M-C comp + 6-band EQ, FX ENH2/ENH/EXC/EXC2 sends +
  ULC2/AMP2/AMP/DRV inserts incl. main LR) 48k/64: serial p99 16.7 %, adaptive (4 workers) paced p99 5.9 % / max
  6.1 %, burst 512 6.4 %; worst-linked 6.3 %; 48k/32: 7.1 % (linked 7.6 %); 7 fixed workers 8.9 % (64) / 13.3 % (32).
  Real multitrack (GRACE:ELLY, rivers-reaper + worst): no material change (worst serial 244 us, paced p99 6.3 %).
  Release daemon dummy clock on worst.scn: avg 5.5 %, max 10.4 %, 0 over (real driver held by the user's daemon +
  REAPER: only read its status, 20 xruns / 1.5 h on the old build with the slow-regime cycle time 126 us).
  `make perf`: PASS (954 tests, 1 min 46 s, load 3.8 -> 2.1). `make check`: PASS after merging main (X051, X062,
  X063). Cross clippy linux/windows clean for changed crates.
  Files: crates/x32-engine/src/{sched.rs,graph.rs,stats.rs,lib.rs} (adaptive workers + tests);
  crates/x32-blocks/src/models/delay.rs (arena); apps/x32-sim/src/{workgroup.rs (deadline cap, now in lib), lib.rs,
  main.rs, audio.rs}; apps/x32-render/{src/perf.rs, src/bin/x32-perf.rs, tests/perf.rs, Cargo.toml, src/lib.rs};
  docs/perf.md (new), docs/research/{engine.md, fx-framework.md}. x32-dsp opt-level 2 was already on main (X064).
  How to test: `cargo test -p x32-engine --lib adaptive`, `cargo test -p x32-render --test perf`,
  `make perf`, `target/release/x32-perf --help`-style usage in docs/perf.md.
  No remaining load-sensitive test seen in make check (2 runs pass, one at load ~10).
  Proposed follow-ups: (1) real-driver soak with the fixed daemon (user stops their daemon: `x32-sim --scene
  worst.scn`, REAPER 512, 10 min, `--ctl status` xruns; expect 0); (2) run the daemon integration tests against the
  release daemon in make check-full (X064 proposal); (3) ENH/EXC fast-math (15-21 us, heaviest FX) with a fidelity
  re-check; (4) `workers active` in the `--ctl status` JSON for the menu app.
- 2026-11-01 coordinator: merged (make check passes). Worst case paced p99 5.9% @48k/64.
