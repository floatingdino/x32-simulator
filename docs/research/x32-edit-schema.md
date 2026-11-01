# X32-Edit 4.4.1: parameter schema extraction (X003)

Output: `data/schema/x32.json` (about 0.75 MB), produced by `tools/schema-extract/extract.py`.
Validator: `tools/schema-extract/validate_scn.py` (stdlib only).
Source: `X32-Edit.app` 4.4.1 (`fixtures/extracted/`, not committed), arm64 slice; sha256 of the universal binary
is in `x32.json` `source.sha256`. The app was not modified, re-signed or run natively. We only emulated individual
functions in Unicorn.

## TL;DR

- X32-Edit contains the **console's own parameter model** (C++ classes `Cnode`/`Cparam`, not stripped).
  `Croot::Croot()` builds the whole X32 tree: **3,442 nodes with parameters, 21,847 parameters**, including
  `/config`, `/ch`, `/auxin`, `/fxrtn`, `/bus`, `/mtx`, `/main/st`, `/main/m`, `/dca`, `/fx`, `/outputs`,
  `/headamp` and the hidden `/-prefs`, `/-stat`, `/-show`, `/-libs`, `/-action`, `/-insert`, `/-urec` and
  `/-guiprefs` trees. We run that constructor in Unicorn, using the harness forked from wing-simulator `wingemu.py`,
  and read the objects.
- After templating, the tree collapses to **222 node patterns**, for example `/ch/[01-32]/eq/[1-4]`. Each pattern
  has ordered fields with type, range, steps, taper, unit, exact enum spellings, OSC type and `.scn` format.
- **All 61 FX types**: we ran `Cfxunit::update()` for every `/fx/N/type`, slots 1-8. For each type we have its
  parameter list (names from `Cfxdsp::fxparcfg_*`), ranges, tapers, enums and **defaults**. Slots 1-4 offer
  61 types; slots 5-8 offer **34** (no reverb, delay, chorus, flanger, pitch, CMB or CMB2). This confirms
  pmaillot `Sfxtyp2`. The enum index order comes from the binary and matches the table in `wing-reuse.md` §5.
- **The tapers and the formatter are exact.** `x32fmt.py` is a pure-Python model of `Cparam::getFloat()` and the
  app's private printf `myspf()`. It reproduces the app's `getString()` on **383,259/383,259 steps** of all 80
  distinct numeric definitions, with 0 mismatches. This includes the fader 4-segment law, log frequency/Q, `4k52`
  kilo notation and the `-oo` and `  0.0` special cases.
- **Rivers.scn round-trip through the app itself:** `Cnode::processLine` parses all 2,123 body lines with 0
  rejections. Re-serialising with `Cnode::getAllParams` (the scene writer) reproduces **2,117/2,117 lines
  byte-identically**. The 6 `/-stat/...` tail lines also parse; the console writes them, X32-Edit does not (§4).
- **Validator:** Rivers.scn validates **2124/2124 lines, 8,485 values, 0 errors**. All **124/124** scene node
  patterns appear in it. The FX types used are HALL, ROOM, FAC2, DES2, LEC2 and LIM.
- **Power-on defaults (X016, §8):** X32-Edit embeds the console's init config for 8 models and loads it at
  start-up. Replaying that load in the emulator gives `data/schema/x32-defaults.scn` (X32, 2,118 lines, written by
  the app's own scene writer, validates) and `x32-defaults-internal.scn` (the `/-...` trees).
- **File formats (X016, §6):** emulating X32-Edit's savers pins `.scn`, `.snp`, `.shw`, `.chn`/`.efx`/`.rou`
  and `.bnk` byte-exactly. Samples are in `fixtures/formats/`. Scene, snippet and library files start with a
  128-byte `#4.0# ...` header line; `.shw` starts with `#4.0#\n`; `.bnk` and FX-window `.efx` have no header.
  `validate_scn.py --allow-short` accepts all 134 embedded `#2.0#` factory presets.

## 1. Method

1. `x32emu.py` (forked from wing-simulator `tools/schema-extract/wingemu.py` @ 957b406) maps the arm64 slice into
   Unicorn and binds every import to a Python stub. Additions for X32: `strcat`, `strstr`, `strtod`/`strtol`,
   `atof`, and a real `__DefaultRuneLocale` ctype table. X32-Edit inlines `isspace()`, so the parser needs it.
2. `x32tree.py` calls `Croot::C2`, then `Cnode::createPath`. Object layout (from the inlined constructors such as
   `Cchdelay::Cchdelay`):

   | off | Cnode / Cparam |
   |---|---|
   | +0x08 / +0x10 / +0x18 | next sibling (circular back to the parent), first child, parent |
   | +0x20 | class id (<0xc0, node) or param kind 0xc1 int, 0xc2 enum, 0xc3 lin float, 0xc4 log float, 0xc5 string, 0xc6 fader, 0xc7 level |
   | +0x38 / +0x40 | name / full path |
   | +0x4c, +0x50 | int min / int max (max = steps-1 for floats; maxlen for strings) |
   | +0x54, +0x58 | float min, max (lin) or min, k (log: v = min·e^(k·i)) |
   | +0x5c | current value (always an int step) |
   | +0x60 | format string, or `char*[]` enum table |
   | +0x6c | unit: 0 -, 1 ms, 2 s, 3 Hz, 4 dB, 5 %, 6 ft, 7 m, 8 kHz (`midi_check_fxpar::unit`) |

3. Each parameter's text comes from `Cparam::getString` with its int written directly. We avoid `setInt`, because it
   notifies GUI listeners. FX slots use the `Cfxpar` subclass, whose definition is rewritten by `Cfxunit::update()`
   from `fxalg_sequence[slot][type]` → `Cfxdsp::fxdefs[alg]` → `fxparcfg_<ALG>[]`. The 40-byte entries are
   `{f32 min,max; int steps (<0: log); char *fmt; int unit; f32 default; char *name}`.
4. Round trip: we patch `Cnode::notify`, `Cparam::update`, `Cuserslot::update` and `Crouting::update` to `ret`, in
   emulator memory only. Without the app's runtime singletons these would fault. Then we feed each Rivers line to
   `Cnode::processLine`, replay `Cfxunit::update` after `/fx/N` lines, and call `Cnode::getAllParams`.

Reproduce (about 15 s):
```
python3 -m venv VENV && VENV/bin/pip install unicorn capstone lief
VENV/bin/python -I tools/schema-extract/extract.py --app fixtures/extracted/X32-Edit.app \
    --scn fixtures/Rivers.scn --out data/schema/x32.json [--default-scn /tmp/default.scn]
python3 -I tools/schema-extract/validate_scn.py fixtures/Rivers.scn [--json]
# X016 (a few seconds each): power-on defaults, format samples, factory presets
VENV/bin/python -I tools/schema-extract/x32defaults.py --app fixtures/extracted/X32-Edit.app \
    --out-dir data/schema [--model N] [--models-report]
VENV/bin/python -I tools/schema-extract/x32files.py --app fixtures/extracted/X32-Edit.app \
    --out fixtures/formats [--dump-presets /tmp/presets]
python3 -I tools/schema-extract/validate_scn.py --allow-short /tmp/presets/*
```

## 2. `x32.json` format (`"format": "x32-schema/1"`)

| key | content |
|---|---|
| `source` | app, version, sha256, slice, extractor |
| `kinds`, `tapers` | prose definitions of the field types and taper formulas (§3) |
| `nodes[]` | `{pattern, count, indices, in_scene, fields[]}`. `pattern` uses `[01-32]` or `[01,03,..]` index sets. `in_scene` is false for `/-...` trees. |
| `fields[]` | `name` (the OSC leaf: `/ch/01/eq/1/f`), `type` enum/int/bitset/string/float/fxpar, `osc` i/f/s, plus per type: enum `values` (exact .scn/OSC spelling, index = OSC int); int `range`, `fmt`; bitset `bits`, `range`; string `maxlen`; float `steps`, `taper` lin/log/fader/level, `min`, `max`, `log_k`, `unit`, `fmt`, `examples` {step: text}; `scn` (formatting rule) |
| `fx.slot_type_lists` | `{"1,2,3,4": [61 tokens], "5,6,7,8": [34 tokens]}` in `/fx/N/type` index order |
| `fx.types{TOKEN}` | `name` (long name), `algorithm` (fxdefs index), `type_index` {slot: index}, `npar`, `params[]` (field + `par` "01".., `name`, `default` text) |
| `validation` | `format` (formatter vs app, all steps) and `app_roundtrip` (Rivers via the app's parser/serialiser) |
| `duplicate_nodes` | Croot has two `-show` children with identical subtrees; we keep the first |

An example field, `/ch/[01-32]/eq/[1-4]` `f`: `{"type":"float","taper":"log","steps":201,"min":20.0,"max":19999.99,
"log_k":0.0345388,"unit":"Hz","fmt":"%k1f","examples":{"0":"20.0","50":"112.5","100":"632.5","200":"20k00"}}`.

## 3. Tapers (Cparam::getFloat, float32)

Every parameter is stored as an int step `i` in `[min,max]`. OSC (`Cparam::getOscMessage`): int and enum send `,i i`;
string sends `,s`; all float kinds send `,f i/max`. Incoming floats are quantised to a step.

| taper | formula | examples |
|---|---|---|
| lin | `v = min + (max-min)·i/n` | eq gain -15..+15, 121 steps; pan -100..+100, 101; trim -18..+18, 145; delay 0.3..500 ms, 4998 |
| log | `v = min·exp(k·i)`, `k = ln(max/min)/n` | eq/osc freq 20..20k, 201 steps (k=0.0345388); eq Q 10..0.3, 72 (k<0); HPF 20..400, 101; gate hold 0.02..2000 ms, 101; release 5..4000 ms, 101 |
| fader | n=1023, f=i/n: f≥0.5 → 40f-30; f≥0.25 → 80f-50; f≥0.0625 → 160f-70; i>0 → 480f-90; i=0 → -oo | `/mix/fader`, `/dca/N` fader. +10 dB at 1023, 0 dB at 768 |
| level | the same law with n=160 (161 steps) | send levels, `mlevel`, solo/talk levels |

The thresholds compare `i` with `(n+1)/2`, `/4`, `/16` in integer arithmetic, as in the binary. This is the
4-segment law in Maillot's protocol document.

## 4. `.scn` text formatting

A line is `<node path> <field> <field> ...`. Fields are separated by one space, but each value carries the field's
own padding, so double spaces appear (`/ch/01/gate ON EXP2 -53.5 60.0 1  502  983 0`). A line for a single
parameter, such as `/-stat/selidx Ch19`, is also legal. Readers must split on whitespace and respect `"` quoting.

- enum: the token itself (`LShv`, `PRE`, `ON`, `MIX15`, `B1-8`, `LR+M`, `AUX/CR`).
- string: `"Kick"`, `""` when empty.
- int `%d`. Bitsets `%%%0Nb` print as `%` plus N binary digits, MSB first. Item 1 is the rightmost bit:
  `/ch/01/grp %00000001 %000000` means DCA 1. `/config/talk/A ... %000000111111111111` is an 18-bit destmap.
- floats go through `myspf` (reverse-engineered at 0x10030bdb0, modelled in `x32fmt.fmt_float`):
  `%[+][0][width][.|k][prec]f`.
  1. `v=|v|`; if prec ≤ 3: `v += 0.5·10^-prec`. Rounding is done by addition, and every digit after that is
     truncated.
  2. In `k` (kilo) mode with `v ≥ 1000`: `v /= 1000`, prec+1, and the decimal point is printed as `k`. So 4520 Hz
     prints as `4k52` and 10020 as `10k02`. Rounding is done at the original precision before the division and the extra kilo digit is then
     truncated, so 1139.94 prints as `1k13` (true rounding would give `1k14`) while 1139.99 prints as `1k14`.
  3. `room = width - hasPoint - signShown - intDigits`. With no width (`%.1f`, `%+f`, `%k1f`) the format prints
     `prec` decimals and no padding. If room = 0 and the format has a point, a pad char replaces the point:
     `%3.1f` of 10 gives ` 10`. If room > prec, the value is left-padded by room-prec: `%4.0f` of 27 gives ` 27`,
     because the point slot stays empty. Otherwise `min(room, prec)` decimals are printed, so width beats
     precision: `%+5.2f` of -14.75 gives `-14.7`, and `%4.2f` of 112 gives ` 112`.
- fader and level: if |v| < 0.1, `  0.0`; if v ≤ -90, `  -oo`; otherwise `%+5.1f` (` +1.4`, `-89.5`, `+10.0`).

| field | fmt | examples (step → text) |
|---|---|---|
| eq f / osc f | `%k1f` | 20.0, 112.5, 632.5, 3k55, 20k00 |
| eq g | `%+5.2f` | -15.0, -7.50, +0.00, +15.0 |
| eq q | `%3.1f` | ` 10`, 9.5, 1.8, 0.3 |
| preamp hpf | `%3f` | ` 20`, ` 89`, 400 |
| gate hold | `%4.2f` | 0.02, 6.32, ` 112`, 2000 |
| gate release | `%4.0f` | `  5`, ` 27`, ` 141`, 4000 |
| pan | `%+f` | -100, +0, +100 |
| FX freq | `%.1kf` / `%.0kf` | 1k00, 4k47, 20k00 / 200, 2k0, 20k0 |

Scene file layout (`.scn`):
- Header line: `#4.0# "<name>" "<note>" %<9-bit safes> <hasdata>`, padded with spaces to exactly 127 characters
  plus `\n` (128 bytes; X016, §6).
- Then `getAllParams(root)` in tree order: `/config`, `/ch`, `/auxin`, `/fxrtn`, `/bus`, `/mtx`, `/main`, `/dca`,
  `/fx`, `/outputs`, `/headamp`. One line per node that owns parameters. `-` subtrees are skipped.
- Console-written scenes (Rivers.scn) end with a short `/-stat/...` tail of single-parameter lines (selidx,
  chfaderbank, grpfaderbank, bussendbank, eqband, userbank). X32-Edit 4.4.1's own scene writer does **not**
  write it (X016, emulated): its files end after `/headamp/127`.
- `/fx/N/par` always carries 64 values; parameters beyond the type's `npar` are written as `0`.

## 5. FX catalogue (from the binary)

The index order for slots 1-4 (`/fx/1..4/type`) is: HALL AMBI RPLT ROOM CHAM PLAT VREV VRM GATE RVRS DLY 3TAP 4TAP
CRS FLNG PHAS DIMC FILT ROTA PAN SUB D/RV CR/R FL/R D/CR D/FL MODD GEQ2 GEQ TEQ2 TEQ DES2 DES P1A P1A2 PQ5 PQ5S WAVD
LIM CMB CMB2 FAC FAC1M FAC2 LEC LEC2 ULC ULC2 ENH2 ENH EXC2 EXC IMG EDI SON AMP2 AMP DRV2 DRV PIT2 PIT. This is
identical to `wing-reuse.md` §5.

Slots 5-8: GEQ2 GEQ TEQ2 TEQ DES2 DES P1A P1A2 PQ5 PQ5S WAVD LIM FAC FAC1M FAC2 LEC LEC2 ULC ULC2 ENH2 ENH EXC2 EXC
IMG EDI SON AMP2 AMP DRV2 DRV PHAS FILT PAN SUB (34 entries). The type index differs between slot groups; for
example GEQ2 is 27 in slots 1-4 and 0 in slots 5-8. `fx.types[T].type_index` records both.

Long names come from `_effect_name`, for example "Stereo Combinator" and "M/S Fair Compressor". Parameter
definitions are identical across all slots that offer a type (checked; there are no `slot_differences`).

## 6. File formats written by X32-Edit (X016: emulated writers)

Tool: `tools/schema-extract/x32files.py` runs X32-Edit's own savers in Unicorn and captures the bytes at
`Cfileio::savePreset(path, buf, len, bool)` or `juce::File::replaceWithData(buf, len)`, so nothing passes through
juce file I/O. The samples in `fixtures/formats/` are produced by it (`sample.*`); every sample validates with
`validate_scn.py` (options below). The writers share a few mechanisms:

- **`Cnode::getAllParams(buf, pos, strip, size)`** appends `node` and its subtree at `buf+pos` and returns the
  new end. `strip` characters are cut from the front of every path. With `strip = len(path)+1` a node's own
  parameters come out **one per line** as `<param> <value>` (`type HALL`, `count 0`), and children come out
  relative (`source MIX13 MIX13`, `cue/000 ...`).
- **The `#4.0#` header trick**: the savers write a header node's line at offset 4 with `strip = len(path)-1`
  (only the last path character remains), then overwrite bytes 0-4 with `#4.0#`. Scene, snippet and library
  headers are then space-padded to column 127 and byte 127 is set to `\n`. **Every such file starts with a
  128-byte header line.**
- File names (internal store): `~/.X32-Edit/Xshow/scene.NNN`, `snippet.NNN`, `showfile.shw`,
  `~/.X32-Edit/Xlib/libchan.NNN`, `libfx.NNN`, `librout.NNN`. Exports are copies of these files (`copyFile`).
  A show is saved as `<show>.shw` plus `<show>.NNN.scn` and `<show>.NNN.snp` copies (`.%03d.scn`/`.%03d.snp`).
- There is no `.tsk` filter or format in 4.4.1 ("Tsk" is only a C++ class name).

| file | writer (emulated) | header | body |
|---|---|---|---|
| `.scn` scene | `SceneControl::saveScene` → `Cfileio::saveScene(n)` | 128 B: `#4.0# "<name>" "<notes>" %<9-bit safes> <hasdata>` from `/-show/showfile/scene/NNN` | `getAllParams(root, buf, 128, 0)`: all scene lines, absolute. No `/-stat` tail. |
| `.snp` snippet | `SnippetControl::saveBit(n)` → `Cfileio::saveBit(n)` | 128 B: `#4.0# "<name>" <eventtyp> <channels> <auxbuses> <maingrps> <hasdata>` (decimal masks) from `/-show/showfile/snippet/NNN` | absolute lines selected by the masks (below); single-parameter lines are common (`/ch/01/mix/fader -10.0`) |
| `.shw` show | `Preset::run` (show-save thread) | `#4.0#\n` (6 bytes, no padding) | relative to `/-show/showfile/`: `show <name> <inputs> ... "<version>"`, then `cue/NNN ...` for every cue with `numb != 0`, `scene/NNN ...` and `snippet/NNN ...` for every entry with `hasdata != 0` |
| `.chn` channel preset | `copy2Buffer()` → `Preset::saveLibPreset(0, ...)` | 128 B: `#4.0# <pos> "<name>" 0 %<16-bit scope> <hasdata>` from `/-libs/ch/NNN` (`pos` = slot+1) | strip-relative: `/config "<name>" <icon> <color>` (the source field is dropped), `/delay`, `/preamp`, `/gate`.. `/mix/16`, then the absolute `/headamp/NNN` of the strip's source |
| `.efx` effect preset | `LibraryEffects::copy2Buffer(slot)` → `saveLibPreset(1, ...)` | 128 B: `#4.0# <pos> "<name>" 1 %<flags> <hasdata>`; flags = `fxalg_sequence[slot][type]` (algorithm id) | `type <TYPE>`, `source <L> <R>`, `par <64 values>` |
| `.rou` routing preset | `LibraryRouting::copy2Buffer()` → `saveLibPreset(2, ...)` | 128 B: `#4.0# <pos> "<name>" 2 %<flags> <hasdata>` | absolute: `/config/routing ...`, `/config/routing/{IN,AES50A,AES50B,CARD,OUT,PLAY}`, `/outputs/...` (82 lines), `/config/userrout/{in,out}` |
| `.efx` from the FX window | `Cfxinfobox::buttonClicked` → `Cfileio::saveNode2File(file, /fx/N, 6)` | **none** | `type`, `source`, `par` lines as above |
| `.bnk` | `ChannelMixer::buttonClicked` → `saveNode2File(file, /-guiprefs/bankN, len+1)` | **none** | `count`, `showmix`, `name`, `channels <80 ints>`: an X32-Edit channel-mixer bank layout from its own `/-guiprefs` tree, not console state |

Snippet masks (from emulating `saveBit` with one filter bit at a time; the filter checkboxes are X32-Edit's
`local/scenes/savebits`, 27 eventtyp + 32 channels + 32 auxbuses + 16 maingrps):

- `eventtyp` bits: 0 preamp+delay, 1 config, 2 eq, 3 gate+dyn (+filters), 4 insert, 5 grp, 6 fader+pan, 7 mute
  (`mix/on`), 8 sends 1-8, 9 sends 9-12, 10 sends 13-16, 11 st/mono/mlevel, 12 bus/matrix sends (`/bus/NN/mix/0x`),
  13-16 FX 1-4 (type, source, par), 17-20 FX 5-8 (type, par), 21 `/config/solo`, 22 talkback, 23 routing blocks
  (`/config/routing/IN/1-8`...), 24 outputs, 25 `/config/userrout/in`, 26 `/config/userrout/out`.
- `channels` bit k = `/ch/k+1`; `auxbuses` bits 0-7 `/auxin`, 8-15 `/fxrtn`, 16-31 `/bus/01-16`; `maingrps`
  bits 0-5 `/mtx/01-06`, 6 `/main/st`, 7 `/main/m`, 8-15 `/dca/1-8`.
- An empty selection makes X32-Edit show "Sorry, Snippet has no data!" and write nothing.
- X015 emulated `saveBit` once per filter (all 107) plus once with all filters on
  (`fixtures/formats/sample-all.snp`, power-on state): the body is the console-wide event types 13-26 in bit order,
  then every selected strip (ch, auxin, fxrtn, bus, mtx, main st, main m, dca) with event types 0-12 in bit order,
  always as full node lines. Per strip kind: bit 0 is `preamp`+`delay` on channels, `preamp` on aux-ins and matrices
  only; bit 2 EQ (4 bands on inputs, 6 on bus/mtx/main); bit 3 gate+dyn on channels, dyn only on bus/mtx/main; bit 4
  insert on ch/bus/mtx/main; bit 6 is `mix/fader` (+ `mix/pan` except mtx and main m; DCA `fader`), bit 7 `mix/on`
  (DCA `on`); bits 8-10 input sends; bit 11 `mix/st|mono|mlevel` on inputs and buses; bit 12 matrix sends
  `mix/01-06` of bus and main. Bit 23 is the routing blocks without `/config/routing` itself and without `PLAY`;
  bit 24 is `/outputs/main/NN` + `delay`, `aux`, `p16` + `iQ`, `aes` (no `rec`). `x32_model::show::snippet_layout`
  reproduces both samples byte for byte.

**Scene safes** (X011, from `SceneControl`): X32-Edit's scene list has 8 safe columns after No/Name/Note:
`Rou Out HA Con Ch Bus FX TB` ("Routing I/O", "Out Patch/User", "Preamp (HA)", "Configuration", "Chan Process",
"Buses", "Effects", "Talkback"); `safesClicked(row, col)` toggles bit `0x100 >> (col-4)`, so Rou = bit 8 ... TB =
bit 1 of the 9-bit `%safes`; bit 0 has no column. A set bit protects that group on recall. The node sets per group
are x32-model's reading of the labels (`SceneSafes::group_of`), not taken from console firmware.

**Embedded factory presets.** X32-Edit embeds 134 library presets (`_binary_101`..: 76 channel, 54 effect,
4 routing) in the older `#2.0#` format: header `#2.0# <pos> "<name>" <type> <flags> <hasdata>` (FX flags in
decimal; channel/routing headers are padded like 4.x, FX headers are not). Their lines carry fewer fields
than 4.x (`/dyn ... POST 0` has 13 of 15) and some tokens 4.4.1 never prints (`Freeze 0` for an enum,
`11k5` for a frequency step that prints `11k4`). Checked by emulation: `processLine` assigns tokens in order,
leaves missing fields unchanged, accepts an enum index or ON/OFF for a 2-valued enum, and quantises any number
to the nearest step. One channel preset ("Moshay Mix Bus") has `/eq/5` and `/eq/6`: channel presets can be
recalled onto 6-band buses.
`x32files.py --dump-presets DIR` extracts them (not committed: Behringer content).

**Validator** (`validate_scn.py`, multiple files per call): recognises scene, preset, snippet and show headers;
preset type 0 lines are resolved relative to `/ch/01` (then `/bus/01`, then absolute), type 1 relative to
`/fx/1/`, show lines relative to `/-show/showfile/`; `--base PREFIX` handles headerless files.
`--allow-short` accepts short lines plus the parser-tolerated tokens above. Results: all 134 factory presets
validate with `--allow-short` (53 also strictly); all `fixtures/formats/sample.*` validate (`.chn` needs
`--allow-short` because of the 3-field `/config` line; `.bnk` needs `--base /-guiprefs/bank1/`, the FX-window
`.efx` `--base /fx/2/`).

**Parser rounding** (asked by X010, emulated with `processLine`): text maps to the step whose *value* is
nearest, in the taper's own domain: fader `-10.0` → step 512 (-9.980) rather than 511 (-10.039), the
midpoint being -10.0098; log parameters round in the log domain (geometric midpoint: eq f between steps 113
and 114 switches at 1008.16 Hz, not at the arithmetic 1008.31). `-10` and `-10.0` give the same step.

## 7. Sources and licences

- X32-Edit 4.4.1 (Behringer/Music Tribe, proprietary). Used only for interoperability analysis. Nothing from the
  binary is redistributed except parameter names, enum tokens and numeric ranges, which are needed for protocol
  compatibility.
- Patrick-Gilles Maillot, *Unofficial X32/M32 OSC Remote Protocol*
  (https://sites.google.com/site/patrickmaillot/x32). We cite it as an independent cross-check (fader law,
  `#2.1#` preset headers) and copy nothing from it. pmaillot/X32-Behringer on GitHub is **GPL-3.0**, so code
  must not be copied into this project (we copied none). It includes an X32 emulator (`X32.c`) and scene,
  preset and show tools.
- wing-simulator `tools/schema-extract/wingemu.py` (sibling project, same owner), forked.

## 8. Power-on defaults (X016)

X32-Edit embeds the console's init configs (`# console init config, autogenerated file, do not modify`,
`_binary_11`..`_binary_18`, 46 kB, about 2,340 lines each). They are written in engineering units with relative
lines (`/ch/01`, then `config "" 1 YE 1`, `mix ON -144 ...`). The app loads `init[_Xmdl]` with
`root->loadFromRcFile()` at start-up (`MainContentComponent` constructor) and on Setup > "Initialize ALL settings"
while offline (`MixerSetup::comboBoxChanged`; online it asks the console instead). Tables: 0x10101CA88 (text) and
0x10101CA48 (length). `_Xmdl` comes from the console model string in `SetupModuleTabbedComponent::processMessage`:

| `_Xmdl` | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|
| model | X32 | M32 | M32R | X32C | X32P | T8 | X32RACK | X32CORE |

(`M32C` maps to 8, which has no init table.) `tools/schema-extract/x32defaults.py` replays the load (the same line
splitting as `loadFromRcFile`, plus `Cfxunit::update` after each `/fx/N` line, which the app does via its notify
chain) and writes with the app's own scene writer:

- `data/schema/x32-defaults.scn`: model 0 (X32), 2,118 lines with header `#4.0# "" "" %000000000 1`; validates
  2118/2118 lines with all 124 scene node patterns. Load this (crates/x32-model) instead of the all-step-0 tree.
- `data/schema/x32-defaults-internal.scn`: the `-` trees a scene omits (/-prefs, /-stat, /-action, /-insert,
  /-urec, /-libs, console /-show), 1,268 lines, validates. /-prefs also has the console's
  `# default system preferences` file (`_binary_20`) applied. X32-Edit embeds that file but never references it.
  It holds, for example, `style ablesque`, `bright 80`, `clockrate 48K`, `show_control CUES`.
- 117 init lines are not in X32-Edit's tree and are ignored by the app: `/-prefs/iQ/01-16` and
  `/-prefs/key/00-99` (console-only preferences).
- Highlights: ch/auxin/bus/mtx/main faders `-oo` with mutes off (`mix ON`); FX returns at 0.0 dB, panned
  -100/+100 alternately; buses named `MixBus 1`-`MixBus 12` (CY) and `Fx 1`-`Fx 4` (MG, buses 13-16); DCAs
  `DCA 1`-`DCA 8` at 0.0 dB; `/config/osc -40.0 100.2 1k00 F1 PINK 0`; talkback A/B -12 dB, EXT;
  solo `0.0 LRAFL`. FX: 1 VRM, 2 HALL, 3 DLY, 4 CRS (sources MIX13-16 = the Fx buses), 5-7 GEQ2, 8 GEQ.
  `/outputs/main/01-14` take sources 4-17 and `15/16` take 1/2; headamps are `+0.0 OFF`.
- Other models (`x32defaults.py --models-report`): M32 is identical. M32R, X32C, X32P and X32RACK differ in 6
  lines (16 local inputs, `IN`/`CARD` routing blocks 3-4 = `A1-8 A9-16`, `/outputs/main/07,08,15,16`).
  X32CORE differs in 14 lines (AES50 routing and its user-control layout). T8 differs in 113 lines (talk INT,
  no bus or DCA names, DCAs at -oo, gate defaults, aux-in send taps PRE, output map).

## 9. Gaps and open items

- The init configs and writers are confirmed only by emulating X32-Edit. A file saved by the real console (show,
  snippet, preset) would confirm that the console writes the same headers; Rivers.scn already shows the
  console adds the `/-stat` tail to scenes. Human step: save one show with a cue, scene and snippet on a real X32
  or X32-Edit, then diff it against `fixtures/formats/`.
- How the console's own `/-prefs/key` and `iQ` defaults and the system-preferences file interact with
  /-prefs on power-on is inferred, not observed.
- `/-guiprefs` is X32-Edit's own preference tree, not the console's. It is kept in the schema with
  `in_scene: false`.
