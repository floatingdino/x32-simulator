# X32 MIDI implementation (X055, X057)

What the X32 does with received MIDI, what it transmits, its DAW remote modes, and how X32-Edit stores
the MIDI preferences. Implemented in `apps/x32-sim/src/midi/` (`mod.rs` receive, `feedback.rs` transmit,
`daw.rs` DAW remote, `coremidi.rs` port); the user recipe is `docs/user/daw-sync.md`.

Sources:
- **[MIDI]** Behringer, "X32 MIDI Implementation (06 May 2014)", 4 pages (music-group.com). Copy fetched
  2026-11-01 from <https://www.klangfarbe.com/files/Shop/Artikel/47041/A-T47041_2.pdf> (not committed).
- **[RE]** X32-Edit 4.4.1 arm64 (`fixtures/extracted/X32-Edit.app`, `otool -tV`, symbols not stripped), as in
  docs/research/protocol.md.
- **[SCHEMA]** `data/schema/x32.json` (X003) and `data/schema/x32-defaults-internal.scn` (X016).
- **[MCU]** Mackie Control Universal / Logic Control MIDI protocol tables as collected in
  <https://github.com/NicoG60/TouchMCU/blob/main/doc/mackie_control_protocol.md> (note numbers, pitch-bend
  faders, LED velocities, LCD SysEx `F0 00 00 66 14 12`, device query/handshake), fetched 2026-11-01.
- **[HUI]** No public Mackie specification (the HUI reference guide is not freely available). Facts used
  are the widely reproduced reverse-engineered ones, cross-checked across: Cycling '74 forum "HUI"
  (<https://cycling74.com/forums/hui>: zone select CC 0x0F + port CC 0x2F, 0x40 = on, faders CC 0-7 MSB +
  CC 0x20-0x27 LSB), Bome forum (<https://forum.bome.com/t/possible-to-map-basic-cc-faders-to-protools/5053>:
  fader touch `B0 0F 0z, B0 2F 40` / `B0 2F 00`), midibox forum topics 7531 and 20648 (ping `90 00 00`
  answered `90 00 7F`, citing the HUI manual p.28; host LEDs CC 0x0C zone + CC 0x2C port; SysEx
  `F0 00 00 66 05 00 ..`), SoundFlow forum (transport zone 0x0E: 1 rewind, 2 fast forward, 3 stop,
  4 play). Unverified from those: record = zone 0x0E port 5 and the bank zone 0x0A port order
  (0 channel left, 1 bank left, 2 channel right, 3 bank right).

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

Transmit and the DAW remote modes are section 3 (X057). Not implemented: the ASSIGN section's user MIDI
commands [MIDI p.2-3] (the simulator has no assign section).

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

## 3. Transmit and DAW remote (X057)

### 3.1 MIDI TX: CC feedback [MIDI p.2]

The transmit table (titled with the receive table "REMOTE OFF") lists mute groups (ch 2 CC 80-85, on 127 /
off 0), faders (ch 1, "CC80-79" = CC 0-79, 95 = 0 dB), mute (ch 2 CC 0-79) and pan (**ch 3** CC 0-79,
64 = centre). The document does not say when the console sends them; the simulator sends one CC whenever
the value changes on the console (X32-Edit, OSC, recall, link mirroring), gated per class by the transmit
check marks (ioenable bits 6 fader, 8 mute and mute groups, 10 pan) and the port bits 0/1.

Simulator rules (`feedback.rs`):
- Values are compared as CC values every 10 ms (`midi::POLL`): a change that does not move the 7-bit value
  sends nothing; a scene recall sends one CC per changed strip. Curves are the exact inverses of the
  receive curves (round trip tested for every value 0-127 through the store's quantisation).
- No dump: the state at start, and changes while a transmit bit is off, are absorbed silently (enabling a
  bit does not send the whole console).
- No echo: a value set from a received CC is taken as sent, so a DAW never gets its own CC back. With a
  DAW that loops MIDI back, a console-side change returns once with the same value and stops there.
- While the DAW remote is on, the permanent CC assignments are off in both directions (the CCs would collide
  with the remote's own messages on channel 1).

### 3.2 MIDI TX: scenes and cues [MIDI p.1][RE]

"MIDI TX > SCENES": every scene can carry one MIDI event (Off / Program Change channel+program / Control
Change channel+controller+value / Note channel+note+velocity, a note is sent as note on directly followed by
note off), sent once each time the scene is loaded. In the X32-Edit 4.4.1 / firmware 4 generation the event
belongs to the **cue**: `/-show/showfile/cue/NNN ... miditype midichan midipara1 midipara2` [SCHEMA], and
X32-Edit's cue page strings are "MIDI Commands sent from mixer upon Cue recall", "Selected MIDI Event",
"Program Change", "Control Change", "Note" (`strings` of the X32-Edit binary). The simulator reads
`miditype` 0 off, 1 program change, 2 control change, 3 note (the page's order after "Off"); `midichan` is
1-16; `midipara1` is program/controller/note, `midipara2` value/velocity.

Gate: ioenable "Program change" transmit (bit 4) and a port bit. Simulator choices (the document is silent):
- Every recall also sends the program change the receive table maps back to it: scene i -> ch 1 program i,
  snippet i -> ch 2 program i, cue position i -> ch 3 + i/128 program i%128. A second X32 (or the
  simulator) chained on the MIDI out then follows; a DAW can record the console's recalls.
- A cue sends that mirror program change first, then its own event if `miditype` is not 0. A cue's scene
  and snippet recalls are not sent separately.
- Recalls the console made because it received a program change are not sent back (no MIDI-thru loop).
- Program changes are not part of the DAW remote: they are still sent (and received) with the remote on.

### 3.3 DAW remote: `/-prefs/remote enable protocol port` [MIDI p.3-4]

"MIDI RX/TX > REMOTE: enables a specific form of bi-directional MIDI communication for remote controlling a
computer DAW application using control elements of the X32 console", in three modes selected by
`/-prefs/remote/protocol` (MC, HUI, CC). The controls are the **group section**: the 8 group faders with their
SELECT, SOLO and MUTE buttons, "Sends On Fader", and the layer buttons Group DCA 1-8, BUS 1-8, BUS 9-16, MTX 1-6.

**CC (raw)**, channel 1, transmit and receive:

| control | message | values |
|---|---|---|
| Group 1-8 SELECT | note 64-71 | on 127 / off 0, push non-latching |
| Group 1-8 SOLO | CC 32-39 | 127 / 0, toggle latching |
| Group 1-8 MUTE | CC 40-47 | 127 / 0, toggle latching |
| Sends On Fader | CC 48 | 127 / 0, toggle latching |
| Group DCA 1-8 / BUS 1-8 / BUS 9-16 / MTX 1-6 | note 72 / 73 / 74 / 75 | push non-latching |
| Group faders | CC 0-7 | 0-127 |

**HUI** and **Mackie Control** (the document describes both the same way): SELECT/SOLO 1-8 select or solo
the DAW track in banks of 8; Sends On Fader "enables touch-writing a fader automation on selected track"
(DAW automation mode touch, MC also latch), latching; the layer buttons choose what MUTE 1-8 do, the LEDs
show that function: Group DCA = move the DAW's bank selection (push), BUS 1-8 = record ready (push),
BUS 9-16 = track mute (latching), MTX = transport controls (latching).

The document gives no message numbers for MC/HUI (they are those protocols). Simulator mapping (`daw.rs`):

| group control | Mackie Control (ch 1) [MCU] | HUI (ch 1) [HUI] |
|---|---|---|
| fader n (1-8) | pitch bend ch n, 14 bit | CC n-1 MSB, CC 0x20+n-1 LSB |
| fader touch (only while Sends On Fader is on) | note 0x68+n-1 127 / 0 around the move | zone n-1 port 0 on/off around the move |
| SELECT n | note 0x18+n-1 127 then 0 | zone n-1 port 1 press, release |
| SOLO n | note 0x08+n-1 | zone n-1 port 3 |
| MUTE n, layer BUS 9-16 | note 0x10+n-1 (mute) | zone n-1 port 2 |
| MUTE n, layer BUS 1-8 | note 0x00+n-1 (rec arm) | zone n-1 port 7 |
| MUTE 1-4, layer DCA | bank left 0x2E, bank right 0x2F, channel left 0x30, channel right 0x31 | zone 0x0A ports 1, 3, 0, 2 |
| MUTE 1-6, layer MTX | rewind 0x5B, ffwd 0x5C, stop 0x5D, play 0x5E, record 0x5F, cycle 0x56 | zone 0x0E ports 1-5 (no cycle) |
| Sends On Fader, layer buttons | local only | local only |

Received from the DAW: MC pitch bend ch 0-7 (motor faders; ch 8 master ignored), notes for rec/solo/mute/
select/transport LEDs (velocity > 0 = on, blink shown as on), LCD SysEx `12` (upper row, 7 characters per
strip = scribble strips), device query `00` answered with host connection query `01` (serial `X32SIM1`,
challenge `01 02 03 04`), host connection reply `02` answered with confirmation `03` without checking the
response, version request `13` answered `14 "1.0.0"`, go offline `0F`. HUI ping `90 00 00` answered
`90 00 7F`; host LEDs CC 0x0C zone + CC 0x2C port (0x40 = on); faders CC 0-7 + 0x20-0x27; scribble strips
SysEx `F0 00 00 66 05 00 10 <strip> c c c c F7`. CC mode: the table's messages set the faders/LEDs.

Simulator rules:
- Active while `/-prefs/remote/enable` is ON. `/-prefs/remote/port` (MIDI / CARD) is not consulted: the
  virtual port stands in for both, as for the ioenable port bits. The ioenable port bits are not required
  for the remote (the X32-Edit page shows the remote settings separately from the check boxes).
- While on, every received message except program changes goes to the surface; the surface resets (LEDs,
  names, connection) when the remote is switched on or the protocol changes.
- The group section is operated with the control command `midi-remote` (`fader N V`, `select N`, `solo N`,
  `mute N`, `sof`, `layer dca|bus1-8|bus9-16|mtx`); its state is in `status.json` `midi.surface`.
- Interpretations: "Sends On Fader" gates the fader touch messages (without it a fader move is a plain
  position message; Pro Tools/HUI will not write without touch); MUTE button assignments within the DCA and
  MTX layers are the simulator's choice (the document only names the function).

Out of scope (not simulated): the X-TOUCH protocols and "OSC over MIDI SysEx" (ioenable bits 11-13), MC
meters (channel pressure), V-Pots and their LED rings, the timecode/assignment displays, the MC master fader,
the MC handshake challenge check, HUI V-Pots/meters/timecode/other zones, more than one MC/HUI unit
(extenders), MIDI on the S16/AES50 path, and console-surface behaviour outside the group section (the
simulator has no surface).

Open questions (need a real console): whether the CC feedback is also sent for recalls and X32-Edit changes
(assumed yes), whether recalls transmit the mirror program change (assumed yes), the HUI record/bank port
numbers above, and what "active" in "Remote is enabled+active" requires beyond `enable` ON.
