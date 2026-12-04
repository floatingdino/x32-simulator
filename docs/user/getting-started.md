# Getting started

This guide takes you from a fresh Mac to mixing a recorded show on a virtual X32: the multitrack plays from REAPER
into the simulator exactly as the stage box fed the real console, you mix it from X32-Edit, compare versions, bounce
the result, and take the scene back to the gig.

Needs: a Mac with Apple silicon, macOS 14 or later, X32-Edit 4.4.1 (from Behringer), and a DAW (REAPER here; any
CoreAudio DAW works). The command-line tools also run on Linux and Windows, without the audio device.

## 1. Install

**From a release** (one line in Terminal):

```
curl -fsSL https://github.com/floatingdino/x32-simulator/releases/latest/download/get.sh | bash
```

or unzip `X32Simulator-macos-arm64.zip` and run `./install.sh` in the unpacked folder. Either way, without any
administrator rights, it installs:

| What | Where |
|---|---|
| X32SimMenu.app (menu-bar app, carries its own `x32-sim`, `x32-render`, `x32-diff`) | `~/Applications` |
| `x32-sim`, `x32-render`, `x32-diff` for Terminal | `~/.local/bin` (add it to your `PATH`) |
| the audio driver, these docs, `install-driver.sh`, `uninstall.sh` | `~/Library/Application Support/X32Simulator/kit` |

**The audio driver is the one step you run yourself with sudo**, because macOS loads audio plug-ins only from the
root-owned `/Library/Audio/Plug-Ins/HAL`. Quit REAPER and other audio apps (macOS audio restarts for a second), then:

```
sudo "$HOME/Library/Application Support/X32Simulator/kit/install-driver.sh"
```

The device only exists while `x32-sim` runs: it appears within a second of **Start** in the menu-bar app and is
withdrawn about 3 s after the daemon stops, so it does not clutter your device lists otherwise. Check, with x32-sim
running: Audio MIDI Setup lists **X32 Simulator** with 32 inputs and 32 outputs ("Card In/Out n").

The builds are ad-hoc signed, not notarised. The installer clears the download quarantine on the copies it installs;
if macOS still says it cannot verify the developer, right-click X32SimMenu > **Open** once.

**From source** (developers): `make dist` builds `dist/X32Simulator-<version>/` with the same `install.sh`; or
`driver/build.sh && sudo driver/install.sh` and `make app` for a development setup (see the README).

Uninstall: **Uninstall…** in the menu-bar app (removes the driver after the macOS administrator prompt, the tools and
the app; keeps your scenes and shows), or `"$HOME/Library/Application Support/X32Simulator/kit/uninstall.sh"` (removes
the app and tools, keeps your scenes and shows unless `--purge-state`, and prints the sudo command that removes the
driver).

## 2. Start the simulator

Open **X32SimMenu** (it lives in the menu bar) and choose **Start x32-sim**. The menu shows the daemon's status:
audio engine (attached to the driver once a DAW runs the device), OSC (X32-Edit clients), routing, the current show.
Terminal equivalent: `x32-sim` (Ctrl-C or `x32-sim --ctl quit` stops it).

The console state is saved continuously in `~/Library/Application Support/X32Simulator` and restored at the next start,
like a real console's power cycle.

## 3. The engineer workflow

### Hear the simulator: host outputs

The simulator is a virtual device; to hear it, route some of its outputs to a real interface. Menu > **Host Output
Routing…**: add a route such as *Local Out 15-16 -> your interface 1/2* (whatever your scene sends to the PA), or
*Card Out 31/32 -> "default"* (system output). Apply: it takes effect live. The same file by hand is
`~/Library/Application Support/X32Simulator/hostio.toml` (syntax: `hostio.example.toml`), reloaded with
`x32-sim --ctl reload-hostio`. **Keep the volume low the first time.**

### REAPER: 32 tracks into the virtual card

REAPER > Preferences > Audio > Device: **X32 Simulator**, 48 kHz (44.1 kHz also works), buffer 256. In your
multitrack session route track *N* to hardware output *N* ("Card In N"), where track *N* is what card out *N*
recorded at the gig (normally stage box input *N*). Play: the menu shows audio *attached*.

The round trip is a fixed 128 frames, reported to CoreAudio, so if you also record the simulator's card outs back
into REAPER they are sample-aligned.

### Load the show's scene

Menu > **Open Scene…** (while stopped: used at the next start) or **Load Scene…** (while running: recalled into the
live console at once, routing included, no restart). Terminal: `x32-sim --ctl "scene-load /path/to/show.scn"` or
start with `x32-sim --scene show.scn`. Use the `.scn` you saved on the console (to a USB stick) or in
X32-Edit.

### Virtual soundcheck

On by default (menu toggle, or `x32-sim --ctl "soundcheck on|off"`): every channel whose source was recorded on card
out *N* plays card in *N* instead, exactly what the X32's "virtual soundcheck" (`/config/routing` REC/PLAY) does with
an X-USB card. The scene itself is not changed, so the `.scn` you save still works at the gig. The menu shows how
many strips read the DAW.

If the mix is silent, check the scene's DCAs and mutes: a scene saved after the show often has DCAs off.

### Mix from X32-Edit

X32-Edit > Setup > Connection: **X32-SIM** appears in the console list (or enter `127.0.0.1`; from another machine on
the LAN, this Mac's IP). Connect and synchronise **Mixer -> PC**. Everything behaves as on the desk: preamp, gate,
dynamics, EQ, inserts and the FX rack, sends and busses, matrices, DCAs and mute groups, solo/monitor, talkback,
meters and the RTA, scenes/snippets/cues in the library.

### Compare: A/B and diff

Load the gig scene into **A** and your refined version into **B** (menu A/B row), then flip between them while the
multitrack plays: [A/B compare](ab-compare.md). **Diff A/B** or **Compare Scenes…** lists what changed, per strip
and section, with units: [x32-diff](x32-diff.md).

### Render

Bounce the mix (or bus stems, the control room, any output) from the multitrack and a scene, faster than real time
and identical to what the live simulator outputs:

```
x32-render --rpp show.RPP --scene refined.scn --out mainlr=mix.wav --out bus/01-02=drums.wav
```

Details: [x32-render](x32-render.md).

### Back to the gig

Save from X32-Edit's library or with **Save A/B as Scene…**; the `.scn` loads on the console and in X32-Edit.

## 4. Command line reference (control socket)

`x32-sim --ctl "<command>"` talks to the running daemon: `status` (JSON), `scene-load <path>`, `soundcheck [on|off]`,
`reload-hostio [path]`, `hostio-off`, `devices`, `shows`, `show-load <name>`, `show-save <name>`, `ab ...`,
`midi-remote ...`, `quit`. Full list: `x32-sim --help` and the module doc of `apps/x32-sim/src/control.rs`.

## 5. Troubleshooting

| Symptom | Check |
|---|---|
| No "X32 Simulator" device | It is hidden while `x32-sim` is not running: start it from the menu-bar app. Otherwise the driver is not installed: run the `sudo .../install-driver.sh` step; `system_profiler SPAudioDataType \| grep -A3 "X32 Simulator"` |
| Menu shows audio not attached | A DAW must run the device (REAPER playing or monitoring); `x32-sim --ctl status` `audio.message` |
| Silence on the interface | Host output route (menu > Host Output Routing), DCAs/mutes in the scene, virtual soundcheck on, device sample rate |
| X32-Edit does not find X32-SIM | Enter `127.0.0.1`; only one `x32-sim` may use UDP 10023; a firewall prompt for x32-sim must be allowed for LAN clients |
| Something else | Menu > **Log** (`~/Library/Application Support/X32Simulator/x32-sim.log`) |
