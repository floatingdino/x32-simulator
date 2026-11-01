---
id: X034
title: Dynamics block (COMP/EXP, RMS/PEAK, LIN/LOG, key)
stage: S3
status: in_progress
owner: agent-X034
depends: [X030, X004, X007]
branch: task/X034
---

## Goal
Compressor/expander with ratio list, knee 0–5, attack/hold/release, auto time, mix, makeup, key filter, key source, pre/post EQ position.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] GR curves + time constants tests
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing dynamics.rs COMP/EXP is xseries: adapt.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): static law = Wing xseries COMP/EXP incl. thr/6 vs in/6.0206 constants and quadratic knee; env/det don't change static curve; oracle dyn-static.json.
- 2026-11-01 agent-X034: started in worktree .claude/worktrees/x034. Plan: `crates/x32-blocks/src/dynamics.rs`
  (fork of wing-blocks dynamics.rs @ 957b406, X32 12-value ratio list, X32-Edit static law exactly as
  `x32proto.dyn_out`), key filter local to the module (X031-X032 branch has no key filter yet: dedupe follow-up),
  oracle tests vs data/reference-curves/dyn-static.json + keyfilter.json, bench, counting-allocator test.
  x32-blocks must not depend on x32-engine (engine will depend on blocks, as in Wing): the block mirrors the
  `StripBlock` surface (set_param/commit/telemetry value/latency/reset) for X035's thin adapter.
