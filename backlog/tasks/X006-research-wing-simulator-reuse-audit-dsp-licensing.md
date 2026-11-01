---
id: X006
title: Research: Wing Simulator reuse audit + DSP licensing
stage: S0
status: done
owner: agent-X006
depends: []
branch: task/X006
---

## Goal
Audit /Users/sam/code/wing-simulator (read-only) for reuse in X32: per crate/module/model state whether it forks as-is, needs adaptation, or is Wing-specific. Map Wing FX/dynamics/EQ models to X32 equivalents (same reference hardware). Review wing docs/research/dsp-reuse.md and check licences of third-party X32 resources (e.g. pmaillot X32 tools/emulator, OSC docs).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] docs/research/wing-reuse.md with a table per crate/model and effort estimates
- [x] docs/research/dsp-reuse.md (licensing verdicts)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X006: started; worktree .claude/worktrees/x006 on task/X006.
- 2026-11-01 agent-X006: audited wing-simulator @ 957b406 (every crate/module doc, deps, line counts, models.md,
  dsp-reuse.md, 100 task Logs) and the merged X001 fork; verified the 61 X32 FX types from X32-Edit 4.4.1 strings
  (token + long-name tables) and pmaillot X32.c/X32Fx.h; licence checks via GitHub API.
- 2026-11-01 agent-X006: done, status review. Files: docs/research/wing-reuse.md (per-crate/module verdict tables with
  line counts and effort, X001 boundary review, X32 native blocks vs Wing, 61-type FX mapping with Wing model/file
  and effort ~18.5 ad + 1 ad framework, Wing process + 11 gotchas), docs/research/dsp-reuse.md (Wing verdicts
  carried over, (verify) items closed, X32 third-party resources with licence verdicts). Research only: no code, so
  `make check` not applicable. Key findings: Wing GATE/DUCK/COMP/EXP/STD EQ are the X32 `xseries` lineage; Wing
  fader law == X32 fader law; X001 stripped `Processor::set_param`/`telemetry` hooks (recommend restoring now).
  Proposed follow-ups:
  - Restore `Processor::set_param`/`telemetry` default hooks + fork `params/{mod,telemetry}.rs` and `queue.rs`;
    mark `routing/swap.rs`, `routing/feedback.rs`, `params/pipeline.rs`, `params/strip.rs` (ModelSlot, FaderGain),
    `meters.rs` (LevelBank), `probe.rs` as fork-not-rewrite in X021/X03A/X039/X035.
  - New research task: port wingemu.py/curve-extract to X32-Edit's arm64 slice (param tree + EQ/GEQ/dyn curve code).
  - backlog/README.md: family merge convention (one `pub mod`, one registration line, own `[[bench]]`), registry-
    derived FX latency in tests, no test binds UDP 10023.
  - X041 split per wing-reuse.md §5; X040 adds Dual and M/S model wrappers.
  - Confirm FX 5-8 type list (CMB/CMB2?) and stereo/dual enum order from X32-Edit (X003).
- 2026-11-01 coordinator: merged; follow-ups applied (task notes, README rules, new X007, X021 told to restore set_param/telemetry).
