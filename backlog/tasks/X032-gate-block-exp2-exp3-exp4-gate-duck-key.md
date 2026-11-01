---
id: X032
title: Gate block (EXP2/EXP3/EXP4/GATE/DUCK + key)
stage: S3
status: in_progress
owner: agent-X031-X032
depends: [X030, X004, X007]
branch: task/X031-X032
---

## Goal
X32 gate with all modes, range, attack/hold/release, key filter, key source (any channel/bus).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Static curves + time constants match spec
- [ ] Key source routing test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing gate.rs GATE/DUCK is the xseries algorithm (X32 lineage): adapt, don't rewrite.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): gate laws recovered exactly (EXPn/GATE/DUCK, range max 60 dB); key filter LC6/HC6 1st order, LC12/HC12 BW, '1.0..10.0' = 0 dB-peak BP with that Q; oracles gate-static.json, keyfilter.json.
- 2026-11-01 agent-X031-X032: started (worktree .claude/worktrees/x031-x032, branch task/X031-X032; X031+X032 on one branch). Plan: crates/x32-blocks input.rs, lowcut.rs, gate.rs, key.rs (key bank + key filter, shared with X034).
