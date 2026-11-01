---
id: X005
title: Research: X32 firmware container (timeboxed 2h)
stage: S0
status: todo
owner: -
depends: []
branch: -
---

## Goal
Analyse fixtures/dcp_corefs_release-4.15-20260729.zip (.update): container format, compression, file list; look for FX presets, EQ/dyn curve tables, meter scaling, scene defaults, factory libraries. Extract to fixtures/extracted/ (gitignored). Stop at the timebox and document what remains.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/research/firmware.md: format, what was extracted, what is usable for fidelity
- [ ] Any extraction scripts in tools/firmware-extract/; no firmware bytes committed

## Log
- 2026-11-01 coordinator: created.
