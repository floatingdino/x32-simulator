---
id: X03C
title: Milestone v0.3: full standard mix
stage: S3
status: done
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
- [x] docs/milestones/v0.3.md with test evidence
- [x] Perf numbers for full scene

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
- 2026-11-01 agent-X03C: merged main (X040 FX rack, X041d, X041a, rivers-reaper/riversxsam fixtures). Added batches 2-3
  + FX rack audit: 33 tests total in `apps/x32-sim/src/audit.rs` (~2-3 s), all pass. No integration gaps found in the
  audited paths (no unbound/misnumbered params, no missing routing refresh); only test-side fixes.
- 2026-11-01 agent-X03C: perf: strip_assembly bench (all on, no FX) paced p99 3.9 % at 5/7 workers; live daemon dummy
  clock all-on + 4 GEQ: avg 4.1 % (5/7 workers), 0 over period; shipped Rivers scenes 2.1-2.4 %. User's daemon on the
  real driver observed read-only (`--ctl status`): 8.6 %, 7 workers, 16 xruns under load avg ~19 (no second daemon /
  probe: the user's daemon held the driver and REAPER was playing). Render skipped: X050 not on main.
- 2026-11-01 agent-X03C: REVIEW. Human verification (via coordinator) recorded in the doc. Files: apps/x32-sim/src/
  {audit.rs (new), coverage.rs (new), main.rs (test mods), audio.rs (build_console pub(crate))}, docs/milestones/v0.3.md.
  Test: `cargo test -p x32-sim --bin x32-sim -- audit:: coverage`; regenerate the table with X03C_WRITE_COVERAGE=1.
  make check: fmt + clippy clean, all tests pass except x32-engine `tests/deadline.rs` (timing test, untouched) which
  fails only while the machine is at load avg 17-25 from parallel agents; it passed run alone.
  Coverage: 8,479 scene params: RT 7,576, routing 275, link 11, proto 3, no-audio 608, GAP 6 (99.9 % bound/inert).
  Proposed follow-ups: (1) `/config/mono/link` (M/C follows main LR fader/mute; composer + MuteState + routing);
  (2) `/config/solo/{masterctrl,mute}` hardware semantics then bind; (3) `/config/tape` USB player/recorder (optional);
  (4) real-driver soak of the all-on scene with 8 FX once X041 families land (X060), incl. the xrun count;
  (5) make tests/deadline.rs robust to a loaded machine (or mark slow).

- 2026-11-01 coordinator: merged (make check passes).
- 2026-11-01 coordinator: post-done: gaps /config/mono/link, /config/solo/masterctrl + mute, /config/tape gains -> X065.
