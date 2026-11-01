---
id: X003
title: Research: X32 parameter schema (every node)
stage: S0
status: done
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
- [x] data/schema/x32.json covering 100% of nodes appearing in Rivers.scn plus all /-prefs, /-stat, /config, /fx/N/par for every FX type
- [x] docs/research/x32-edit-schema.md documents tapers and text formatting rules with examples
- [x] A script in tools/schema-extract/ regenerates the JSON

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X003: started on task/X003 (worktree .claude/worktrees/x003).
- 2026-11-01 agent-X003: X32-Edit embeds the console model (Cnode/Cparam, unstripped). Forked wing's Unicorn harness
  (tools/schema-extract/x32emu.py), ran Croot::Croot() -> full tree; app's own getAllParams/processLine round-trip
  Rivers.scn byte-identically. Committed harness.
- 2026-11-01 agent-X003: DONE, status review. Files: data/schema/x32.json; docs/research/x32-edit-schema.md;
  tools/schema-extract/{x32emu.py,x32tree.py,x32fmt.py,extract.py,validate_scn.py}.
  How to test: `python3 -I tools/schema-extract/validate_scn.py fixtures/Rivers.scn` (stdlib only) ->
  2124/2124 lines valid, 8485 values, 0 errors, 124/124 scene node patterns present. Regenerate (needs venv with
  unicorn capstone lief, ~15 s): see doc §1. Results: 3442 nodes / 21847 params -> 222 patterns; 61 FX types
  (slots 1-4: 61, slots 5-8: 34, no CMB/CMB2; order from binary, matches wing-reuse.md §5) with names, ranges,
  tapers, defaults; Python taper+formatter model matches app getString on 383,259/383,259 steps; app parser+writer
  round-trip of Rivers 2117/2117 identical, 0 rejected. No Makefile yet (X001), so `make check` not applicable;
  no Rust touched. Coordinator note handled: FX enum order taken from X32-Edit; tapers resolved exactly by
  emulation (no open taper items for X007; X007 can reuse x32emu.py/x32tree.py).
  Gaps: non-FX power-on defaults not extracted; .shw/.snp/.bnk headers unconfirmed (no samples); no .tsk format
  exists in X32-Edit 4.4.1; validator strict on field count (v2.0 presets have short lines).
  Proposed follow-ups: (1) extract power-on defaults by emulating the app's init scene load; (2) emulate
  Cfileio::saveNode2File / show saver to pin .shw/.snp/.chn/.efx/.rou headers; (3) `--allow-short` validator mode
  for #2.0/#2.1 presets; (4) x32-model codegen from x32.json reusing x32fmt.py as test oracle.
- 2026-11-01 coordinator: merged; validator passes on main. Follow-ups queued as X016 (defaults + file headers) and X010 note.
