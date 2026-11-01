---
id: X061
title: Soak test 8h
stage: S6
status: in_progress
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
- [ ] docs/soak.md

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 agent-X061: started in worktree .claude/worktrees/x061. Harness committed (0bfb936):
  `x32-soak` (apps/x32-render/src/bin/x32-soak.rs; logic + verdict in apps/x32-render/src/soak.rs),
  `tools/soak/soak.sh [MINUTES]` / `make soak MINUTES=N`; the engine keeps a cumulative cycle-time
  histogram (x32-engine stats.rs) served by the new daemon control command `cycles`. Smoke runs (2 min,
  multitrack and synthetic) PASS. Next: 20-min validation run, then 8 h in the background.
