---
id: X051
title: Record/bounce outputs from the daemon
stage: S5
status: in_progress
owner: agent-X051
depends: [X03C]
branch: task/X051
---

## Goal
Record any outputs to WAV from the daemon (like X32 USB stick recorder) without RT impact.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Recording test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X051: started in .claude/worktrees/x051 (branch task/X051). Plan: RT capture in x32-engine
  `record.rs` (RecordFeed in the LevelBank, per-tap SPSC rings, captured in `Console::end_cycle`), tap syntax
  + WAV I/O moved from x32-render into the x32-sim library (re-exported by x32-render), `x32_sim::record`
  (Recorder, writer thread, USB recorder emulation), control command `record`, status.json `record` block,
  menu app Record button, docs/user/recording.md.
