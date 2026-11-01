---
id: X011
title: Scene .scn load/save round-trip (+ presets)
stage: S1
status: in_progress
owner: agent-X011
depends: [X010]
branch: task/X011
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
- 2026-11-01 agent-X011: started in worktree .claude/worktrees/x011. Findings so far: scene header is
  `#4.0# ` + the `/-show/showfile/scene/NNN` node values (`"name" "notes" %safes hasdata`) padded with spaces to
  127 chars (128-byte header incl. newline; X016 x32files.py `scene_file`). X32-Edit's scene list (`SceneControl`)
  has 8 safe columns Rou/Out/HA/Con/Ch/Bus/FX/TB (buttons "Routing I/O", "Out Patch/User", "Preamp (HA)",
  "Configuration", "Chan Process", "Buses", "Effects", "Talkback"); `safesClicked(row, col)` toggles
  bit `0x100 >> (col-4)`, so Rou = bit 8 ... TB = bit 1; bit 0 has no column. Factory presets (134, embedded,
  `#2.0#`): efx header arg = `Cfxdsp` algorithm id (checked against x32.json), chn arg = 16-bit mask.
