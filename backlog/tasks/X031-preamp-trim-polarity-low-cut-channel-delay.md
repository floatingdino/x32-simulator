---
id: X031
title: Preamp/trim, polarity, low cut, channel delay
stage: S3
status: in_progress
owner: agent-X031-X032
depends: [X030, X004, X007]
branch: task/X031-X032
---

## Goal
Headamp gain/trim per source, polarity, phantom flag (no-op), low cut (X32 slope/shape per X004), channel delay 0.3–500 ms.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] FR within 0.1 dB of spec
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): low cut: X32-Edit always draws 24 dB/oct BW (display shortcut); implement hpslope 12/18/24 per models.md; oracle data/reference-curves/lowcut.json.
- 2026-11-01 agent-X031-X032: started (worktree .claude/worktrees/x031-x032, branch task/X031-X032; X031+X032 on one branch). Plan: crates/x32-blocks input.rs, lowcut.rs, gate.rs, key.rs (key bank + key filter, shared with X034).
