---
id: X022
title: Host output bridge + routing config
stage: S2
status: done
owner: agent-X022
depends: [X001, X021]
branch: task/X022
---

## Goal
x32-hostio: map any X32 output (local out 1-16, aux out 1-6, card out 1-32, AES50 A/B 1-48, P16 1-16, CR/phones) to any channel of any host CoreAudio device with drift compensation; config file + control socket.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Drift simulation tests pass
- [ ] Live test: card out 31/32 audible on a host device

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: from X001 — x32-hostio tap set is still Wing's (mon, main 1-4, bus, mtx 1-8, local_out); replace with X32 outputs. Also fix rustdoc link to private REBALANCE_CYCLES in x32-engine sched docs.
- 2026-11-01 agent-X022: started on task/X022 (worktree .claude/worktrees/x022). Plan: X32 tap set in config.rs, router.rs (tap->port resolve, RT feed set with lock-free hot swap), daemon wiring (--hostio, control.sock, status.json forked from wing-sim T064), rustdoc fix.
- 2026-11-01 agent-X022: committed x32-hostio part: config.rs X32 taps (local/aux/card/aes50a/aes50b/p16/cr/phones), router.rs (resolve, Feed/FeedSet, RouterControl/HostRouter mailbox), tests/router_alloc.rs, device enumeration test + env-gated ignored live test, sched.rs rustdoc fix. Next: apps/x32-sim wiring (hostio.rs, control.rs, status.json).
- 2026-11-01 agent-X022: done, status review (branch task/X022, merges cleanly with main @ 8ab67f5).
  - x32-hostio: `config.rs` Wing taps replaced by the X32 outputs: `local/1-16`, `aux/1-6`, `card/1-32`,
    `aes50a/1-48`, `aes50b/1-48`, `p16/1-16`, stereo `cr` and `phones` (`.L`/`.R`); aliases (`usb_out`, `mon`,
    ...), bare kind = all lanes, `+` joins taps (`card/32+local/1`), legacy `card 31/32`; `Route` Display
    round-trips. `hostio.example.toml`: `card/31-32 -> "default" 1/2`. New `router.rs`: `resolve(&Topology,
    TapChannel) -> Option<Port>` (card/local/aux from X021's output patch node; AES50 A/B, P16, CR, phones ->
    None = silence until the engine produces them), `Feed`/`FeedSet`, `router()` -> `RouterControl` (control)
    + `HostRouter` (RT: `poll`, `push_block`, `end_burst`). Hot reconfig = build a whole new FeedSet on the
    control thread, two-pointer mailbox (pending/retired); the RT side only swaps Box pointers and never
    frees (waits if the retired slot is still occupied). `tests/router_alloc.rs`: 200 live reconfigs while
    an engine thread pushes, 0 allocations/frees on the RT thread (counter verified to catch an alloc).
    CoreAudio: `enumerates_output_devices_when_present` (skips with no output device; read-only), and
    `live_device_runs_bridge_on_silence` `#[ignore]` + gated on env `X32_HOSTIO_LIVE_DEVICE` (so
    `make check-full --include-ignored` never opens a device; plays silence only). Not run by me.
  - x32-engine: sched.rs rustdoc link to private REBALANCE_CYCLES -> plain code span.
  - apps/x32-sim: `hostio.rs` (`HostIoSetting`, `HostIo`: attach per audio session, `set` = live reconfig
    without restarting the session, old device outputs dropped on the control thread once the RT thread
    adopted the new generation, `DeviceFactory` test seam, `BridgeReport`, `devices_json`); `control.rs`
    forked from wing-sim T064 (status.json + control.sock; commands ping, status, devices,
    reload-hostio [path], hostio-off, quit; `default_state_dir` = ~/Library/Application Support/X32Simulator);
    `audio.rs` run_driver -> `DriverService::poll` step function, dummy mode -> `DummyService`, both feed the
    router (driver: after each block's commit; stamp once per burst); `main.rs` flags `--hostio PATH`,
    `--no-hostio`, `--state-dir DIR`, `--no-control`, `--ctl "<cmd>"` (client); without flags
    `<state-dir>/hostio.toml` is used if present, else host outputs are off (no surprise audio).
    `fixtures/control/status.json` = schema fixture for X054 (test keeps it in sync).
  - Tests: `make check` passes (27 s); `cargo clippy --target x86_64-unknown-linux-gnu|x86_64-pc-windows-msvc
    --workspace --all-targets -D warnings` clean; `RUSTDOCFLAGS=-D warnings cargo doc -p x32-hostio -p x32-sim`
    clean; release `--include-ignored` for x32-hostio/x32-sim passes (drift: 11 tests incl. 1 h +-200 ppm).
    New: config parse tests (every tap, aliases, round-trip, rejects, TOML grouping/double mapping), router
    resolve/feed/hot-swap, alloc test, daemon `dummy_clock_feeds_host_bridges` (tone reaches a simulated
    device, cr silent), `driver_session_reconfigures_host_outputs_live` (DriverSim + simulated devices: live
    switch A -> B, session not restarted, RT adopted gen 1, old output stopped), control parse/socket/
    fixture, `control_commands_drive_hostio`. Smoke: dummy daemon in a temp state dir driven via `--ctl`
    (ping, reload-hostio to a nonexistent device, status JSON, devices, hostio-off, bogus) OK; socket
    removed and final status `running:false` on exit. Gotcha: Unix socket paths are limited to ~104 bytes
    (long --state-dir fails with "path must be shorter than SUN_LEN"; the control socket is then off).
  - Manual live test (human; turn the volume down first):
    1. No driver needed: `printf "[[route]]\nmap = 'card/1-2 -> \"Scarlett 2i4 USB\" 1/2'\n" > /tmp/h.toml`;
       `cargo run --release -p x32-sim -- --dummy-clock --seconds 5 --hostio /tmp/h.toml` -> 1 kHz tone at
       -20 dBFS on Scarlett outs 1/2; while it runs `target/release/x32-sim --ctl status` shows the bridge
       `Running`.
    2. Acceptance (needs the X001 driver): `map = 'card/31-32 -> "Scarlett 2i4 USB" 1/2'`, run `x32-sim
       --hostio /tmp/h.toml`, play a REAPER track to "X32 Simulator" outputs 31/32 -> audible on the Scarlett.
       Edit the file to `-> "default" 1/2`, run `x32-sim --ctl reload-hostio`: audio moves without the
       session restarting (log has no "rebuilding"). Status line every 10 s shows fill/latency/corr ppm.
    3. Silence-only device check: `X32_HOSTIO_LIVE_DEVICE="Scarlett 2i4 USB" cargo test -p x32-hostio --lib
       live_ -- --ignored --nocapture`.
  - Proposed follow-ups: (1) X023/monitor: produce AES50 A/B, P16 and CR/phones ports, then extend
    `router::resolve` (one match arm each); (2) reuse an unchanged device's bridge across a reload instead of
    re-priming every device (now every reload gives a short re-prime gap on all devices); (3) the menu app
    (X054) writes `<state-dir>/hostio.toml` and calls `reload-hostio`, `devices` gives the device list;
    (4) pre-existing x32-engine rustdoc errors under `-D warnings` (params `telemetry`, strip `stereo_tap`,
    swap `Mailbox`); (5) optional default route (e.g. `cr -> "default"`) once the monitor section exists.
- 2026-11-01 coordinator: merged. Live audible check tracked as HUMAN-ACTIONS #6 and in X024.
