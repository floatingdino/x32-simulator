---
id: X057
title: MIDI transmit + DAW remote modes (Mackie/HUI/CC)
stage: S5
status: todo
owner: -
depends: [X055]
branch: -
---

## Goal
Complete the X32 MIDI implementation started in X055 (docs/research/midi.md): MIDI transmit (scene/cue MIDI events on
recall, fader/mute/pan CC feedback per /-prefs/remote/ioenable tx bits), the console's DAW remote modes (Mackie
Control, HUI, raw CC per /-prefs/remote), `--no-midi` flag and a `midi` block in status.json.

## Acceptance criteria
- [ ] Transmit unit tests + CoreMIDI loopback (#[ignore] if needs live MIDI)
- [ ] Remote modes documented and tested at message level
- [ ] `make check` passes

## Log
- 2026-11-01 coordinator: created from X055 follow-ups.
