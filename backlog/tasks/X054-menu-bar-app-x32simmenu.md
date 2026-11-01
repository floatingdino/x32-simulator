---
id: X054
title: Menu-bar app (X32SimMenu)
stage: S5
status: done
owner: agent-X054
depends: [X022, X024]
branch: task/X054
---

## Goal
Port WingSimMenu: start/stop, status, host output routing, scenes, A/B, diff.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Swift tests + smoke test (`make app`: 25 Swift tests pass, headless smoke ok; `make check` passes)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): daemon has no status.json/control socket yet: fork from wing apps/wing-sim.
- 2026-11-01 coordinator (from X022): drive the daemon via control.sock (ping/status/devices/reload-hostio/hostio-off/quit), write <state-dir>/hostio.toml; status schema fixtures/control/status.json.
- 2026-11-01 coordinator (from X012): show status.json osc.addr and osc.xremote_clients.
- 2026-11-01 coordinator (from X053): integrate x32-diff (apps/x32-diff lib) into the menu app; follow-ups: strip filter, markdown output, attribute /config/routing changes to channels.
- 2026-11-01 coordinator (from X025): menu toggle for virtual soundcheck (control 'soundcheck [on|off]', status.json virtual_soundcheck + routing block); persist the setting across restarts.
- 2026-11-01 coordinator (from X015/X025): persist virtual soundcheck setting in state dir with a three-way flag; show name/position in status.json.
- 2026-11-01 agent-X054: start. Plan: fork wing apps/WingSimMenu @ 957b406 -> apps/X32SimMenu (X32SimCore lib +
  X32SimMenu app, Swift tests, build.sh, headless smoke.sh, `make app`). Daemon side (small): status.json `show`
  (name, mode, position, item) + `scene_file`; virtual soundcheck three-way flag (`--virtual-soundcheck` /
  `--no-virtual-soundcheck` / unset = `<state-dir>/virtual-soundcheck` file, default on), `soundcheck on|off`
  persists it.
- 2026-11-01 agent-X054: done, `status: review` (branch task/X054, main merged in after X055; one conflict in
  apps/x32-sim/src/main.rs next to X055's `midi::start_daemon`, resolved keeping both).
  **App** `apps/X32SimMenu` (forked from wing WingSimMenu @ 957b406): SwiftPM package, `X32SimCore` (UI-free,
  tested) + `X32SimMenu` (SwiftUI MenuBarExtra, main-actor default isolation). Features: start/stop x32-sim
  (bundled `Contents/Resources/bin`, `$X32SIM_BIN_DIR`, `<repo>/target/release`, then `$PATH` + homebrew/cargo
  dirs; stale-build warning), log in `<state-dir>/x32-sim.log`; status grid (OSC addr + X32-Edit `/xremote`
  clients, driver attached + rate, load/peak, xruns, bridges, routing switch); scene file shown + "Open Scene"
  (stopped: used at next start; running: `quit`, wait, restart with `--scene` since the daemon has no scene-file
  load command; flags of an externally started daemon are not kept, the message says so); show line from
  status.json `show` (`Rivers: scene 003 "Verse"`); virtual soundcheck toggle (running: `soundcheck on|off`,
  daemon persists; stopped: writes `<state-dir>/virtual-soundcheck`); Host Output Routing window (X32 taps
  local/aux/card/aes50a/aes50b/p16 + cr/phones L/R, device list from the daemon's `devices` reply while running,
  CoreAudio otherwise, "X32 Simulator" excluded; writes `<state-dir>/hostio.toml` + `reload-hostio`; "Outputs
  Off" = `hostio-off`); Compare Scenes window (`x32-diff A B [--only ...]`, A defaults to the start scene, B to
  the autosaved `state.scn` "Current State"; exit 0/1 = same/different, report text + Copy); Quit.
  **Daemon** (small): status.json `scene_file`, `show {name, mode, position, item}` (`ShowLibrary::report`),
  `audio.xruns` (driver segment `from_daemon` underruns + `to_daemon` overruns; 0 in dummy mode); virtual
  soundcheck three-way flag (`Args::soundcheck: Option<bool>`: `--virtual-soundcheck` / `--no-virtual-soundcheck`
  force it for that run, unset = `<state-dir>/virtual-soundcheck` (`on`/`off`), else on); the `soundcheck on|off`
  command writes the file (atomic). Fixture `fixtures/control/status.json` gained scene_file, osc, xruns, show
  (checked by the Rust serializer test and decoded by the Swift tests). `fixtures/hostio/x32simmenu.toml`:
  exactly what the Swift writer produces, parsed by the new Rust test `x32_hostio::config::tests::
  parses_x32simmenu_output`.
  Also: `audio::tests::driver_rivers_soundcheck_mix_reaches_host_output` was flaky under machine load (load
  average ~20 from parallel agents; failed 1 in 5 runs with the xruns change reverted, so not caused by it: bridge not Running after a fixed 1.5 s); it now
  waits until every bridge runs (max 8 s).
  **Files**: apps/X32SimMenu/** (Package.swift, Info.plist.in, build.sh, smoke.sh, Sources/X32SimCore/*,
  Sources/X32SimMenu/*, Tests/X32SimCoreTests/X32SimCoreTests.swift), Makefile (`app`), apps/x32-sim/src/
  {control.rs, main.rs, library.rs, audio.rs}, apps/x32-sim/tests/soundcheck_daemon.rs, crates/x32-hostio/src/
  config.rs (test), fixtures/control/status.json, fixtures/hostio/x32simmenu.toml.
  **Test**: `make app` (release x32-sim + x32-diff, build.sh -> apps/X32SimMenu/build/X32SimMenu.app, `swift
  test` 25 tests incl. the real x32-diff on fixtures, smoke.sh) and `make check`: both pass. The smoke test is
  headless: `--smoke-test` returns before NSApplication starts (no menu-bar item, no window), with a private
  `X32SIM_STATE_DIR`, and checks no daemon was started. No GUI was launched on the desktop.
  **Human check (~10 min)**: 1. `make app`, then `open apps/X32SimMenu/build/X32SimMenu.app` (from the worktree
  or after merge): a slider icon appears in the menu bar. 2. Start x32-sim: header turns green, status shows
  OSC 0.0.0.0:10023, X32-Edit clients 0 (connect X32-Edit: 1), Audio "driver attached, 48000 Hz" once a DAW runs
  IO on "X32 Simulator", load %, xruns 0. 3. Toggle virtual soundcheck off: `x32-sim --ctl soundcheck` says off,
  `~/Library/Application Support/X32Simulator/virtual-soundcheck` = off; Stop + Start: still off. 4. Open Scene
  (restart) -> fixtures/Rivers.scn: daemon restarts, "Scene file: Rivers.scn"; save/recall a scene in X32-Edit:
  the Show line names it. 5. Host Output Routing: device list shows your interfaces (not "X32 Simulator"); add
  `local 15/16 -> default 1/2`, Apply & Reload: audio on the default output, `hostio.toml` written. 6. Compare
  Scenes: A = Rivers.scn, B = Current State, Compare: a report (at least the scene name), Copy works. 7. Quit.
  Report anything that looks wrong (layout, wording) as follow-ups.
  **Proposed follow-ups**: a `scene-load <file.scn>` control command (load without restart, keeps flags);
  routes joining taps with `+` are not editable in the routing window (the file then shows an error and the
  default config); diff window: strip filter / markdown output (X053 follow-ups) once x32-diff has them;
  `make dist` packaging of the app (X32SIM_REPO_ROOT="" in build.sh); show list / show-load from the menu.
- 2026-11-01 coordinator: merged (make check passes).
