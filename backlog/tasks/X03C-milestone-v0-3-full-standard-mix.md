---
id: X03C
title: Milestone v0.3: full standard mix
stage: S3
status: in_progress
owner: agent-X03C
depends: [X036, X037, X038, X039, X03A, X024]
branch: task/X03C
---

## Goal
Rivers.scn + 32-track multitrack mixes correctly live and is controllable from X32-Edit.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/milestones/v0.3.md with test evidence
- [ ] Perf numbers for full scene

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 agent-X03C: started (worktree .claude/worktrees/x03c, branch task/X03C). Plan: (1) daemon-wiring OSC->audio
  audit tests `apps/x32-sim/src/audit.rs` (in-process: osc::start_with + ConsoleHost + AudioOptions::build_console, sets
  over UDP, test-clocked cycles), (2) generated parameter-binding coverage table `apps/x32-sim/src/coverage.rs` ->
  docs/milestones/v0.3.md, (3) perf (bench + live driver probe), (4) multitrack render if X050 landed, (5) doc.
- 2026-11-01 agent-X03C: audit batch 1 (17 tests: preamp/trim/polarity/delay, low cut, gate modes/key/key filter, dyn
  modes/key/pos/mix/makeup + GR meter, EQ ch/bus/mtx+main xover, insert bypass, pan/fader/mute/main, 16 sends x every
  tap, bus link, LR+M/LCR, matrices + mtxlink + mtx invert, DCA/mute groups incl +M taps, solo PFL/AFL/bus/DCA +
  monitor level/dim/mono/delay, talkback + oscillator (sine/pink/white), automix, output patch/tap/invert/delay/CARD
  block, /meters/1 + /meters/15 RTA over OSC) all pass, 1.7 s. Only test-side mistakes so far (smoothing settle,
  meter word order). Coverage: 8,479 scene params, 6 GAP (mono link, solo masterctrl/mute, /config/tape x3).

