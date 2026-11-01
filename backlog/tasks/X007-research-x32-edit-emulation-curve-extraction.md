---
id: X007
title: Research: X32-Edit emulation harness -> exact tapers + EQ/GEQ/dyn curves
stage: S0
status: todo
owner: -
depends: [X006]
branch: -
---

## Goal
Port wing-simulator's Unicorn arm64 harness (`tools/schema-extract/wingemu.py`) and `tools/curve-extract/` to the
arm64 slice of X32-Edit 4.4.1 (fixtures/extracted/X32-Edit.app) to recover, by running X32-Edit's own code in the
emulator (never natively), the exact value<->float tapers, enum tables and the EQ (4/6-band incl. VEQ), GEQ/TEQ,
low-cut, gate and dynamics display curves X32-Edit draws.

## Context
docs/research/wing-reuse.md (X006) §tools and lesson 11; wing-simulator docs/research/reference-curves.md and
backlog task T00A. Static analysis/emulation only. Unicorn/LIEF are dev-only (GPL): never in make dist.
Coordinate with X003 (schema) output: this task supplies ground truth for tapers it could not resolve.

## Acceptance criteria
- [ ] tools/schema-extract/x32emu.py runs X32-Edit functions headlessly in Unicorn
- [ ] data/reference-curves/*.json: magnitude curves for every EQ band type and GEQ/TEQ over a parameter grid
- [ ] docs/research/reference-curves.md: method, coverage, how DSP tasks use the curves as test oracles

## Log
- 2026-11-01 coordinator: created from X006 recommendation.
