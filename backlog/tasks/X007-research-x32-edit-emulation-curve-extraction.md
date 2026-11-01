---
id: X007
title: Research: X32-Edit emulation harness -> exact tapers + EQ/GEQ/dyn curves
stage: S0
status: done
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
- [x] tools/schema-extract/x32emu.py runs X32-Edit functions headlessly in Unicorn
- [x] data/reference-curves/*.json: magnitude curves for every EQ band type and GEQ/TEQ over a parameter grid
- [x] docs/research/reference-curves.md: method, coverage, how DSP tasks use the curves as test oracles

## Log
- 2026-11-01 coordinator: created from X006 recommendation.
- 2026-11-01 agent-X007: started. Worktree .claude/worktrees/x007, branch task/X007. Merged main (X003's
  x32emu.py/x32tree.py, exact tapers done there, so tapers are out of scope here per coordinator). Findings so far:
  X32-Edit draws EQ curves in `CeqCurve::paint` from double biquads computed by `eqHelper(double*,int,f,g,q,int)`
  (called by `CeqCurve::setCoeffs`, table `scftypes` maps LCut..HCut -> eqHelper 16..21, BU6..LR24 -> 0..7
  special-cased), bilinear with K = tan(pi*f/96000): **display runs at fs = 96 kHz**, not the console rate.
  Coefficient layout per section (5 doubles at CeqCurve+0xe8+0x28*k): b2, b0, b1, A2, A1 (den 1 - A1 z^-1 - A2 z^-2).
  Channel low cut: `setHpfCoeffs` always draws a 4th-order Butterworth (Q 0.5412/1.3066) regardless of slope.
- 2026-11-01 agent-X007: done, status review. Built on X003's x32emu.py/x32tree.py (unchanged); extra libm stubs
  via a wrapper (tools/curve-extract/x32curvelib.py). Tapers dropped (X003 has them exact).
  Files: tools/curve-extract/{x32curvelib.py, x32curves.py (extractor), x32proto.py (stdlib closed-form laws +
  self-check)}, data/reference-curves/{eq-bands, eq-xover, eq-combined, lowcut, keyfilter, dyn-static,
  gate-static}.json (~9 MB), docs/research/reference-curves.md.
  Coverage: all 6 EQ band types (2244 curves, f x g x q grid), mtx/main crossover types BU6..LR24 (704),
  24 whole-EQ cascades (ch/auxin 4-band, bus/mtx 6-band), channel low cut (21), key filter 9 types (99),
  COMP/EXP static curves (722), gate EXP2/3/4/GATE/DUCK (175). Every filter curve is checked against
  X32-Edit's own paint loop (hooked sincos/log): worst 6.4e-9 dB. x32proto.py reproduces every file to the JSON
  rounding (5e-5 dB filters, 1e-3 dB dyn, 3e-14 gate).
  Key findings: X32-Edit designs/evaluates all curves at a fixed 96 kHz display rate (bilinear, prewarped), so the
  curves are exact prototypes but approximate discretisation (console coefficient code is encrypted SHARC
  firmware); PEQ = constant-Q RBJ, VEQ = asymmetric (fixed pole Q, widens with gain), shelves 2nd order with
  Butterworth poles and q ignored, LCut/HCut 2nd-order Butterworth (g, q ignored); low cut always drawn 24 dB/oct
  regardless of hpslope; mtx/main crossover on eq/1 (eq/6) takes over eq/2 (eq/5); dyn law = Wing xseries incl.
  thr/6 vs in/6.0206; gate EXPn = max(thr+n(in-thr), in-range), range max 60 (finite). GEQ/TEQ: X32-Edit draws no
  response curve (Cfxgeq paints faders/RTA only), so no oracle from the app.
  How to test: `VENV/bin/python -I tools/curve-extract/x32curves.py` (about 3 min, byte-identical reruns), then
  `python3 tools/curve-extract/x32proto.py`. `make check` passes (no Rust changes).
  Proposed follow-ups: (1) hardware-measure X32 EQ discretisation near Nyquist, low-cut 12/18 dB slopes and
  whether eq/2 (eq/5) is disabled under 1-section crossover types on mtx/main (add to verify-hardware kit);
  (2) GEQ/TEQ oracle: try Wing's fx_parchg_geq law (Q = 4.32*10^(|g|/40)) as a hypothesis, confirm on hardware;
  (3) reduce BS24 inline constants to closed form; (4) X031-X034 consume x32proto.py laws + JSON oracles as
  documented in docs/research/reference-curves.md section 4.
- 2026-11-01 coordinator: merged; oracle usage noted on X031-X034, X041a, X062.
