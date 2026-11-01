---
id: X056
title: Engineer tools: LUFS/true-peak, correlation, reference A/B
stage: S5
status: in_progress
owner: agent-X056
depends: [X03C]
branch: task/X056
---

## Goal
Main-bus loudness (LUFS-I/S/M), true peak, phase correlation exposed via status/menu app; reference track A/B on CR out.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Meter accuracy tests vs EBU test signals

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X056: started in worktree .claude/worktrees/x056 (branch task/X056). Plan: x32-engine
  `loudness` (stereo capture ring of a selectable tap, fed from PortMeters like the RTA; off-RT analyser over
  x32-dsp LoudnessMeter/TruePeakMeter/CorrelationMeter), x32-hostio `reference` (in-memory clip deck whose RT
  player replaces only the cr/phones lanes in HostRouter), daemon glue (`loudness`, `reference` commands,
  status `loudness` block, analysis thread), menu app readout, docs/user/loudness.md.
