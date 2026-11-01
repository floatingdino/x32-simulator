---
id: X001
title: Repo scaffold: workspace + forked reusable crates
stage: S0
status: todo
owner: -
depends: []
branch: -
---

## Goal
Create the Cargo workspace (rust-toolchain, .cargo/config.toml, Makefile with check/check-full/bench/fmt/build, CI workflow for macOS/Linux/Windows) and fork the console-agnostic Wing crates: wing-dsp -> x32-dsp, wing-shm -> x32-shm (32x32, new shm name), wing-hostio -> x32-hostio, and the RT host/scheduler/clock/stats parts of wing-engine -> x32-engine (no Wing mix graph). Empty x32-proto, x32-model, x32-blocks crates with module docs, apps/x32-sim stub.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] `make check` passes on macOS; clippy clean for x86_64-unknown-linux-gnu
- [ ] Each forked crate's doc names the wing-simulator source commit (957b406)
- [ ] All Wing tests of forked code still pass under the new names
- [ ] No `wing` identifiers left in public APIs of forked crates

## Log
- 2026-11-01 coordinator: created.
