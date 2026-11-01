---
id: X03C
title: Milestone v0.3: full standard mix
stage: S3
status: todo
owner: -
depends: [X036, X037, X038, X039, X03A, X024]
branch: -
---

## Goal
Rivers.scn + 32-track multitrack mixes correctly live and is controllable from X32-Edit.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/milestones/v0.3.md with test evidence
- [ ] Perf numbers for full scene

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
