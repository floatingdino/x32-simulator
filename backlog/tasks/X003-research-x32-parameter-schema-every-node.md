---
id: X003
title: Research: X32 parameter schema (every node)
stage: S0
status: in_progress
owner: agent-X003
depends: []
branch: task/X003
---

## Goal
Extract the complete X32 node tree: every OSC path, argument type, range, enum spellings, float(0..1)<->value taper (lin/log/fader/freq/q tables), units and the .scn text formatting of each node (e.g. `/ch/01/eq/1 LShv 116.4 -2.50 1.1`, frequency `4k52`, `-oo`, `%0101` bitsets). Sources: X32-Edit binary strings/tables, public X32 OSC docs (P. Maillot's unofficial protocol doc), fixtures/Rivers.scn. Also the other file formats (.chn, .efx, .rou, .snp, .shw, .tsk).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] data/schema/x32.json covering 100% of nodes appearing in Rivers.scn plus all /-prefs, /-stat, /config, /fx/N/par for every FX type
- [ ] docs/research/x32-edit-schema.md documents tapers and text formatting rules with examples
- [ ] A script in tools/schema-extract/ regenerates the JSON

## Log
- 2026-11-01 coordinator: created.
