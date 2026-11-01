---
id: X020
title: HAL driver: X32 Simulator 32x32
stage: S2
status: done
owner: agent-X020
depends: [X001]
branch: task/X020
---

## Goal
Fork the Wing libASPL HAL plugin as 'X32 Simulator' (own bundle id, UID, shm name), 32 in/32 out at 44.1/48k, coexisting with the Wing Simulator driver. Build script, install/uninstall/verify scripts (install requires sudo: human action).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] driver builds; probe tool passes against the installed driver (after human install)
- [ ] Both Wing and X32 devices visible simultaneously

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: from X001 — add driver/include/x32_shm.h + driver/tools/x32_shm_selftest.cpp matching crates/x32-shm (name /x32sim.audio.v1, magic 'X32S' 0x5332_3358, 32x32); this enables the currently-skipped x32-shm tests layout.rs and cpp_selftest.rs.
- 2026-11-01 agent-X020: started in worktree .claude/worktrees/x020 (branch task/X020). Forked wing-simulator driver/ @ 957b406 (mechanical rename + 32 ch, magic 'X32S', Card In/Out names, new factory UUID 61BD454A-4E34-4C41-934D-02AA555E1BB5, bundle com.x32sim.driver). driver/build.sh --test: 3/3 ctest pass; cargo test -p x32-shm: layout + cpp_selftest now run and pass. Removed the X020 skip guards from x32-shm tests. Next: docs/research/driver.md, make check.
- 2026-11-01 agent-X020: ready for review (install pending, human action).
  - Files: driver/{CMakeLists.txt,Info.plist.in,build.sh,install.sh,uninstall.sh,verify.sh},
    driver/include/x32_shm.h, driver/src/{Driver.cpp,ShmLink.cpp,ShmLink.hpp,Config.cpp,Config.hpp},
    driver/tools/{x32_shm_client,x32_shm_selftest,x32_driver_smoketest,x32_hal_probe}.cpp,
    docs/research/driver.md (X32 version), crates/x32-shm/tests/{layout,cpp_selftest}.rs (skip guards removed:
    a missing header now fails instead of skipping), crates/x32-shm/src/lib.rs (doc).
  - Identity (all distinct from Wing so both coexist): bundle X32Simulator.driver, id com.x32sim.driver,
    factory UUID 61BD454A-4E34-4C41-934D-02AA555E1BB5, entry X32SimulatorEntryPoint, device "X32 Simulator",
    UIDs X32Simulator_Device_UID / X32Simulator_Model_UID, shm /x32sim.audio.v1 (magic 0x53323358 'X32S', v2,
    32 ch, ~2 MiB), prefs /Library/Preferences/Audio/com.x32sim.driver.plist. 32 in / 32 out, 44.1k/48k,
    names Card In 1..32 (DAW output) / Card Out 1..32 (DAW input). libASPL v3.1.2 via FetchContent, as Wing.
  - How to test: `driver/build.sh --test` (ctest: shm_selftest, driver_smoketest, driver_smoketest_delay);
    `cargo test -p x32-shm` (c_header_matches_rust_layout, cpp_selftest); `make check`.
  - Results: build OK (universal x86_64+arm64, ad-hoc signed, codesign verify OK); ctest 3/3 passed;
    x32-shm layout test ok, cpp_selftest ALL PASSED (0 failures); `make check` exit 0.
  - HUMAN install (needs sudo; not run by the agent):
    1. Quit REAPER (and other audio apps; coreaudiod restarts).
    2. `cd /Users/sam/code/x32-simulator/.claude/worktrees/x020` (or repo root after merge)
    3. `driver/build.sh && sudo driver/install.sh`
    4. `driver/verify.sh`   (no sudo; terminal needs Microphone permission; exit status = failed steps)
    5. Coexistence: `system_profiler SPAudioDataType | grep -E "Wing Simulator|X32 Simulator"` lists both;
       `driver/build/x32_hal_probe --info` shows 32x32.
    Uninstall: `sudo driver/uninstall.sh`.
  - Proposed follow-ups: none blocking. Acceptance items 'probe passes against installed driver' and
    'both devices visible' await the human install above.
- 2026-11-01 coordinator: merged to main (make check passes). Install verification tracked as docs/HUMAN-ACTIONS.md #2; X024 must confirm the installed probe passes.
