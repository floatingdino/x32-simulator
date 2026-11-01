---
id: X055
title: DAW sync: scene/snippet recall via OSC/MIDI
stage: S5
status: done
owner: agent-X055
depends: [X015]
branch: task/X055
---

## Goal
Recall scenes/snippets from REAPER markers via OSC or MIDI program change, as the console supports.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Loopback test (OSC `/-action/goscene` ,i/,s over UDP loopback; CoreMIDI loopback `#[ignore]`, passes locally)
- [x] X32 MIDI implementation researched and cited (docs/research/midi.md)
- [x] CoreMIDI virtual destination "X32 Simulator MIDI" (macOS; error/no-op elsewhere) feeding the X015 recall path,
      gated by `/-prefs/remote/ioenable` / `enable`
- [x] REAPER recipe: docs/user/daw-sync.md (MIDI program changes/CC and OSC marker alternative)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X055: started in worktree .claude/worktrees/x055 (branch task/X055). Plan: research X32 MIDI
  implementation (docs/research/midi.md), apps/x32-sim/src/midi.rs (parser, /-prefs/remote/ioenable gating, mapping
  to the X015 library recall + CC fader/mute/pan), CoreMIDI virtual destination on macOS, docs/user/daw-sync.md.
- 2026-11-01 agent-X055: done, status review (branch task/X055, main merged at f5172a9).
  - Research (docs/research/midi.md): Behringer "X32 MIDI Implementation (06 May 2014)" permanent assignments:
    PC ch1 = scene, ch2 = snippet, ch3-6 = cue (ch3 0-127, ch4 128-255, ...), CC ch1 0-79 = faders (95 = 0 dB),
    ch2 0-79 = mutes, ch2 80-85 = mute groups, pan CC 0-79 (doc's RX table says ch2, TX table ch3: ch3 used).
    `/-prefs/remote/ioenable` bit layout RE'd from X32-Edit 4.4.1 (`midiIO[k] = ioenable>>k & 1`, MidiSetup
    layout): 0 MIDI In/Out, 1 Card MIDI, 2 unknown, 3/4 PC rx/tx, 5/6 fader CC rx/tx, 7/8 mute CC rx/tx,
    9/10 pan CC rx/tx, 11 OSC sysex, 12/13 X-Touch MIDI/Ethernet. Power-on = all off (as the console).
  - Code: apps/x32-sim/src/midi.rs (new): MIDI byte parser (running status, realtime, SysEx), `IoEnable`/`Prefs`
    gating, `map` -> `Action`, `Remote` applying through `ShowLibrary::recall_scene|recall_snippet|go_cue`
    and the store (ORIGIN_LOCAL, so /xremote clients follow); CoreMIDI FFI (no new deps) creating the virtual
    destination; worker thread applies bytes off CoreMIDI's thread; set-up runs on a background thread so it
    never delays OSC/audio start (first version did it inline and meters_loopback flaked once).
    apps/x32-sim/src/main.rs: +3 lines (`mod midi;`, `midi::start_daemon(&console)`, drop before console.stop).
    docs/research/protocol.md: one pointer line. docs/user/daw-sync.md (new).
  - Choices (documented): scene/snippet program 0-99 = slot 00-99; cue position = (ch-3)*128 + program; CC n =
    strip n in /-stat/solosw order (ch, auxin, fxrtn, bus, mtx, LR, M/C, DCA); fader piecewise linear with
    95 = 0.75 exactly; mute/mute group value >= 64 = on; pan 1-127 -> 0..1; virtual port counts as either
    MIDI port; CCs ignored while /-prefs/remote/enable is ON (table is "REMOTE OFF"); confirm_sceneload not
    consulted (no surface, as OSC recalls).
  - OSC alternative needs no proto change: `/-action/goscene ,s "3"` already works (set_token), so REAPER's
    `LAST_MARKER_NUMBER s/-action/goscene` pattern recalls scene = marker number.
  - Tests: `make check` passes (macOS). `cargo clippy --workspace --all-targets --target
    x86_64-unknown-linux-gnu|x86_64-pc-windows-msvc -D warnings` clean. `cargo test -p x32-sim midi` (9 tests:
    parser, mapping, gating, scene/cue/CC apply on a temp-state-dir console, worker, OSC goscene ,i/,s on an
    ephemeral port). `cargo test -p x32-sim coremidi_loopback -- --ignored` passes on this Mac.
  - Human check (REAPER, ~10 min; not done, no GUI apps launched): start `x32-sim`; in X32-Edit Setup > Remote
    tick MIDI In/Out + Program change/Fader pos CC/Ch mute CC (receive column) (or OSC
    `/-prefs/remote/ioenable ,i 681`); save scenes 00 and 01 with different ch 1 faders. In REAPER enable MIDI
    output "X32 Simulator MIDI", route a MIDI track's hardware output to it, add PC ch1 program 0 at 0 s and
    program 1 at 8 s plus a CC1 (ch1 CC0) ramp; play: X32-Edit should show the scene changes and the ch 1 fader
    following. Then try the OSC pattern from docs/user/daw-sync.md section 4 (marker IDs 0/1). Record whether
    REAPER's MIDI chase resends PCs when starting mid-song and whether `LAST_MARKER_NUMBER` exists.
  - Proposed follow-ups: MIDI transmit (per-scene/cue MIDI event on recall from `/-show/showfile/cue/N`
    miditype/chan/para, CC feedback) via a CoreMIDI virtual source; `--no-midi` flag and a `midi` block in
    status.json; DAW remote modes (MC/HUI/raw CC); verify open questions (ioenable bit 2, CC with Remote ON,
    fader curve) on a real console.
- 2026-11-01 coordinator: merged (make check passes). REAPER check -> HUMAN-ACTIONS #9; transmit/remote modes -> X057.
