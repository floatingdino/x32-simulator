---
id: X036
title: Pan, fader, mute, sends, 16 busses, LR, M/C (LCR), matrices
stage: S3
status: in_progress
owner: agent-X036
depends: [X035]
branch: task/X036
---

## Goal
Fader taper, pan law, 16 sends with taps (IN/PreEQ/PostEQ/PRE/POST/GRP), bus linking, LR + mono/centre incl. LCR mode, 6 matrices with sends from busses/LR/MC.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Mix-sum tests for Rivers.scn send layout
- [ ] Pan law test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): replace placeholder linear fader/pan/send laws in strip.rs.
- 2026-11-01 coordinator (from X023, docs/research/routing.md): effective mute (mute groups, DCA) must be shared with routing +M taps; add /outputs/main/NN/delay.
- 2026-11-01 coordinator (from X03A, engine.md contract): bind send pan/panFollow, bus linking, LCR mono mode, real main LR -> mono/matrix law (stand-in L+R*0.5).
- 2026-11-01 coordinator (from X035, engine.md + assembly/): strips are built by x32_blocks::assembly::build_console; linked pairs get partner input + LinkMirror store hook; mirror headamp gain for linked pairs; ParamMapBuilder::bind_fanout available.
- 2026-11-01 agent-X036: started in worktree .claude/worktrees/x036. Plan: new `x32-engine::mix` module (laws, shared
  effective mute, RT composer `MixLogic` fed by a new `Kind::Mix` binding) replacing the X03A send groups for
  mix params; output delay in the OutputRouter.
