---
id: X023
title: X32 I/O routing (input blocks, user patch, output patch)
stage: S2
status: in_progress
owner: agent-X023
depends: [X010, X021]
branch: task/X023
---

## Goal
Implement /config/routing (IN/AES50A/B/CARD/OUT/PLAY blocks, REC/PLAY switch), /config/userrout in/out, channel source selection, output tap points (/outputs/main, /outputs/aux, /outputs/p16, /outputs/aes, /outputs/rec), virtual sources: card in 1-32 = DAW tracks; local/AES50 inputs = silence or test signals.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Rivers.scn routing resolves to the expected per-channel sources (table test)
- [ ] Output tap points tested

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): use crates/x32-engine/src/swap.rs for routing tables; add +M (mute-following) output tap variants; break 'bus as channel source' back edge one block late like FX returns.
- 2026-11-01 agent-X023: started in .claude/worktrees/x023. Plan: new `x32-engine/src/routing/` (addr: X32 enums
  -> signals; table: decoded `RoutingConfig` -> resolved `RoutingTable`; model: read config from `ParamStore`;
  nodes: `InputRouter` (L0, all externals -> 32 ch + 8 aux strip inputs) and `OutputRouter` (replaces the
  placeholder `OutputPatch`)), tables handed over with `swap.rs`. Externals gain local/AES50 A/B/talkback
  (silence, test-signal hook) and bus feedback (bus POST, one block late). +M = gain baked into the table from the
  effective strip mute (mix/on, mute groups, DCA mute) at resolve time.
