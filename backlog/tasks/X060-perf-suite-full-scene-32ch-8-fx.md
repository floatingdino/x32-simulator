---
id: X060
title: Perf suite: full scene 32ch + 8 FX
stage: S6
status: in_progress
owner: agent-X060
depends: [X03C, X041]
branch: task/X060
---

## Goal
Bench full scene incl. all FX worst case; document headroom on M4 Max.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] docs/perf.md; < 25% of cycle at 48k/64

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): choose worker count from measured load: 7 workers have worse paced p99 than 3-5 on light graphs.
- 2026-11-01 coordinator (from X023, docs/research/routing.md): re-run console bench: graph now 6 levels after X023.
- 2026-11-01 coordinator (from X03A, engine.md contract): tests/deadline.rs is load-sensitive (failed once with many agents building); make it robust or #[ignore] in make check with a sampled variant.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): full-scene (all channel/bus blocks on, FX bypassed) measured: serial 99 µs (7.4%), 5 workers paced p99 47 µs (3.6%); 7 workers worse than 5.
- 2026-11-01 coordinator (from milestones): make check failed once right after the milestones merge while 3 agents were building and passed twice on rerun: harden load-sensitive timing tests (deadline.rs etc.).
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 coordinator: (X041j) add [profile.dev.package.x32-dsp] opt-level=2 so oversampled FX don't run ~30x slower in debug tests; move delay.rs buffers onto ArenaStorage; user's live daemon showed 16 xruns at 8.6% load under machine load ~19 (X03C) — investigate RT thread priority/workgroup under contention.
- 2026-11-01 coordinator (X064): run make perf on an idle machine and record numbers; consider running daemon integration tests against the release daemon.
- 2026-11-01 agent-X060: started in worktree .claude/worktrees/x060 (branch task/X060). Plan: full-scene bench with 8 heavy FX + inserts, RT contention investigation, docs/perf.md.
- 2026-11-01 agent-X060: (1) delay.rs lines moved into ArenaStorage (DLY/3TAP/4TAP share the FX slot arena; unit
  test `lines_live_in_the_slot_arena`). (2) `x32-perf` bin + `x32_render::perf` (worst-case scene, FX survey,
  per-node profile + level bound, hot / paced / burst regimes; `x32_sim::workgroup` now in the lib). First numbers
  (load 4-6): worst scene serial 209 us (15.7 %), paced p99 5.8 % at 5 workers; worst-linked serial 225 us; 7+ workers
  worse paced p99 than 3-5 again. (3) FOUND an xrun cause: the daemon's work-interval deadline = full driver buffer;
  at 512+ frames (>= ~8 ms) the OS performance controller runs the RT thread + workers ~7x slower (Rivers cycle
  33 us -> 230 us, burst 512 = 18-21 % of the buffer, worst scene 35 % p99 per cycle). Fixed: deadline capped at
  2.5 ms (`workgroup::interval_deadline_ns`). Next: adaptive worker count in the scheduler, contention runs, docs.
