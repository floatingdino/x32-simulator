---
id: X011
title: Scene .scn load/save round-trip (+ presets)
stage: S1
status: todo
owner: -
depends: [X010]
branch: -
---

## Goal
Load and save .scn (and .chn/.efx/.rou/.snp) files. Rivers.scn loads and saves byte-identical (modulo documented whitespace). Partial scene recall scopes (X32 scene safes) supported in the model.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Rivers.scn round-trip test
- [ ] Unknown/unsupported lines preserved and reported

## Log
- 2026-11-01 coordinator: created.
