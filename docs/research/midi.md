# X32 MIDI implementation (X055)

What the X32 does with received MIDI, and how X32-Edit stores the MIDI preferences. Implemented in
`apps/x32-sim/src/midi.rs`; the user recipe is `docs/user/daw-sync.md`.

Sources:
- **[MIDI]** Behringer, "X32 MIDI Implementation (06 May 2014)", 4 pages (music-group.com). Copy fetched
  2026-11-01 from <https://www.klangfarbe.com/files/Shop/Artikel/47041/A-T47041_2.pdf> (not committed).
- **[RE]** X32-Edit 4.4.1 arm64 (`fixtures/extracted/X32-Edit.app`, `otool -tV`, symbols not stripped), as in
  docs/research/protocol.md.
- **[SCHEMA]** `data/schema/x32.json` (X003) and `data/schema/x32-defaults-internal.scn` (X016).

## 1. Permanent MIDI assignments (received) [MIDI p.2]

The document's table "PERMANENT MIDI ASSIGNMENTS OVERVIEW (REMOTE OFF)". Channels are 1-based as in the
document. The simulator reads program and controller numbers as raw wire values (0-127).

| function | MIDI ch | message | numbers | values | document comment |
|---|---|---|---|---|---|
| Scenes | 1 | program change | 1-100 | | |
| Snippets | 2 | program change | 1-100 | | |
| Cues | 3-6 | program change | 0-127 | | "Ch3 -> Cue 1-127, Ch4 -> Cue 128-255, etc." |
| Mute groups | 2 | CC 80-85 | | on (127) / off (0) | toggle latching |
| Faders | 1 | CC 0-79 | | 0-127 | "Value 95 = 0dB" |
| Mute | 2 | CC 0-79 | | on (127) / off (0) | toggle latching |
| Pan | 2 (see below) | CC 0-79 | | 1-127 | "Value 64 = Pan Mid" |

The transmit table (same page) repeats this with pan on **channel 3** and has typos ("CC80-79"). Pan and mute
cannot both be CC 0-79 on channel 2, so the simulator takes pan from channel 3 on receive too.

Simulator interpretation (choices where the document is silent, all in `midi.rs`):
- Scenes/snippets: "1-100" is the 1-based program number most MIDI tools show; on the wire that is program
  0-99, recalled as scene/snippet slot 00-99 (`/-show/showfile/scene/000-099`). Programs 100-127 are ignored.
- Cues: position `(channel - 3) * 128 + program`, i.e. channel 3 program 0-127 -> cue positions 0-127,
  channel 4 -> 128-255, ... up to the model's 500 positions (`/-show/showfile/cue/000-499`); the same
  recall as `/-action/gocue` (the cue's scene, then its snippet).
- CC index n is strip n in the console's 80-strip order (the `/-stat/solosw` order,
  `x32_model::show::strip_path`): CC 0-31 ch 1-32, 32-39 aux in 1-8, 40-47 FX returns 1-8, 48-63 bus 1-16,
  64-69 matrix 1-6, 70 main LR, 71 M/C, 72-79 DCA 1-8. The document lists "CC0-79" for 80 controls without
  the order; this is the only 80-strip order the console uses elsewhere.
- Fader: piecewise linear so that 95 is exactly 0 dB (OSC 0.75): 0-95 -> 0-0.75, 95-127 -> 0.75-1.0
  (+10 dB). The document gives no curve.
- Mute: value >= 64 = muted (`mix/on` OFF); < 64 = unmuted. Mute groups: >= 64 = `/config/mute/N` ON.
  "Toggle latching" describes the console's buttons; the value carries the state.
- Pan: 1-127 -> OSC 0-1 (64 = 0.5 centre); 0 is taken as 1. Matrices, M/C and DCAs have no pan (ignored).

Conditions [MIDI p.1, "MIDI RX > SCENES"]:
- Setup / remote: the MIDI In/Out check marks for the connection that carries MIDI (DIN, S16, XUF card)
  and "Enable MIDI Scene Recall" must be set (section 2).
- Setup / global: with "Confirm Pop-Ups / Scene Load" on, a MIDI recall waits for confirmation on the
  console. The simulator has no surface and recalls at once (`/-prefs/confirm_sceneload` is not consulted,
  as for OSC recalls since X015).
- Empty scenes cannot be recalled; the recall scope follows scene safes, parameter safes and channel
  safes as a local recall. The simulator uses the X015 library recall, which does exactly that.

Not implemented (proposed follow-ups): transmit (per-scene/cue MIDI event on recall, `/-show/showfile/cue/N`
`miditype midichan midipara1 midipara2`; fader/mute/pan CC feedback), the ASSIGN section's user MIDI
commands, and the DAW-remote modes (Mackie Control, HUI, raw CC on the group section; [MIDI p.3-4]).

## 2. MIDI preferences: `/-prefs/remote` [RE][SCHEMA]

`/-prefs/remote` = `enable` (OFF/ON), `protocol` (MC/HUI/CC), `port` (MIDI/CARD), `ioenable` (14-bit
bitset, `%%%014b`, max 0x3fff; X32-Edit builds it at 0x100325d04). Power-on/default:
`/-prefs/remote OFF MC CARD %00000000000000` (everything off). `/-prefs` is kept in the daemon's
`state.scn`, so the setting survives restarts.

X32-Edit's Setup > Remote page (`MidiSetup`, constructor around 0x1004b3828, `paint` 0x100425a60,
`resized` 0x100426280) shows one check box per bit. The boxes are bound to 14 local parameters `midiIO[k]`
initialised as `(ioenable >> k) & 1` (loop at 0x100331b90, `lsr w8, w8, w24; and w9, w8, #1`), stored at
+0xb0 + 8k of the page's parameter node. `resized` places the "Receive" column at x = 240 and the
"MIDI Transmit" column at x = 440 (`paint` draws "MIDI Control Interface" at (240, 6), then the receive
and transmit headings at y = 106).

| bit | X32-Edit label | column |
|---|---|---|
| 0 | MIDI In/Out | port (DIN MIDI) |
| 1 | Card MIDI | port (expansion card) |
| 2 | (created, not shown on the page) | ? |
| 3 / 4 | Program change | receive / transmit |
| 5 / 6 | Fader pos CC | receive / transmit |
| 7 / 8 | Ch mute CC | receive / transmit |
| 9 / 10 | Ch pan CC | receive / transmit |
| 11 | OSC over MIDI Sysex | |
| 12 | X-TOUCH over MIDI | |
| 13 | X-TOUCH over Ethernet | |

"Enable MIDI Scene Recall" in the 2014 document corresponds to "Program change" receive (bit 3) in this
later firmware/X32-Edit generation.

Simulator rules: the CoreMIDI port "X32 Simulator MIDI" stands in for both physical ports, so it receives
when bit 0 or bit 1 is set; each message class needs its receive bit (3, 5, 7, 9; mute groups use the
mute bit 7). While `/-prefs/remote/enable` is ON the console's group section is a DAW remote and the
document's table is titled "REMOTE OFF", so control changes are ignored then; program changes still recall.
The enable value for "everything DAW sync needs" (bits 0, 3, 5, 7, 9) is 681 = `%00001010101001`.

Open questions (need a real console): whether bit 2 is a third port (USB/RTP), whether CC assignments stay
active with Remote ON, the exact fader CC curve, and whether "Cue 1-127" on channel 3 means program 0 is
cue 0 or unused.
