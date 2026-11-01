---
id: X057
title: MIDI transmit + DAW remote modes (Mackie/HUI/CC)
stage: S5
status: done
owner: agent-X057
depends: [X055]
branch: task/X057
---

## Goal
Complete the X32 MIDI implementation started in X055 (docs/research/midi.md): MIDI transmit (scene/cue MIDI events on
recall, fader/mute/pan CC feedback per /-prefs/remote/ioenable tx bits), the console's DAW remote modes (Mackie
Control, HUI, raw CC per /-prefs/remote), `--no-midi` flag and a `midi` block in status.json.

## Acceptance criteria
- [x] Transmit unit tests + CoreMIDI loopback (#[ignore] if needs live MIDI)
- [x] Remote modes documented and tested at message level
- [x] `make check` passes

## Log
- 2026-11-01 coordinator: created from X055 follow-ups.
- 2026-11-01 agent-X057: started in worktree .claude/worktrees/x057. Plan: midi/ module split (mod, feedback TX, daw remote surface, coremidi FFI with a virtual source), recall observer in ShowLibrary, --no-midi, status.json midi block, control command midi-remote.
- 2026-11-01 agent-X057: done, `status: review` on branch task/X057 (main merged at e973842).
  Research: Behringer "X32 MIDI Implementation" (06 May 2014) pages 1-4 extracted (TX table, scene TX
  events, REMOTE section with the raw-CC table and the MC/HUI layer functions); MCU tables (TouchMCU doc);
  HUI facts from forum reverse-engineering (no public spec); X32-Edit strings confirm the cue MIDI event
  ("MIDI Commands sent from mixer upon Cue recall", PC/CC/Note). All cited in docs/research/midi.md s.3.
  Files: apps/x32-sim/src/midi/{mod.rs (was midi.rs), feedback.rs, daw.rs, coremidi.rs};
  apps/x32-sim/src/library.rs (Recall + on_recall observer); apps/x32-sim/src/main.rs (--no-midi,
  Daemon.midi, midi-remote dispatch); apps/x32-sim/src/control.rs (DaemonStatus.midi optional,
  Command::MidiRemote); fixtures/control/status.json (+ midi block); apps/X32SimMenu (optional MidiReport/
  SurfaceReport mirror + test); docs/research/midi.md; docs/user/daw-sync.md.
  Behaviour: CoreMIDI virtual source + destination "X32 Simulator MIDI"; CC feedback polled every 10 ms per
  ioenable tx bit (no dump on enable, no echo of received values, off while remote ON); recall PCs (mirror of
  RX table) + cue MIDI event per PC tx bit, recalls caused by received PCs not sent; DAW remote MC/HUI/CC
  surface (input via `x32-sim --ctl "midi-remote ..."`, DAW feedback in status.json midi.surface, MC
  handshake + LCD, HUI ping + scribble strips). Out of scope listed in research s.3.3.
  Tests: `cargo test -p x32-sim midi` (20 incl. daw/feedback tables); `cargo test -p x32-sim --bin x32-sim
  coremidi_loopback -- --ignored` passes on this Mac (real CoreMIDI: PC in, CC feedback out on the source);
  `swift test` in apps/X32SimMenu passes (25); `make check` passes (one earlier run had the x32-engine
  deadline test fail under load average 14, passes on rerun; unrelated); clippy clean for
  x86_64-unknown-linux-gnu and x86_64-pc-windows-msvc.
  Human check (not done: no GUI apps): in REAPER add a Mackie Control Universal surface on "X32 Simulator
  MIDI" in/out, enable remote MC in X32-Edit, then `x32-sim --ctl "midi-remote fader 1 0.5"` should move
  track 1; REAPER fader moves should show in status.json midi.surface.faders.
  Proposed follow-ups: verify CC-feedback/recall-PC behaviour and HUI bank/record ports on a real console;
  menu-app UI for the midi block; ASSIGN section user MIDI commands; MC meters/V-Pots if a surface UI appears.
- 2026-11-01 coordinator: merged (make check passes; deadline.rs flake -> X064).
