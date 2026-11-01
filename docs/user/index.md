# X32 Simulator user guide

Start with **[Getting started](getting-started.md)**: install, then the engineer workflow end to end (driver ->
REAPER 32 tracks -> load scene -> X32-Edit -> virtual soundcheck -> A/B -> render). The pages below go deeper into
each part.

<!-- One row per page. Add new pages at the end of the table (keep the format so rows merge cleanly). -->

| Page | What it covers |
|---|---|
| [Getting started](getting-started.md) | Install, first run, the engineer workflow, the menu-bar app, command line, troubleshooting |
| [A/B compare](ab-compare.md) | Two mixes (A and B) switched live while the multitrack plays; save either as a `.scn` |
| [DAW sync](daw-sync.md) | Scene / snippet / cue recall and fader moves from the REAPER timeline (MIDI, OSC markers) |
| [x32-render](x32-render.md) | Offline bounces of mixes and stems from a multitrack, faster than real time |
| [x32-diff](x32-diff.md) | What changed between two scenes, desk-style |
| [Loudness and reference track](loudness.md) | LUFS / true peak / correlation meter on the mix; a reference track A/B'd on the monitor |
| [Recording](recording.md) | Record any outputs (main LR, stems, buses, card outs) to WAV while the multitrack plays; X32-Edit's USB recorder panel |

Reference material outside this folder (in the source repository): `crates/x32-hostio/hostio.example.toml` (host
output routing syntax; also shipped as `docs/hostio.example.toml` in the release bundle) and
`docs/milestones/` (what has been verified, and how).
