---
id: X021
title: Engine RT host + parallel scheduler (X32 graph skeleton)
stage: S2
status: done
owner: agent-X021
depends: [X001]
branch: task/X021
---

## Goal
x32-engine: RT host driven by the driver clock via x32-shm, worker pool joined to os_workgroup, DAG for X32 topology (48 input strips, 16 bus, LR, M/C, 6 mtx, 8 FX), dummy blocks.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Scheduler test with synthetic load meets deadlines
- [x] Zero-alloc test on RT path

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X021: started on task/X021 (worktree .claude/worktrees/x021). Plan: `topology` (X32 DAG of
  strip/mix/FX/output-patch nodes), `strip` (StripBlock trait + chain, placeholder unity blocks), `param` (stub
  ParamId + SPSC queue for X03A), `console` (engine + cycle I/O), daemon driver/dummy-clock loops in apps/x32-sim.
- 2026-11-01 agent-X021: coordinator scope addition (X006 audit) done: restored `Processor::set_param(&ParamMsg)` and
  `Processor::telemetry(&mut TelemetryWriter)` default hooks (graph.rs, Wing signatures); forked Wing @ 957b406
  `params/mod.rs` ParamMsg/ProcessorAccess + `params/telemetry.rs` -> x32-engine `params/`, wing-model `queue.rs` ->
  x32-engine `queue.rs` (x32-model is still a stub; X010 may re-home it), `routing/swap.rs` -> x32-engine `swap.rs`
  (for X023). `probe.rs` NOT forked: it depends on Wing's `params::strip::ModelSlot`; fork it with X035 as the audit
  says. Stand-in pipeline `params::ParamQueue` (bounded drain, one Commit per touched node, telemetry poll) until X03A.
- 2026-11-01 agent-X021: topology.rs (X32 DAG, 81 nodes, 5 levels), strip.rs (StripBlock/StripChain/StripNode/FxNode/
  OutputPatch, block/param numbering), console.rs (Console::cycle, FX-return one-block feedback), dummy SpinLoad/
  BiquadLoad. Tests pass. Next: deadline + zero-alloc tests, bench, daemon, docs.
- 2026-11-01 agent-X021: merged main (X004 signal-flow.md, X003 schema) and aligned the DAG: strip taps IN/LC,
  <-EQ, EQ->, PRE, POST (+ post-pan L/R), captured around the EQ slot whatever the order; bus sends take any tap;
  matrices read bus/main/M-C taps IN..POST; FX 1-4 sources MIX1-16 + M/C (level 3), FX 5-8 insert-only (no
  inputs); default chain order Input, Gate, EQ, Dyn(POST), Insert(POST); output patch sources = every strip tap.
- 2026-11-01 agent-X021: DONE -> review.
  Files: crates/x32-engine/src/{topology.rs, strip.rs, console.rs, params/{mod.rs,telemetry.rs}, queue.rs, swap.rs}
  (new), graph.rs (Processor::set_param/telemetry hooks, port_ptr), sched.rs (Engine::copy_to_external), dummy.rs
  (SpinLoad, BiquadLoad), lib.rs (crate doc); tests/deadline.rs, tests/alloc_console.rs; benches/console.rs;
  apps/x32-sim/src/{main.rs, audio.rs, workgroup.rs (fork)}, Cargo.toml; docs/research/engine.md.
  How to test: `make check`; `cargo test -p x32-engine --test deadline -- --nocapture`;
  `cargo bench -p x32-engine --bench console`; `cargo run -p x32-sim -- --dummy-clock --seconds 2`;
  `cargo run -p x32-sim` (driver mode; retries until the X020 driver segment exists).
  Results: make check passes (fmt, clippy -D warnings, all tests); clippy clean for x86_64 Linux/Windows targets.
  Deadline: 48 strips x 40 us (1.92 ms serial, 144 % of period), 7 workers: hot p50 300 us p99 396 us, paced p50
  319 us max 350 us, 0/750 over 1.333 ms. Zero allocations over 3000 console cycles (driver + workers, params,
  telemetry, parking). Bench (release): placeholder skeleton 11-19 us/cycle (~1 %); synthetic loaded scene 188 us
  serial -> 37 us hot / 49 us paced p50 (3.7 %) at 7 workers, 62.5 us paced at 3 workers. Daemon passthrough test
  (DriverSim ring -> service -> console -> ring) bit-exact card in n == card out n.
  Proposed follow-ups: X035 fork wing-engine probe.rs (needs ModelSlot); X023 use swap.rs for routing tables, add
  +M tap variants, channel-source back edges via Engine::copy_to_external; X060 choose worker count from measured
  load (7 workers wakes cost more than they save on light graphs); X03A replace params::ParamQueue (keep ParamMsg /
  hooks); X010 may re-home queue.rs into x32-model; status.json/control socket for the daemon (X054).
- 2026-11-01 coordinator: merged; follow-ups distributed.
