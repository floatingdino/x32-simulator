# A/B compare: switch between two mixes while the multitrack plays

The simulator holds two mix versions, **A** and **B**, and switches the live console between them instantly, so
you can hear your gig scene against the version you refined, and keep tweaking both. Either slot saves as a normal
X32 scene (`.scn`) that loads on the console and in X32-Edit.

## Menu bar app

While x32-sim runs, the menu shows an **A/B** row:

- **A | B** picks the slot you hear; **Toggle** (⌘T while the menu is open) flips between them.
- Each slot's **…** menu: **Load into A/B…** (a `.scn` file), **Capture Live Mix into A/B** (the console as it is
  now becomes that slot), **Save A/B as Scene…**.
- **Diff A/B** shows what differs (x32-diff report) in the Compare Scenes window; its "Only sections" field
  applies. The Compare window also has **Diff Live A/B**.
- **Safes**: see below. **Leave A/B** stops following a slot (the live mix stays as it is).

## Control socket / command line

```
x32-sim --ctl "ab load a /Users/me/Shows/rivers-reaper.scn"
x32-sim --ctl "ab load b /Users/me/Shows/riversxsam.scn"
x32-sim --ctl "ab a"            # or: ab b, ab toggle
x32-sim --ctl "ab diff eq,fader"
x32-sim --ctl "ab save b /Users/me/Shows/riversxsam-v2.scn"
x32-sim --ctl "ab"              # state as JSON (also status.json "ab")
```

Other operations: `ab capture a|b [name]`, `ab off`, `ab safes on|off`. Paths must be absolute; a missing
extension becomes `.scn`.

## How it behaves

- **Edits stick to the slot you are on.** Whatever changes the live console while you are on A (X32-Edit, MIDI,
  a scene or snippet recall from the show) belongs to A; switching to B keeps those edits in A, and switching back
  brings them back exactly.
- **Switching is a scene recall without the glitches**: only values that differ are set, and the engine ramps
  fader and send gains over one block, so playback keeps running.
- **Safes** (on by default) work like a console scene recall: the slot's scene safes, the console's *Safe Main
  Levels* preference (on at power-on: the Main LR and Mono faders stay where they are) and the per-strip safes
  (`strip-safes`) are left alone when switching, and each slot keeps its own values for them. Turn safes off
  (`ab safes off`, or the checkbox) to switch absolutely everything, main faders included.
- **Saving** writes the scene the way X32-Edit does. A file loaded and saved without edits is byte-identical;
  edits change only their own lines, and the console's `/-stat` tail and any lines the simulator does not know
  are kept where they were. Simulator-only settings (virtual soundcheck, host outputs, preferences, the show) are
  never written. A captured slot is saved as a plain X32-Edit scene named after the slot (`Mix A` / your name).
- The slots live in the running daemon only: save the version you want to keep before stopping x32-sim.

## Not (yet) available

- No OSC trigger: X32-Edit has no button that sends an arbitrary command, and assigning a console user button
  would mean intercepting a real console function. Use the menu, `x32-sim --ctl "ab toggle"` (e.g. bound to a
  keyboard shortcut with macOS Shortcuts), or the menu's ⌘T.
- Slots are not restored after a daemon restart.
