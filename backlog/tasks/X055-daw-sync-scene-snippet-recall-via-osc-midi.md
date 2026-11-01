---
id: X055
title: DAW sync: scene/snippet recall via OSC/MIDI
stage: S5
status: in_progress
owner: agent-X055
depends: [X015]
branch: task/X055
---

## Goal
Recall scenes/snippets from REAPER markers via OSC or MIDI program change, as the console supports.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Loopback test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X055: started in worktree .claude/worktrees/x055 (branch task/X055). Plan: research X32 MIDI
  implementation (docs/research/midi.md), apps/x32-sim/src/midi.rs (parser, /-prefs/remote/ioenable gating, mapping
  to the X015 library recall + CC fader/mute/pan), CoreMIDI virtual destination on macOS, docs/user/daw-sync.md.
