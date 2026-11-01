---
id: X004
title: Research: X32 signal flow + DSP model catalog
stage: S0
status: in_progress
owner: agent-X004
depends: []
branch: task/X004
---

## Goal
From the X32 manual, block diagrams, effects manual and public measurements, document the full signal flow (tap points: pre/post fader, GRP, insert pre/post, dyn pre/post EQ, mono/centre/LCR, matrix sources, solo taps, output tap points) and catalogue every DSP block and every FX type (~60) with parameters, ranges, I/O topology (stereo/dual), and what hardware each emulates.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/research/signal-flow.md with block diagram and every tap point
- [ ] docs/research/models.md listing every gate/dyn/EQ mode and every FX type with params + reference hardware + proposed emulation approach
- [ ] Proposed decomposition of the FX epic into family tasks

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X004: started in worktree .claude/worktrees/x004 (branch task/X004). Plan: fetch X32 manual, effects manual, Maillot OSC doc; write signal-flow.md then models.md.
- 2026-11-01 agent-X004: sources gathered (Maillot OSC doc v0.64 + emulator X32.c fw4.06, X32 manual incl. block diagram p70, M32 manual FX pages, Rivers.scn fw4, X32-Edit 4.4.1 strings). Wrote docs/research/signal-flow.md. Next: models.md.
