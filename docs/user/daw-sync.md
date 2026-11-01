# DAW sync: scenes, snippets and cues from the REAPER timeline

The simulator follows a DAW the way a real X32 does: MIDI program changes recall scenes, snippets and cues,
and MIDI control changes move faders, mutes and pans (the X32's fixed MIDI assignments). As an alternative
without MIDI, REAPER can send the X32 OSC command `/-action/goscene` when playback passes a marker.
Background and sources: docs/research/midi.md.

## 1. Prepare scenes

Store the scenes the song needs, as on the console: in X32-Edit, **Library > Scenes > Save** into slots
00, 01, ... (or `/save ,siss scene <slot> <name> ""` from any OSC client). A program change for an empty slot
does nothing (the daemon logs it), as on the console. Scene safes and channel safes apply to MIDI recalls.

## 2. Enable MIDI receive (once; it is saved with the console state)

The X32 ignores MIDI until it is enabled, and so does the simulator (the power-on setting is all off).

- **X32-Edit:** Setup > **Remote**: under "MIDI Control Interface" tick **MIDI In/Out** (or Card MIDI;
  either one enables the simulator's port), and in the receive column tick **Program change** (plus
  **Fader pos CC**, **Ch mute CC**, **Ch pan CC** if you want those). Leave the remote "Enable" (Mackie/HUI/CC
  DAW control) off: while it is on, the simulator ignores the control changes (program changes still work).
- **Without X32-Edit (any OSC sender to UDP 10023):** `/-prefs/remote/ioenable ,i 681` enables the port and
  all four receive classes (681 = `%00001010101001`; 9 = port + program change only).

## 3. MIDI from REAPER

When `x32-sim` runs on macOS it creates the CoreMIDI device **"X32 Simulator MIDI"** (the log says
`midi: input "X32 Simulator MIDI" ...`). In REAPER:

1. Preferences > Audio > **MIDI Devices**: in the MIDI outputs list, enable "X32 Simulator MIDI"
   (if it is missing, start the simulator first, then press "Reset all MIDI devices").
2. Insert a track (e.g. "X32 scenes"), set its record arm off, and in the track's routing (I/O button)
   set **MIDI Hardware Output** to "X32 Simulator MIDI", "Send to original channels". Turn the track's
   audio master send off if you like; it carries no audio.
3. Create an empty MIDI item over the song (Insert > New MIDI item), open it, and at each section start
   insert a **Program Change** event: in the MIDI editor, View > **Event list** mode, Insert event, type
   "Program change", or use the CC lane "Program". Channel and program decide what is recalled:

| what | MIDI channel | program / controller |
|---|---|---|
| scene 00-99 | 1 | program 0-99 (shown as 1-100 in tools that count from 1; REAPER's event list shows 0-127) |
| snippet 00-99 | 2 | program 0-99 |
| cue position 0-127 / 128-255 / 256-383 / 384-499 | 3 / 4 / 5 / 6 | program 0-127 |
| fader of strip n (0 = ch 1 ... 31 = ch 32, 32-39 aux in, 40-47 FX returns, 48-63 bus 1-16, 64-69 matrix, 70 main LR, 71 M/C, 72-79 DCA 1-8) | 1 | CC n, value 0-127, **95 = 0 dB**, 127 = +10 dB |
| mute of strip n | 2 | CC n, 127 = muted, 0 = unmuted |
| pan of strip n | 3 | CC n, 1-127, 64 = centre |
| mute group 1-6 | 2 | CC 80-85, 127 = on, 0 = off |

4. Play. Each program change recalls its scene the moment the playhead reaches it; X32-Edit follows.

Tips:
- **Starting mid-song:** REAPER does not resend earlier program changes when you start from the middle,
  unless MIDI chasing is on: Preferences > Audio > MIDI > "chase MIDI note-ons/CC/PC in project
  playback" (wording varies by version). Otherwise put the scene's program change a little before the
  point you usually start from.
- **Scene per region:** markers themselves cannot carry MIDI, but a MIDI item per section with a single
  program change at its start keeps them together when you move song parts.
- **Fader rides:** draw a CC envelope (channel 1, CC = strip number) in the MIDI item. Values are 7-bit,
  so this is coarse (about 0.3-1 dB steps near 0 dB); the scene recall and CC both write the same fader, the
  last one wins.

## 4. OSC alternative (no MIDI, also on Linux/Windows)

The simulator accepts the console's own OSC recall commands on UDP 10023: `/-action/goscene ,i N`,
`/-action/gosnippet ,i N`, `/-action/gocue ,i N` (N 0-based), also with the number as a string (`,s "3"`).
REAPER's OSC control surface can send the number of the last marker at the play cursor as a string, so
**marker number = scene number** works without scripts:

1. Options > Preferences > Control/OSC/web > **Add** > "OSC (Open Sound Control)". Next to "Pattern
   config" click **Open config directory** and create `X32Sim-Scenes.ReaperOSC` there with these lines:

   ```
   # X32 Simulator: recall scene <marker number> when the last marker changes (X055)
   DEVICE_TRACK_COUNT 0
   DEVICE_SEND_COUNT 0
   DEVICE_RECEIVE_COUNT 0
   DEVICE_FX_COUNT 0
   DEVICE_FX_PARAM_COUNT 0
   DEVICE_FX_INST_PARAM_COUNT 0
   DEVICE_MARKER_COUNT 0
   DEVICE_REGION_COUNT 0
   LAST_MARKER_NUMBER s/-action/goscene
   ```

   (use `s/-action/gocue` instead to step a cue list, or add `LAST_REGION_NUMBER s/-action/gosnippet`
   to recall snippets from regions).
2. Close and reopen the dialog, pick pattern config **X32Sim-Scenes**, mode "Configure device IP + local
   port", device IP `127.0.0.1` (or the simulator's IP), device port **10023**, local listen port any
   free port other than 10023 (e.g. 9020).
3. Number the markers with the scene slots (double-click a marker, "ID"): marker 3 recalls scene 03.

REAPER sends the number when the last marker before the cursor changes: when playback passes a marker, and
when you click or seek into another section (also while stopped). Looping back to the same marker does
not resend. Positions before the first marker send an empty string, which the simulator ignores. The pattern
name `LAST_MARKER_NUMBER` is taken from REAPER's `Default.ReaperOSC`; compare with that file if your
REAPER version behaves differently.

Other OSC senders (QLab, TouchOSC, scripts) can send the same commands, e.g. with python-osc:
`SimpleUDPClient("127.0.0.1", 10023).send_message("/-action/goscene", 3)`.

## 5. Testing

- `cargo test -p x32-sim midi`: MIDI parser and mapping, preference gating, recall of scenes/cues and
  CC fader/mute/pan on a console with a temp state dir, the worker thread, and OSC `/-action/goscene` with
  `,i` and `,s` over UDP loopback (ephemeral port).
- `cargo test -p x32-sim coremidi_loopback -- --ignored` (macOS, logged-in session): creates the real
  "X32 Simulator MIDI" destination and sends it a program change from a second CoreMIDI client.
- Not yet checked in a live REAPER (MIDI device list, MIDI chase, the OSC pattern); see the X055 task Log.
