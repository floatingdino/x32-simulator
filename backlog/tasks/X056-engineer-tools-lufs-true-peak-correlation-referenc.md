---
id: X056
title: Engineer tools: LUFS/true-peak, correlation, reference A/B
stage: S5
status: done
owner: agent-X056
depends: [X03C]
branch: task/X056
---

## Goal
Main-bus loudness (LUFS-I/S/M), true peak, phase correlation exposed via status/menu app; reference track A/B on CR out.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Meter accuracy tests vs EBU test signals

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X056: started in worktree .claude/worktrees/x056 (branch task/X056). Plan: x32-engine
  `loudness` (stereo capture ring of a selectable tap, fed from PortMeters like the RTA; off-RT analyser over
  x32-dsp LoudnessMeter/TruePeakMeter/CorrelationMeter), x32-hostio `reference` (in-memory clip deck whose RT
  player replaces only the cr/phones lanes in HostRouter), daemon glue (`loudness`, `reference` commands,
  status `loudness` block, analysis thread), menu app readout, docs/user/loudness.md.
- 2026-11-01 agent-X056: done, status review. Files:
  - crates/x32-engine/src/loudness.rs (new): `LoudnessTap` (main | mc | mon | bus N | bus N-N+1 | mtx N | mtx
    N-N+1, post fader), `LoudnessFeed` (lock-free stereo ring, 65536 frames/side), `LoudnessPorts` (RT capture),
    `LoudnessAnalyser` (x32-dsp LUFS M/S/I, LRA, TP max + last-second TP, PLR, correlation; reset; resets on
    tap/rate change), `programme_loudness`. Shared edits: meters.rs (`LevelBank::loudness`, capture in
    `PortMeters::capture`), console.rs (feed sample rate), lib.rs.
  - crates/x32-hostio/src/reference.rs (new): `Clip` (+ offline polyphase `resampled`), `ReferenceControl` /
    `ReferenceDeck` / `ReferencePlayer` (clip pointer + generation/ack, so the RT side never frees; free-running
    loop; one-block crossfade and gain ramp; linear interpolation bridges a rate mismatch). router.rs: `Feed`
    marks cr/phones lanes, `HostRouter::set_reference`, and `push_block` swaps only those lanes. tests/reference.rs,
    benches/reference.rs (~140 ns per 64-frame block).
  - apps/x32-sim/src/loudness.rs (new): `Engineer` (x32-loudness analysis thread every 20 ms; background WAV decode
    through x32-render's wav.rs via #[path]; re-conversion after a session rate change; gain = trim + match
    (mix I - ref I) + /config/solo/level + dim). Commands `loudness [status|reset|source <tap>]` and `reference
    [status|load|unload|on|off|toggle|match on|off|trim <dB>|restart]`. control.rs (Command variants, optional
    `loudness` status field), main.rs (wiring, tick), hostio.rs (`HostIo::set_reference` -> a player per
    session), audio.rs (one dummy-clock test). fixtures/control/status.json gains a `loudness` block.
  - apps/X32SimMenu: X32SimCore/Loudness.swift (Codable mirrors, formatting, command lines),
    DaemonStatus.loudness (optional), LoudnessSection in the menu (I/S/TP/Corr, source menu, reset, reference
    switch, load/match/unload), Swift tests.
  - docs/user/loudness.md.
  Tests: EBU Tech 3341 cases 1/2 through the daemon path (card in -> ch hard L/R -> main LR post fader -> ring ->
  analyser: M/S/I within 0.1 LU, TP, PLR, correlation +1/-1); case 3 programme loudness; mono tap -3.01 LUFS;
  the reference replaces only cr/phones (real router + bridge; dummy-clock daemon session with fake devices);
  the loudness-match gain incl. trim / dim / -oo level; zero RT alloc/free while clips are swapped
  (tests/reference.rs) and in the metered console (existing alloc_console covers the capture); Swift tests (31)
  pass. Ran a live dummy-clock smoke test of the commands and the status block.
  `make check` after merging main: fmt and clippy clean. All tests pass except 20 x32-blocks FX generic-harness
  tests (fx_combo/delay/filtpitch/modulation/reverb/vintage, all at fx/harness.rs:574, the X041g click bound
  the coordinator flagged). This branch does not touch x32-blocks. Release tests incl. ignored for engine/hostio/
  sim/dsp pass.
  Human check: (1) run the daemon with the driver and play a multitrack; the menu Loudness row should read
  sensible I/S/TP; compare against a trusted meter (e.g. a DAW's loudness plugin on the DAW's copy of card out
  main LR). (2) Load a reference WAV from the menu (... > Load Reference...), switch Reference on: speakers/
  headphones (the cr route) should play the track at roughly the mix's loudness, while a recording of the card
  outs still carries the mix only. The CR level knob in X32-Edit should change the reference level too.
  Proposed follow-ups: decode compressed formats (AIFF/MP3/FLAC) for references; optional sync of the reference
  position to DAW transport (MTC/MIDI clock, X057); a loudness history graph in the menu.
- 2026-11-01 coordinator: merged (make check passes after X041g harness fix).
