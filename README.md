# X32 Simulator

A virtual Behringer X32 for macOS. It shows up as a 32x32 audio device (like the X-USB card), is controlled by the
unmodified **X32-Edit** app over the network exactly like a real console, processes the audio with emulations of the
X32's channel processing and effects, and can send any of its outputs to a real audio interface.

The use case: you have the multitrack recording of a show (32 tracks in REAPER) and the console's scene file. Play the
multitrack into the simulator as a **virtual soundcheck**, refine the mix from X32-Edit with every console feature
behaving like the desk, A/B it against the gig version, bounce it offline, and take the `.scn` back to the real X32.

| Part | What it is |
|---|---|
| `X32Simulator.driver` | CoreAudio HAL plug-in: the "X32 Simulator" 32-in / 32-out device |
| `x32-sim` | the console: OSC server for X32-Edit (UDP 10023), DSP engine, routing, scenes and shows, host outputs |
| `X32SimMenu.app` | menu-bar app: start/stop, status, load scenes, host-output routing, virtual soundcheck, A/B, scene diff |
| `x32-render` | offline renderer: multitrack (or a REAPER project) + scene -> mix / stems as WAV, faster than real time |
| `x32-diff` | what changed between two scenes, desk-style |

## Quick start

1. **Install** (Apple silicon, macOS 14+):
   `curl -fsSL https://github.com/floatingdino/x32-simulator/releases/latest/download/get.sh | bash`
   (or unzip a release and run `./install.sh`). It installs into your home folder and then prints **one sudo command**
   that installs the audio driver; quit your DAW and run it.
2. **Start** X32SimMenu > Start x32-sim. Menu > Host Output Routing: send e.g. *Local Out 15-16* (your PA mix) to
   your interface. Volume low.
3. **REAPER**: device "X32 Simulator", 48 kHz, buffer 256; route track *N* to hardware output *N*; play.
4. **Load the scene**: menu > Load Scene… (`x32-sim --ctl "scene-load /path/show.scn"`). Virtual soundcheck is on:
   channels recorded on card out *N* now play card in *N*.
5. **X32-Edit**: connect to **X32-SIM** (or `127.0.0.1`), sync Mixer -> PC, mix.
6. **A/B** the gig scene against your version from the menu's A/B row; **Diff A/B** shows what changed.
7. **Render**: `x32-render --rpp show.RPP --scene refined.scn --out mainlr=mix.wav`.

The full walk-through: **[docs/user/getting-started.md](docs/user/getting-started.md)**; all user docs:
[docs/user/index.md](docs/user/index.md).

On Linux and Windows the command-line tools install with the same `get.sh` (Linux) or
`irm https://github.com/floatingdino/x32-simulator/releases/latest/download/get.ps1 | iex` (Windows): `x32-sim` runs
as a control-only console (X32-Edit, OSC, scenes; no audio device), `x32-render` and `x32-diff` work fully.

## Limitations

- **macOS on Apple silicon only** for the audio device and the menu app. Release builds are **ad-hoc signed, not
  notarised** (no Apple Developer ID): the installer clears the quarantine flag; otherwise right-click > Open once.
- Installing the driver needs administrator rights (one `sudo` command) and restarts macOS audio briefly.
- 32x32 at 44.1 or 48 kHz. AES50, the physical inputs/outputs and P16 exist inside the console; only what you route
  with host outputs (or the card outs, into the DAW) leaves the Mac.
- Verified against **X32-Edit 4.4.1** (console firmware 4.06 reported). Other remote apps that speak X32 OSC should
  work but are not tested.
- Emulation fidelity: channel processing is modelled from the published behaviour and measurements; effects are
  being matched model by model, and some behaviour that needs a real console to confirm is marked as inferred in the
  sources. Treat the simulator as a very close preparation tool, not a bit-exact clone.
- Console-only surface state (`/-stat`: selected channel, banks) is not kept across a restart.

## Building from source

Needs the Rust toolchain (stable), Xcode command-line tools (Swift 6.2) and cmake (`brew install cmake`).

```
make check            # fmt, clippy, tests (fast set)
make doc              # rustdoc, warnings are errors
make build            # release binaries in target/release
driver/build.sh       # the HAL driver; then (you, with sudo): sudo driver/install.sh
make app              # X32SimMenu.app in apps/X32SimMenu/build, its Swift tests and a headless smoke test
make dist             # dist/X32Simulator-<version>/: everything above plus install.sh, ad-hoc signed, no sudo
```

`tools/dist/dist-tools.sh <label>` packages the command-line tools for Linux/Windows. Releases: bump
`[workspace.package] version` in `Cargo.toml` and push a tag `vX.Y.Z`; `.github/workflows/release.yml` builds
`make dist`, the Linux/Windows tool archives and the pinned `get.sh` / `get.ps1` installers.

Developer documentation: [CLAUDE.md](CLAUDE.md) (commands, conventions), [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md),
[docs/milestones/](docs/milestones/) (what is verified and how), [backlog/](backlog/) (task protocol).

The design and much of the code are forked from the sibling Wing Simulator project. X32, X32-Edit and Behringer are
trademarks of their owners; this project is not affiliated with them and ships none of their software.
