---
id: X010
title: x32-model: generated node tree + values/tapers
stage: S1
status: todo
owner: -
depends: [X001, X003]
branch: -
---

## Goal
Generate the node tree from data/schema/x32.json: typed values, enum, float<->value tapers matching X32 exactly, text formatting/parsing per node, fast lookup by path and by index (for RT param ids).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Every node in x32.json round-trips value->float->value and text->value->text
- [ ] Lookup benchmarks < 200 ns

## Log
- 2026-11-01 coordinator: created.
