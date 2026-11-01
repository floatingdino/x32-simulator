---
id: X064
title: Harden load-sensitive timing tests
stage: S3
status: in_progress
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
- [ ] 10 consecutive `make check` runs pass while a parallel `cargo build --release` loop runs
- [ ] Strict timing assertions preserved in the perf suite (X060)

## Log
- 2026-11-01 coordinator: created from repeated flakes reported by X03A, X033, X036, X039, X03B, X054, milestones.
- 2026-11-01 agent-X064: started in .claude/worktrees/x064 on task/X064.
