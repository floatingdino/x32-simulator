---
id: X014
title: Milestone v0.1: X32-Edit control loop
stage: S1
status: done
owner: agent-milestones
depends: [X011, X012, X013, X015, X025]
branch: task/X014-X024
---

## Goal
x32-sim daemon loads Rivers.scn; X32-Edit 4.4.1 connects, shows the scene, and edits round-trip (verified by an automated OSC client test plus a scripted manual check recorded in docs/milestones/v0.1.md).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Automated end-to-end test (apps/x32-sim/tests/milestone_v0_1.rs)
- [x] Manual X32-Edit checklist recorded (docs/milestones/v0.1.md; running it = human action)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X011): x32-sim must start from x32-model power_on() and switch --scene to the X011 loader (files.rs/scene.rs) instead of raw apply_line.
- 2026-11-01 coordinator: now also depends on X015 (persistence/library) and X025 (single daemon console: power_on + scene loader + store attached); the milestone verifies the integrated daemon.
- 2026-11-01 agent-milestones: started in worktree .claude/worktrees/x014-x024 (branch task/X014-X024, shared with X014/X024). Plan: e2e tests of the shipped x32-sim binary (connect + full node sync + two-client edits + scene save/recall + restart, Rivers.scn) and driver-ring/dummy-clock unity + latency tests; driver/verify.sh run; docs/milestones/v0.1.md + v0.2.md.
- 2026-11-01 agent-milestones: e2e test `apps/x32-sim/tests/milestone_v0_1.rs` (shipped binary, Rivers.scn, temp
  state dir, ephemeral port): x32edit_client.py connect sequence + full Mixer -> PC sync of all 3,442 X32-Edit nodes
  (new `--nodes FILE --dump FILE` options, 500 ms re-send; 0 re-sends, 0.13 s; every Rivers line byte-identical; the 6
  console-only `/-stat/...` tail lines are not in X32-Edit's tree), two-client edits (`,f/,i/,s`, `/ ,s` text,
  multi-arg node set; push to the other client, no echo), `/save scene` + `/load scene` + `/-action/goscene` (pushed
  to every /xremote client incl. the requester; Safe Main Levels ON at power-on keeps /main/st/mix), restart via
  `--ctl quit` without --scene: full sync identical except runtime `/-action`, `/-stat`.
- 2026-11-01 agent-milestones: docs/milestones/v0.1.md written (what works, evidence, gaps, 9-step human checklist).
  No daemon bugs found on the control path. Files: apps/x32-sim/tests/milestone_v0_1.rs,
  tools/protocol-probe/x32edit_client.py, docs/milestones/v0.1.md. Test: `make check` (passes).
  **Human:** run the docs/milestones/v0.1.md checklist with X32-Edit (HUMAN-ACTIONS #3, #8 cover it).
  Proposed follow-ups: (1) persist `/-stat` surface state (selidx, banks) across restarts like the console's scene
  tail; (2) answer `/node` for the console-only `/-stat/...` leaf paths; (3) write status.json even when the control
  socket can't bind (long --state-dir paths exceed SUN_LEN).
- 2026-11-01 agent-milestones: status review (automated criteria done; manual X32-Edit checklist = human step).
- 2026-11-01 coordinator: merged. Automated parts pass; human GUI/listening checklist in docs/milestones/ (HUMAN-ACTIONS #3).
