---
id: X050
title: Offline renderer (x32-render)
stage: S5
status: todo
owner: -
depends: [X036, X037, X038]
branch: -
---

## Goal
Multitrack WAVs + .scn -> stereo mix and stems, faster than real time, same engine.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Render equals live engine output bit-exactly for same input

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 coordinator: deps relaxed to the engine pieces so the renderer can be built alongside the v0.3 milestone (which uses it for real-multitrack verification).
