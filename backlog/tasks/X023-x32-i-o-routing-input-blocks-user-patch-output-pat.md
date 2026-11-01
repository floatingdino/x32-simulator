---
id: X023
title: X32 I/O routing (input blocks, user patch, output patch)
stage: S2
status: todo
owner: -
depends: [X010, X021]
branch: -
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
