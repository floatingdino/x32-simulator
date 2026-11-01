---
id: X035
title: Channel strip assembly + processing order
stage: S3
status: todo
owner: -
depends: [X031, X032, X033, X034]
branch: -
---

## Goal
Strip with insert pre/post, dyn pos, stereo link behaviour (chlink), aux-in and FX-return strip variants.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Order/tap tests
- [ ] Linked pair behaviour test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork ModelSlot/FaderGain from wing-engine params/strip.rs; routing/feedback.rs for key-source loop checks.
