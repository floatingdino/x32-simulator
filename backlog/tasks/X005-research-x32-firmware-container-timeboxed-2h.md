---
id: X005
title: Research: X32 firmware container (timeboxed 2h)
stage: S0
status: done
owner: agent-X005
depends: []
branch: task/X005
---

## Goal
Analyse fixtures/dcp_corefs_release-4.15-20260729.zip (.update): container format, compression, file list; look for FX presets, EQ/dyn curve tables, meter scaling, scene defaults, factory libraries. Extract to fixtures/extracted/ (gitignored). Stop at the timebox and document what remains.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/research/firmware.md: format, what was extracted, what is usable for fidelity
- [x] Any extraction scripts in tools/firmware-extract/; no firmware bytes committed

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X005: started (worktree .claude/worktrees/x005, branch task/X005).
- 2026-11-01 agent-X005: done, status review. Findings: genuine X32/M32-family firmware `4.15-0-g01d3ed4f`
  (logos/init files for X32, X32C, X32P, X32RACK, X32CORE, M32, M32C, M32R, TZ). Container fully parsed: 128-byte
  records (name[88], u32 start sector, u32 length, 32-byte opaque field), header record = version, count 197,
  total sectors; payloads 512-byte aligned. Every payload is encrypted (~8 bits/byte, length-preserving, per-file
  nonce); per-file field is not SHA-256 of the stored bytes. No decryption attempted (project policy, as WING).
  Contents by name: dcpapp.bin, mixdsp/fxdsp images, Lattice/Xilinx FPGA, ~30 surface MCU images, factory
  libraries (76 .chn, 54 .fx/.efx, 6 .mon, 4 .rou), per-model .init, eq4band/eq6band.init, sysprefs, UI rsrc.
  Usable for fidelity: names/inventory only (library catalogue for X015, existence of per-model init state and
  EQ defaults); no curve/FX/meter tables in clear.
  Files: docs/research/firmware.md, tools/firmware-extract/dcp_update.py. Test: `python3 -I
  tools/firmware-extract/dcp_update.py fixtures/extracted/firmware/dcp_corefs_release-4.15-20260729.update` lists
  197 entries (doc-only task; make check not affected). Extracted ciphertext in
  fixtures/extracted/firmware/dcp_corefs_4.15/ (gitignored, not committed).
  Proposed follow-ups: (1) HUMAN: export factory libraries + initialised scene per model + EQ reset defaults from
  a real console (or X32-Edit connected to one) to get plaintext defaults; (2) optional: check an older X32
  firmware (2.x/3.x) container for unencrypted assets.
- 2026-11-01 coordinator: merged to main, done.
