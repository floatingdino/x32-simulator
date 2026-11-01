---
id: X024
title: Milestone v0.2: audio passthrough
stage: S2
status: done
owner: agent-milestones
depends: [X020, X022, X023, X025]
branch: task/X014-X024
---

## Goal
DAW plays 32 tracks into the X32 Simulator device, routed through the engine with unity strips, back out of card outs and to a host device.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Bit-exact unity loopback test (audio.rs driver_ring_unity_strips_bit_exact, tests/milestone_v0_2.rs)
- [x] Latency measured and documented (docs/milestones/v0.2.md)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X022): include live host-output check (card/31-32 -> default/Scarlett) and reload-hostio without restart; extend router.rs for AES50/P16 if X023 produces them.
- 2026-11-01 agent-milestones: started in worktree .claude/worktrees/x014-x024 (branch task/X014-X024, shared with X014/X024). Plan: e2e tests of the shipped x32-sim binary (connect + full node sync + two-client edits + scene save/recall + restart, Rivers.scn) and driver-ring/dummy-clock unity + latency tests; driver/verify.sh run; docs/milestones/v0.1.md + v0.2.md.
- 2026-11-01 agent-milestones: tests: `audio.rs` `driver_ring_unity_strips_bit_exact` (DriverSim ring -> service ->
  daemon console with power-on strips, card in N -> ch N -> Out/P16 -> card out N: 32 ch bit-exact at PRE, inverted
  exact, POST = fader "0 dB" step 767 = -0.0098 dB; shift exactly D = 128), `driver_rivers_soundcheck_mix_reaches_host_output`
  (Rivers REC + virtual soundcheck, DCAs on, 32 tones -> FOH local/15-16 + IEM p16/15 on simulated devices; card outs
  silent; bridge latency 8.0-8.4 ms), `tests/milestone_v0_2.rs` (shipped binary in driver mode against a private
  DriverSim segment with new `fixtures/unity-passthrough.scn`: 40,960 frames x 32 ch bit-exact; OSC edit while
  playing changes card out 5 within 20 cycles).
- 2026-11-01 agent-milestones: driver is installed; `driver/verify.sh` ALL PASSED (wake p99 36 us; 60 s at 64/128/256
  with 0 xruns/glitches/underruns). Live: release x32-sim on the real driver + `x32_hal_probe --expect-gain -1
  --strict --shm` with an inverted unity scene: PASS 30 s, 0 glitches/overloads/underruns, cycle avg ~22 us (1.6 %);
  Rivers + probe --transition: click-free, avg 25 us. HUMAN-ACTIONS #2 is effectively done.
- 2026-11-01 agent-milestones (coordinator scope addition): merged main (X035); daemon now builds the real strip
  blocks (`x32_blocks::assembly::build_console`, x32-blocks dep) instead of `Console::placeholder` (no placeholder
  option kept: no test needs it); `LinkMirror` installed in `ConsoleHost::prepare` and attached as soon as the store
  is shared (`osc::start_with(.., on_shared, ..)` -> `HostPrep::shared`, before --scene and the OSC server; also in
  `HostPrep::start`). Bit-exact tests pass with real blocks; Rivers tests updated (tone instead of DC: low cut;
  ch 24 compressor lowers P16 14).
- 2026-11-01 agent-milestones: docs/milestones/v0.2.md (path, latency table, evidence, gaps, 9-step human checklist).
  Files: apps/x32-sim/{Cargo.toml,src/audio.rs,src/console_host.rs,src/osc.rs,src/main.rs,tests/milestone_v0_2.rs},
  fixtures/unity-passthrough.scn, docs/milestones/v0.2.md. `make check` passes.
  **Human:** docs/milestones/v0.2.md checklist (REAPER -> X32 Simulator -> Rivers FOH mix audible via hostio
  `local/15-16`, live reload-hostio). Proposed follow-ups: monitor/CR section (X038) so `cr` can be the listen tap.
- 2026-11-01 agent-milestones: status review (automated criteria done; audible REAPER check = human step).
- 2026-11-01 coordinator: merged. Automated parts pass; human GUI/listening checklist in docs/milestones/ (HUMAN-ACTIONS #3).
