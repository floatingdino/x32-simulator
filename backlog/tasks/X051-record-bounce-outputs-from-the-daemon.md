---
id: X051
title: Record/bounce outputs from the daemon
stage: S5
status: done
owner: agent-X051
depends: [X03C]
branch: task/X051
---

## Goal
Record any outputs to WAV from the daemon (like X32 USB stick recorder) without RT impact.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Recording test: bit-exact recording vs live ports (library) and vs the live card outputs in dummy-clock
  mode (daemon binary); X32-Edit /-stat/tape flow over OSC; overrun accounting; zero RT allocation
- [x] `record start|stop|pause|resume|status` control command, status.json `record` block (fixture + Swift)
- [x] USB recorder emulation (/-stat/tape, /-stat/urec) recording /outputs/rec to the state dir
- [x] Menu app Record section; docs/user/recording.md

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X051: started in .claude/worktrees/x051 (branch task/X051). Plan: RT capture in x32-engine
  `record.rs` (RecordFeed in the LevelBank, per-tap SPSC rings, captured in `Console::end_cycle`), tap syntax
  + WAV I/O moved from x32-render into the x32-sim library (re-exported by x32-render), `x32_sim::record`
  (Recorder, writer thread, USB recorder emulation), control command `record`, status.json `record` block,
  menu app Record button, docs/user/recording.md.
- 2026-11-01 coordinator (X065): /config/tape autoplay is inert (no USB file player); X051 should apply OutputRouter::REC_GAIN on its rec tap (already in engine).
- 2026-11-01 agent-X051: done, merged main (X056 loudness, X065), `make check` passes, Swift tests pass (34),
  clippy for x86_64-unknown-linux-gnu clean.
  Design: RT capture `crates/x32-engine/src/record.rs` (RecordFeed in the LevelBank, 2 slots: control + USB;
  per-recording RecordTap with a preallocated SPSC ring of interleaved f32 bits, 4 s; captured in
  `Console::end_cycle`, one relaxed load when idle; full ring drops whole blocks and counts them; `remove`
  nulls the slot and waits on a SeqCst `busy` guard so the RT side never frees). Control side
  `apps/x32-sim/src/record.rs` (+ `record/tests.rs`): Recorder (writer thread every 20 ms, header patched every
  2 s, s24 default / f32, RF64 via the wav writer), UsbRecorder (polls /-stat/tape/state + /-stat/urec/state
  every 50 ms, writes etime/rtime/path/title, usbmounted 1, resets to STOP at start, playback -> STOP).
  `/config/tape` gain: already applied by the engine on OUT_REC (X065 REC_GAIN), so the `rec` tap records it.
  Tap syntax (`taps.rs`, + `rec`, `aes`) and WAV I/O (`wav.rs`, + `flush_header`) moved from apps/x32-render into
  the x32-sim library; x32-render re-exports them (`pub use x32_sim::{taps, wav}`), X056's loudness.rs now
  uses `x32_sim::wav` instead of a #[path] include.
  Files: crates/x32-engine/src/{record.rs,meters.rs,console.rs,lib.rs}, crates/x32-engine/tests/alloc_record.rs,
  crates/x32-engine/benches/record.rs (+Cargo.toml; ~1.7 us per 32-lane block), apps/x32-sim/src/{record.rs,
  record/tests.rs,taps.rs,wav.rs,lib.rs,control.rs,main.rs,loudness.rs}, apps/x32-sim/tests/record_daemon.rs,
  apps/x32-render/src/lib.rs, fixtures/control/status.json, apps/X32SimMenu (X32SimCore/Recording.swift,
  DaemonStatus.swift, AppModel.swift, MenuContentView.swift, tests), docs/user/recording.md,
  docs/research/protocol.md (§9 recorder note).
  Test: `make check`; focused: `cargo test -p x32-sim --lib record`, `cargo test -p x32-sim --test
  record_daemon`, `cargo test -p x32-engine --test alloc_record`; `cd apps/X32SimMenu && swift test`.
  Human check (not done, no GUI allowed): with the daemon running, open X32-Edit's Recorder panel, press
  Record / Pause / Stop; confirm the clock runs and `<state-dir>/recordings/usb/R_*.wav` appears. Which leaf the
  panel's buttons set (/-stat/tape/state assumed) is inferred, not captured live.
  Proposed follow-ups: capture X32-Edit's Recorder button traffic to confirm the /-stat/tape protocol; real
  `rtime` from free disk space; USB player (playback) emulation into aux in 7/8.
- 2026-11-01 agent-X051: merged main again (X063 packaging): kept both sides in apps/x32-render/src/lib.rs
  (`mod@render` link + X051 re-export docs), control.rs / main.rs (`scene-load` and `record` commands side by
  side; `recorder: None` in X063's scene-load test Daemon); escaped the `\[L\]` markers in record.rs for
  `make doc`; added the Recording row to docs/user/index.md. `make check`, `make doc` and `swift test` (35)
  pass. Status stays review.
- 2026-11-01 coordinator: merged (make check passes).
