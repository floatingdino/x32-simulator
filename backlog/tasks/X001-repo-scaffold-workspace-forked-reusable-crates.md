---
id: X001
title: Repo scaffold: workspace + forked reusable crates
stage: S0
status: done
owner: agent-X001
depends: []
branch: task/X001
---

## Goal
Create the Cargo workspace (rust-toolchain, .cargo/config.toml, Makefile with check/check-full/bench/fmt/build, CI workflow for macOS/Linux/Windows) and fork the console-agnostic Wing crates: wing-dsp -> x32-dsp, wing-shm -> x32-shm (32x32, new shm name), wing-hostio -> x32-hostio, and the RT host/scheduler/clock/stats parts of wing-engine -> x32-engine (no Wing mix graph). Empty x32-proto, x32-model, x32-blocks crates with module docs, apps/x32-sim stub.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] `make check` passes on macOS; clippy clean for x86_64-unknown-linux-gnu
- [x] Each forked crate's doc names the wing-simulator source commit (957b406)
- [x] All Wing tests of forked code still pass under the new names
- [x] No `wing` identifiers left in public APIs of forked crates

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X001: started in worktree .claude/worktrees/x001 on task/X001.
- 2026-11-01 agent-X001: scaffold + forks committed (d570678). Workspace root mirrors wing-simulator (same
  workspace.dependencies, release/bench profiles, dev opt-level 2 for x32-hostio/x32-blocks), rust-toolchain.toml,
  .cargo/config.toml, Makefile (check/check-full/fmt/build/bench), .github/workflows/ci.yml (macOS make check;
  Linux/Windows clippy + tests). Cargo.lock copied from wing-simulator to pin the same dep versions.
- 2026-11-01 agent-X001: DONE, status review.
  Files: Cargo.toml, Cargo.lock, rust-toolchain.toml, .cargo/config.toml, Makefile, .github/workflows/ci.yml,
  crates/x32-{dsp,shm,hostio,engine} (forked @ 957b406), crates/x32-{proto,model,blocks} (stubs), apps/x32-sim (stub).
  Fork notes:
  * x32-dsp: verbatim fork, renamed.
  * x32-shm: CHANNELS 48 -> 32, SHM_NAME `/x32sim.audio.v1`, MAGIC 'X32S' (0x5332_3358), C names `x32_shm.h` /
    `X32_SHM_*` / `x32_shm_selftest.cpp`, env `X32_RT_TESTS`. tests/layout.rs (C header compare) and
    tests/cpp_selftest.rs skip with a message while `driver/` is absent; they run automatically once X020 adds
    driver/include/x32_shm.h and driver/tools/x32_shm_selftest.cpp. Ring test used hard-coded ch 46/47 -> CHANNELS-1/-2.
  * x32-hostio: renamed; simulator device name "X32 Simulator"; usb_out tap width 48 -> 32 (tests 45-46 -> 31-32).
    The rest of the Tap set is still Wing's (mon/main 1-4/bus/mtx 1-8/local_out) - X022 replaces it. Dropped the
    WingSimMenu TOML fixture test (needs fixtures/hostio/wingsimmenu.toml; menu app not forked).
  * x32-engine: kept graph, sched, rt, clock, stats, latency (TapLine/LatencyPad/StripAlign), dummy + lib tests and
    tests/alloc.rs + benches/scheduler.rs. Dropped channel, mix, fx, params, routing, meters, rta, probe and their
    tests/benches; removed `Processor::set_param`/`telemetry` (they took wing-model types; X32 param pipeline adds its
    own). Worker threads named `x32-worker-N`. No deps on model/blocks/dsp (libc only).
  How to test: `make check`; `make check-full`; `cargo clippy --workspace --all-targets --target
  x86_64-unknown-linux-gnu -- -D warnings` (and x86_64-pc-windows-msvc); `cargo run -p x32-sim` prints `x32-sim 0.1.0`.
  Results: make check passes (~6 s warm, ~1 min cold); make check-full passes (~25 s); clippy clean for
  aarch64-apple-darwin, x86_64-unknown-linux-gnu and x86_64-pc-windows-msvc. Tests: dsp 37+1, engine 15+1,
  hostio 24+11 drift, shm 11+layout+rt_alloc (+cpp_selftest skipped), stubs 1 each.
  Proposed follow-ups:
  * X020: add driver/include/x32_shm.h with CHANNELS 32 / MAGIC 'X32S' / name /x32sim.audio.v1 and
    driver/tools/x32_shm_selftest.cpp so the shm layout + C++ selftests run (they skip until then).
  * X022: replace the Wing hostio Tap set with X32 outputs (local 1-16, aux 1-6, card 1-32, AES50, P16, CR/phones).
  * `RUSTDOCFLAGS="-D warnings" cargo doc` fails on a private intra-doc link (`REBALANCE_CYCLES` in sched docs),
    inherited from wing-engine; not part of make check. Trivial fix if docs are ever linted.
- 2026-11-01 coordinator: merged to main (make check passes), done.
