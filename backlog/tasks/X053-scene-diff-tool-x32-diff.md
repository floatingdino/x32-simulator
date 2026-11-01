---
id: X053
title: Scene diff tool (x32-diff)
stage: S5
status: in_progress
owner: agent-X053
depends: [X011]
branch: task/X053
---

## Goal
Human-readable diff of two scenes (per channel/bus, dB/Hz units).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Diff test on modified Rivers.scn

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X011): use x32-model files/scene loaders (X011).
- 2026-11-01 agent-X053: started in worktree .claude/worktrees/x053. Plan: apps/x32-diff forked from wing-simulator
  apps/wing-diff @ 957b406 (lib + bin), loading via x32-model scene/snippet/preset loaders onto power-on stores and
  comparing parsed values (so formatting-only differences vanish); docs/user/x32-diff.md.
