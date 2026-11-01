# X32 Simulator: agent/developer guide

See docs/ARCHITECTURE.md for the design and backlog/README.md for the task protocol. The sibling project
`/Users/sam/code/wing-simulator` is the reference for architecture, conventions and reusable code (read-only from
here: never edit or commit in that repo).

## Commands (once X001 lands)
- `make check`: `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, `cargo test` (fast set; keep < 5 min)
- `make check-full`: plus `cargo test --workspace --release -- --include-ignored`; run before finishing a DSP task.
  Any test slower than ~10 s in dev must be `#[ignore = "slow: run with make check-full"]` with a sampled fast variant.
- `make perf`: strict timing suite (`X32_PERF=1`, `perf_*` tests, exact FX CPU budgets); idle machine only.
- `make fidelity-report`: regenerate docs/fidelity-report.md (every block + FX type vs its oracle; sampled variant
  `fidelity_all` is in `make check`). Hardware kit (`x32-verify`): tools/verify-hardware/README.md, docs/VERIFY-ON-HARDWARE.md.
- `make bench`, `make fmt`, `make build`
- `make doc`: rustdoc with `-D warnings` (CI). Write evidence markers in doc comments as `\[I]`, `\[H]`, ... (an
  unescaped `[I]` is a broken intra-doc link).
- `make dist`: release bundle `dist/X32Simulator-<version>/` (tools/dist/; never sudo). Releases: bump
  `[workspace.package] version`, push tag `vX.Y.Z` (.github/workflows/release.yml). User docs: docs/user/index.md.
- Toolchain: stable (rust-toolchain.toml); `target-cpu=apple-m1` on aarch64-apple-darwin.
- Platforms: audio path (driver, x32-hostio CoreAudio, menu app) is macOS-only; everything else must build on Linux
  and Windows. Gate OS APIs with `cfg(target_os = "macos")`.

## Crates
- `crates/x32-proto`: OSC codec + UDP 10023 server; `crates/x32-model`: node tree, values, .scn load/save
- `crates/x32-dsp`, `crates/x32-blocks`, `crates/x32-engine`, `crates/x32-shm`, `crates/x32-hostio`
- `apps/x32-sim` daemon, `apps/x32-render`, `apps/x32-diff`, `apps/X32SimMenu`, `driver/` (C++ HAL plugin)

## Conventions
- Keep dependencies minimal; shared deps in `[workspace.dependencies]`. Each crate has a module doc and tests.
- Code forked from wing-simulator: note `Forked from wing-simulator <crate> @ <commit>` in the crate/module doc.
- Work on branch `task/<ID>` in a worktree under `.claude/worktrees/`; follow backlog/README.md.
- Never commit X32-Edit.app, firmware, fixture zips or large audio. Never run sudo (write the command into
  docs/HUMAN-ACTIONS.md via your task Log and set `status: blocked`).

## Real-time rules (audio threads)
- No allocation, locks, syscalls or logging on audio threads.
- Control-to-RT via lock-free queues; smooth parameters on the RT side.
- Every DSP block has a unit test and a bench.
