# x32-diff: what changed between two scenes

`x32-diff` compares two X32 scenes (`.scn`) and lists the differences the way you would describe them at the
desk: per strip, per section, with units and how far each value moved. A typical use is comparing the scene from
the gig with the version you refined against the multitrack afterwards.

```
x32-diff gig.scn refined.scn
```

```
A: gig.scn (scene "Rivers")
B: refined.scn (scene "Rivers")

Ch 01 Kick In (was Kick)
  name: "Kick" → "Kick In"
  EQ band 2 freq: 105.0 Hz → 209.4 Hz (+1.00 oct)
  EQ band 2 gain: -9.00 dB → -6.00 dB (+3.00 dB)
  fader: +1.4 dB → +3.0 dB (+1.6 dB)

FX 1 Hall Reverb (was Room Reverb)
  type: Room Reverb (ROOM) → Hall Reverb (HALL)
  8 parameters differ (FX type changed)

6 changes on 2 strips
```

Build it with `cargo build --release -p x32-diff` (binary `target/release/x32-diff`).

## Reading the report

- **Strips** come in console order: Scene (name, notes, safes), channels, aux ins, FX returns, buses, matrices,
  Main LR, Main M/C, DCAs, FX slots, Outputs, Headamps, Console. They are labelled with the B name (`Ch 01 Kick`).
  A renamed strip reads `Ch 01 Kick In (was Kick)`.
- **Sections** within a strip: name/colour, preamp (trim, polarity, low cut, delay, headamp), gate, dyn, insert,
  EQ (`EQ band N`), fader (mute, fader, pan, mono level), sends (`Send Bus 15 (InstVerb)`), routing (input
  source, LR/mono assign), groups (DCA and mute groups), automix.
- **Values** carry units. Numeric changes show a delta: dB, ms, s and % as a difference, frequencies in octaves
  (`+1.00 oct` = doubled), ratios as `4.0:1`, pan as `L30`/`C`/`R30`. There is no delta to or from `-oo`.
- **Mute** is shown the way you think about it. `mute: off → on` means the strip (or DCA) was muted in B, which is
  `mix on OFF` in the file.
- **FX**: if the slot keeps its type, each parameter is named after the effect (`PreDelay: 60 ms → 80 ms`). If the
  type changes, the report shows the type change and a single count of the parameters that differ, because they
  belong to different effects.
- **Headamps** are listed under the channel whose input they feed in B (via `/config/routing` and the user-in
  patch), as `Preamp headamp gain (AES50-B 02)`. Headamps that feed no channel or aux are listed under Headamps.
- **Only real changes are shown.** Both files are parsed, so formatting never counts as a difference: `+0.00` and `0`,
  extra spaces, line order and header padding all compare equal. So does the console's surface state at the end
  of a console-saved scene (`/-stat`: selected channel, fader bank).

## Options

| Option | Effect |
|---|---|
| `--json` | Machine-readable report: per strip, each change with `path`, `section`, `group`, `param`, display values `a`/`b`, raw `.scn` tokens `a_token`/`b_token` and `delta` (`value`, `unit`, `text`). |
| `--only <sections>` | Report only these sections (comma-separated, repeatable): `scene config fx preamp gate dyn insert eq fader sends routing groups automix console`. Aliases: `mix`/`pan`/`mute` = fader, `names` = config, `headamp` = preamp, `comp` = dyn, `outputs` = routing, `dca` = groups. |
| `--ignore <pattern>` | Leave out parameters whose OSC path matches a glob (repeatable). `*` matches any text and `?` matches one character. A pattern without a leading `/` matches anywhere in the path. |

Examples:

```
x32-diff gig.scn refined.scn --only eq,dyn,gate        # processing only
x32-diff gig.scn refined.scn --only fader,sends        # levels and monitor mixes
x32-diff gig.scn refined.scn --ignore '*/config/color' --ignore '*/config/icon' --ignore /config/userctrl
x32-diff gig.scn refined.scn --json > changes.json
```

Exit code: `0` when nothing differs in the reported scope, `1` when something differs, `2` on an error such as an
unreadable file or a bad option. This lets you write `x32-diff a.scn b.scn --only fader >/dev/null || echo moved`.

Lines that a file contains but the model does not understand are skipped, and a warning goes to stderr.

## Other files

Snippets (`.snp`) and library presets (`.chn` loaded onto Ch 01, `.efx` onto FX 1, `.rou`) are also accepted. Each
is loaded on top of the console's power-on state, so comparing two presets of the same kind shows how they differ.
