---
id: X007
title: Research: X32-Edit emulation harness -> exact tapers + EQ/GEQ/dyn curves
stage: S0
status: in_progress
owner: agent-X007
depends: [X006]
branch: task/X007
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
- 2026-11-01 agent-X007: started. Worktree .claude/worktrees/x007, branch task/X007. Merged main (X003's
  x32emu.py/x32tree.py, exact tapers done there, so tapers are out of scope here per coordinator). Findings so far:
  X32-Edit draws EQ curves in `CeqCurve::paint` from double biquads computed by `eqHelper(double*,int,f,g,q,int)`
  (called by `CeqCurve::setCoeffs`, table `scftypes` maps LCut..HCut -> eqHelper 16..21, BU6..LR24 -> 0..7
  special-cased), bilinear with K = tan(pi*f/96000): **display runs at fs = 96 kHz**, not the console rate.
  Coefficient layout per section (5 doubles at CeqCurve+0xe8+0x28*k): b2, b0, b1, A2, A1 (den 1 - A1 z^-1 - A2 z^-2).
  Channel low cut: `setHpfCoeffs` always draws a 4th-order Butterworth (Q 0.5412/1.3066) regardless of slope.
