---
id: X015
title: Shows, scenes, snippets, cues, libraries + persistence
stage: S1
status: todo
owner: -
depends: [X011, X012, X016]
branch: -
---

## Goal
X32 show management (/-show), 100 scene slots, snippets, cues, channel/effect/routing libraries (/-libs), scene safes, autosave of console state across daemon restarts.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Save/recall scene from X32-Edit works
- [ ] State persists across restart

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X016): .shw format pinned (fixtures/formats/sample.shw, relative /-show/showfile/ lines); load data/schema/x32-defaults-internal.scn for -prefs/-stat/-libs defaults; human follow-up: diff real console show/snippet/preset saves vs fixtures/formats.
- 2026-11-01 coordinator (from X012): implement x32-proto Library trait (/copy /add /save /load /rename /delete currently answer failure); handle /-action/goscene|gocue|gosnippet; define when a cue exists.
- 2026-11-01 coordinator (from X011): build snippet line layout from filter masks (only first two channel filter bits confirmed); recall settings plug into X011's per-parameter guard; scene safes groups mapping needs hardware confirmation.
