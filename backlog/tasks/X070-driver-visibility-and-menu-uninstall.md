---
id: X070
title: Hide the audio device while x32-sim is not running; Uninstall in the menu
stage: S6
status: review
owner: claude
depends: []
branch: task/X070
---

**Goal**: The "X32 Simulator" HAL device is only listed while the engine (x32-sim) runs, and the menu-bar app
can uninstall the driver, tools and itself.

**Context**: User request (2026-12-04); same change as made in wing-simulator. The driver sees the daemon only
through the shm heartbeat, so visibility follows x32-sim, not the menu app.

**Acceptance criteria**
- No daemon heartbeat: the plug-in's device list is empty; a fresh heartbeat publishes the device within one
  250 ms poll; it is withdrawn after the heartbeat has been dead for 3 s (a shorter outage keeps it).
- Plist key `AlwaysVisible` restores the always-present loopback device.
- Menu > Uninstall…: confirmation, stops x32-sim, removes the driver behind the macOS administrator prompt,
  deletes `~/.local/bin/x32-{sim,render,diff}`, moves the app to the Trash, quits. State folder kept. A
  development build only offers the driver.

**Log**
- 2026-12-04: Implemented. Files: driver/src/{Driver,Config}.cpp, Config.hpp, driver/tools/x32_driver_smoketest.cpp
  (`--visibility`), driver/CMakeLists.txt (ctest `driver_smoketest_visibility`), driver/verify.sh (V1-V3 visibility
  steps by default; loopback steps 3/4/8 need AlwaysVisible), apps/X32SimMenu (X32SimCore/Uninstaller.swift,
  AppModel.uninstall, menu button, UninstallTests), docs/user/getting-started.md, docs/research/driver.md.
  Test: `driver/build.sh --test`, `make app`, `make check`.
- Not verified (needs root / a human): the installed driver inside coreaudiod (`sudo driver/install.sh`, then
  `driver/verify.sh` with and without AlwaysVisible), in particular a DAW holding the device open when x32-sim
  stops; and a real Uninstall… run from an installed copy.
