---
id: X052
title: A/B scenes + save console-compatible .scn
stage: S5
status: in_progress
owner: agent-X052
depends: [X011, X03C]
branch: task/X052
---

## Goal
Two scene states toggle instantly; save edited scene for loading on the real console.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] A/B test; saved scene loads in X32-Edit offline

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X052: started (worktree .claude/worktrees/x052, branch task/X052). Plan: new module apps/x32-sim/src/ab.rs (two slot stores, raw-step copy through the live store, safes, save with X011 writer, x32-diff), `ab` control command + status.json `ab` block, X32SimCore A/B logic + menu buttons.
- 2026-11-01 agent-X052: daemon side committed: ab.rs (+9 tests incl. dummy-clock audible toggle, validate_scn.py, Rivers family), control.rs `Command::Ab` + `DaemonStatus.ab`, fixtures/control/status.json `ab` block, main.rs wiring (3 small hunks), x32-sim depends on x32-diff. Next: Swift (X32SimCore AbStatus/commands + tests, menu UI), docs, merge main.
