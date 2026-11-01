---
id: X052
title: A/B scenes + save console-compatible .scn
stage: S5
status: done
owner: agent-X052
depends: [X011, X03C]
branch: task/X052
---

## Goal
Two scene states toggle instantly; save edited scene for loading on the real console.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] A/B test (`cargo test -p x32-sim --bin x32-sim ab::`); saved scene validates with validate_scn.py and round-trips
- [ ] saved scene loads in X32-Edit offline (human check, see Log)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X052: started (worktree .claude/worktrees/x052, branch task/X052). Plan: new module apps/x32-sim/src/ab.rs (two slot stores, raw-step copy through the live store, safes, save with X011 writer, x32-diff), `ab` control command + status.json `ab` block, X32SimCore A/B logic + menu buttons.
- 2026-11-01 agent-X052: daemon side committed: ab.rs (+9 tests incl. dummy-clock audible toggle, validate_scn.py, Rivers family), control.rs `Command::Ab` + `DaemonStatus.ab`, fixtures/control/status.json `ab` block, main.rs wiring (3 small hunks), x32-sim depends on x32-diff. Next: Swift (X32SimCore AbStatus/commands + tests, menu UI), docs, merge main.
- 2026-11-01 agent-X052: DONE -> review. Merged main (X050 landed: console_host now in the x32_sim lib; ab test path adjusted).
  Files: apps/x32-sim/src/ab.rs (new: AbCompare, AbCommand, AbReport/SlotReport, copy_scene_params, 9 tests); control.rs (`ab <op>` -> Command::Ab, DaemonStatus.ab optional, fixture test); main.rs (mod ab, Daemon.ab field, execute arm, status field, doc); apps/x32-sim/Cargo.toml (+x32-diff); fixtures/control/status.json (`ab` block);
  apps/X32SimMenu: X32SimCore/ABCompare.swift (ABReport/ABSlot/ABSide, ABCommand lines, diff reply decode, save name), DaemonStatus.ab (optional), AppModel A/B actions (load/capture/save panels, select/toggle/off/safes, diff into the Compare window), MenuContentView ABSection (A|B picker, Toggle, Safes, per-slot Load/Capture/Save menu, Diff A/B, Leave A/B), DiffView "Diff Live A/B", 3 new Swift tests + fixture decode; docs/user/ab-compare.md.
  Design: each slot = own power-on ParamStore + Scene (header/extras). Leaving a slot copies the live scene params into it; switching copies the target's differing params into the live store as raw steps/strings (no text re-parse: exact both ways), FX type before pars, ORIGIN_LOCAL (X32-Edit sees it), engine ramps via the X03A pipeline. Safes (default on): slot header safes + /-prefs/safe_masterlevels (ON at power-on => main LR/M faders stay live) + library strip safes; protected params are neither recalled nor captured, so each slot keeps its own. `ab safes off` switches everything. Save = X011 writer from the slot store (+ the file's /-stat tail and unknown lines in place): unedited => byte-identical; never /-prefs, /-show, soundcheck. `ab diff` = x32-diff text in JSON {differs,changes,text} (one socket line).
  Tests: ab:: toggle exact on Rivers family (rivers-reaper vs riversxsam, unedited slots save byte-identical), edits stick per slot (fader + name, incl. `ab off`), save validates with tools/schema-extract/validate_scn.py (skipped without python3) + changes only the 2 edited lines + reload round trip, captured slot -> canonical scene with no /- lines, strip safes + Safe Main Levels, diff (--only), errors / load into active slot, dummy-clock audible toggle (daemon ConsoleHost + placeholder console: ch 1 POST differs by 1.9 dB A vs B, back at A's level within 4 blocks). Swift: 28 tests pass (`swift test`).
  End-to-end (scratchpad, own state dir, --dummy-clock --osc-port 0 --no-midi): ab load a/b, ab a, toggle (39 values changed), diff, save b -> identical to riversxsam.scn, status.json ab block OK.
  make check: passes (exit 0). Under machine load (loadavg 40+, other agents) x32-engine tests/deadline.rs and x32-sim audio:: timing tests failed once; they pass alone and in the final make check run (not X052 code).
  `make app` not run in full (smoke.sh/app bundle not needed for review; per README no GUI launches): `cd apps/X32SimMenu && swift build && swift test` pass.
  OSC trigger: not done (X32-Edit cannot send arbitrary OSC; reusing a console user button would hijack a real function). Documented in docs/user/ab-compare.md.
  Human check: (1) `make app`, start x32-sim from the menu with REAPER playing the Rivers multitrack; A/B row: Load rivers-reaper.scn into A, riversxsam.scn into B, Toggle: mix switches with no clicks; move a fader in X32-Edit on B, toggle A and back: the move is kept. (2) Save B as Scene…, open the file in X32-Edit offline (File > Load Scene) and on the real console: loads without errors, values as heard.
  Proposed follow-ups: (1) persist slots across daemon restarts (state-dir ab/A.scn, B.scn); (2) `--ab-a/--ab-b` start flags; (3) per-slot "edited since load/save" flag in status (ChangeCounter while active); (4) optional OSC/MIDI trigger (e.g. a simulator-only `/-sim/ab` address or a MIDI note on the X32 Simulator MIDI port).

- 2026-11-01 coordinator: merged. make check post-merge: only fx harness CPU-budget flake (ulc_generic) at load avg 48 -> X064. Follow-ups: persist slots, --ab-a/--ab-b, edited flag, MIDI toggle.
