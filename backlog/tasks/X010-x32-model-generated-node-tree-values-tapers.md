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
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork wing-model queue.rs as-is and the fader law in value.rs (identical 4-segment 1024-step law); adapt store.rs.
- 2026-11-01 coordinator (from X003): generate code from data/schema/x32.json; use tools/schema-extract/x32fmt.py as the test oracle (383,259/383,259 steps match X32-Edit); power-on defaults are not yet extracted (X016).
