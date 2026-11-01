---
id: X004
title: Research: X32 signal flow + DSP model catalog
stage: S0
status: done
owner: agent-X004
depends: []
branch: task/X004
---

## Goal
From the X32 manual, block diagrams, effects manual and public measurements, document the full signal flow (tap points: pre/post fader, GRP, insert pre/post, dyn pre/post EQ, mono/centre/LCR, matrix sources, solo taps, output tap points) and catalogue every DSP block and every FX type (~60) with parameters, ranges, I/O topology (stereo/dual), and what hardware each emulates.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/research/signal-flow.md with block diagram and every tap point
- [x] docs/research/models.md listing every gate/dyn/EQ mode and every FX type with params + reference hardware + proposed emulation approach
- [x] Proposed decomposition of the FX epic into family tasks

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X004: started in worktree .claude/worktrees/x004 (branch task/X004). Plan: fetch X32 manual, effects manual, Maillot OSC doc; write signal-flow.md then models.md.
- 2026-11-01 agent-X004: sources gathered (Maillot OSC doc v0.64 + emulator X32.c fw4.06, X32 manual incl. block diagram p70, M32 manual FX pages, Rivers.scn fw4, X32-Edit 4.4.1 strings). Wrote docs/research/signal-flow.md. Next: models.md.
- 2026-11-01 agent-X004: DONE -> review. Files: docs/research/signal-flow.md (engine diagram, channel/aux/FX-return/bus/main/M-C/matrix order, every tap IN/LC..POST/GRP and +M output taps, output patch, FX slot + insert rules, DCA/mute, solo/monitor/talkback/osc, fader law, linking rules, engine DAG, 10 open questions), docs/research/models.md (input stage, gate 5 modes, dyn COMP/EXP, EQ 6 types + 8 crossover types, all 61 FX types with param order/ranges/topology/slots/reference hardware/WING counterpart/emulation/difficulty, X041 decomposition into 12 family tasks X041a..X041l with acceptance tests). Research-only: no code, make check not applicable.
  Key findings: 61 FX types unchanged fw2..fw4 (OSC doc v0.64 = emulator fw4.06 = X32-Edit 4.4.1 strings); FX5-8 = 34 insert-only types; ~47 of 61 X32 FX have a WING model with the same reference and nearly identical parameters (fork candidates, X006); WING GATE/COMP/EQ STD are internally `xseries_*` = X32 algorithms. [O] doc has label errors fixed here from X32-Edit strings (P1A 11 params incl. LoAtten/HiWidth/HiAttenF; PQ5 MidCut; ENH MidQ; GATE/RVRS HiSv freq; 3TAP param 1 = Time).
  Open questions: POST insert vs PRE tap ([W] vs manual); channel delay position; <-EQ with dyn PRE; pan/LCR laws; GRP send semantics; osc injection; fw4 FX range diffs [O] vs [E] (X003); FX integer type order for some pairs (X003); PIT2/ENH2 param lists; EQ VEQ/shelf/cut curve shapes and gate/dyn constants need hardware measurement.
  Proposed follow-ups: X003 to confirm FX param tables/type ints from X32-Edit; X062/verify-hardware to capture X32 IRs, EQ sweeps and dyn time constants; coordinator to create X041a..X041l from models.md section 9.
- 2026-11-01 coordinator: merged; X041 decomposed into X041a-l.
