# Actions needed from the human (coordinator-maintained)

Agents never run sudo. Items here unblock tasks.

| # | Action | Unblocks | Status |
|---|---|---|---|
| 1 | Allow agent permissions for /Users/sam/code/x32-simulator (cargo, make, git, python3, swift, cmake, unzip, otool, strings, WebSearch/WebFetch) in `.claude/settings.local.json`, or keep auto mode on. The coordinator is not allowed to edit permission settings itself. | unattended running | open |
| 2 | Quit REAPER/audio apps, then in /Users/sam/code/x32-simulator: `driver/build.sh && sudo driver/install.sh`, then `driver/verify.sh` (terminal needs Microphone permission) and paste the result. Coexists with Wing Simulator. | X024 | done 2026-11-01 (driver installed; verify.sh ALL PASSED, 30 s live probe clean) |
| 3 | Run docs/milestones/v0.1.md checklist (X32-Edit connect/sync/edit/meters/scene save-recall/restart) and docs/milestones/v0.2.md checklist (REAPER 32 tracks -> X32 Simulator -> Rivers mix on your default output, volume low). Report anything odd. Covers #8. | v0.1/v0.2 sign-off | open (ready now) |
| 4 | (optional, needs a real X32) Export factory libraries, save an initialised scene per model, reset EQs; drop files in fixtures/console-exports/ (firmware is encrypted, see docs/research/firmware.md) | X015 defaults, fidelity | open |
| 5 | ~5 min: follow docs/research/protocol.md §10.2 — run `python3 tools/protocol-probe/fake_x32.py`, connect X32-Edit to 127.0.0.1, do a Mixer->PC sync, quit; commit/paste the log. (Agents won't drive your desktop GUI.) | X012/X014 fidelity | open |
| 6 | Optional now, volume down: put `[[route]]`-style config from `crates/x32-hostio/hostio.example.toml` with `card/1-2 -> "default" 1/2` in a toml, run `cargo run --release -p x32-sim -- --dummy-clock --seconds 5 --hostio <toml>`; expect a 1 kHz tone at -20 dBFS on your default output | X022 live sign-off | open |
| 7 | When a real X32 is available: confirm routing [I] decodings in docs/research/routing.md (user patch values, AUX/TB 7/8, DCA OFF = muted, +M with mute groups/DCA), scene-safes group coverage, channel-preset flags scope byte, and diff console-saved .shw/.snp/.chn vs fixtures/formats (see X011/X016 logs) | X015 fidelity | deferred |
| 8 | ~3 min: `cargo run --release -p x32-sim -- --dummy-clock --seconds 600 --no-hostio --synthetic-meters --scene fixtures/Rivers.scn`, connect X32-Edit to 127.0.0.1: channel/LR meters, Meter pages 1-4, gate/dyn GR, RTA/Monitor/Recorder windows should move. Report anything that doesn't. | X013/X014 sign-off | merged into #3 |
| 9 | Optional: try DAW sync per docs/user/daw-sync.md (REAPER MIDI out to "X32 Simulator MIDI" program changes -> scene recall; OSC marker pattern). Note whether REAPER chases program changes mid-song. | X055 sign-off | open |
| 10 | ~10 min: `make app`, open apps/X32SimMenu/build/X32SimMenu.app; check start/status, soundcheck toggle survives restart, open scene, routing window apply, Compare Scenes, quit (steps in backlog/tasks/X054 Log) | X054 sign-off | open |
| 11 | Which scene goes with the multitrack `fixtures/2025-10-13 (GRACE:ELLY)/` (32 tracks, ~85 min, REAPER .RPP)? If it's not Rivers.scn, please drop that show's .scn into fixtures/ | X03C/X050 real-world testing | open |
