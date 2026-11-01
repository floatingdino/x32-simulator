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
  byte-identically**. The 6 `/-stat/...` tail lines also parse; the scene saver appends them separately.
- **Validator:** Rivers.scn validates **2124/2124 lines, 8,485 values, 0 errors**. All **124/124** scene node
  patterns appear in it. The FX types used are HALL, ROOM, FAC2, DES2, LEC2 and LIM.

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
     prints as `4k52` and 10020 as `10k02`. Because rounding happens before the division, 1139.99 prints as `1k13`.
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
- Header line: `#4.0# "<name>" "<note>" %<9-bit safes> <flag>`, padded with trailing spaces.
- Then `getAllParams(root)` in tree order: `/config`, `/ch`, `/auxin`, `/fxrtn`, `/bus`, `/mtx`, `/main`, `/dca`,
  `/fx`, `/outputs`, `/headamp`. One line per node that owns parameters. `-` subtrees are skipped.
- Then a short `/-stat/...` tail, written as single-parameter lines (selidx, chfaderbank, grpfaderbank,
  bussendbank, eqband, userbank).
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

## 6. Other file formats (brief; from embedded presets and strings in X32-Edit)

X32-Edit's file filters: `*.scn` (plus `*.001`-`*.100` numbered scene exports), `*.chn`, `*.efx`, `*.rou`, `*.snp`,
`*.shw`, `*.bnk`. There is **no `.tsk` filter or format** in 4.4.1. The string "Tsk" is only a C++ class name, so
`.tsk` is probably not an X32 format; this needs confirming.

- **Library presets** (`.chn` channel, `.efx` effect, `.rou` routing). X32-Edit embeds 134 factory presets in
  this format. Header: `#2.0# <slot> "<name>" <type> <arg> 1`, where `<type>` 0 = channel, 1 = effect,
  2 = routing. pmaillot's tools write `#2.1#`.
  - Channel: `<arg>` is a 16-bit `%` scope bitmask (which sections are stored). Body lines are relative to the
    strip, for example `/config "KICK" 1 GN` and `/eq/4 PEQ 1k60 +3.25 1.6`.
  - Effect: `<arg>` is the FX type index. The body is relative and has no leading slash: `type PHAS`,
    `source MIX1 MIX2`, `par ...`.
  - Routing: `<arg>` is a `%` scope mask. The body has absolute `/config/routing/...` lines.

  The 2.0 presets carry **fewer fields per line** than 4.x scenes (`/dyn ... POST 0` has 13 of 15). The app's
  parser (`updateFromStringPos`) assigns tokens to fields in order and leaves the rest unchanged. The on-console
  library index is `/-libs/{ch,fx,r}/001..100 {pos, name, type, flags, hasdata}`.
- **Show** (`.shw`): the show-file tree, saved as `/-show/showfile/show {name, inputs, mxsends, ... version}`,
  `/-show/showfile/cue/000..499 {numb, name, skip, scene, bit, miditype, midichan, midipara1, midipara2}`,
  `/-show/showfile/scene/000..099 {name, notes, safes, hasdata}` and
  `/-show/showfile/snippet/000..099 {name, eventtyp, channels, auxbuses, maingrps, hasdata}`. It is saved together
  with `<show>.NNN.scn` scene files and `<show>.NNN.snp` snippet files (the format strings `.%03d.scn` and
  `.%03d.snp`). The exact `.shw` header was not found statically.
- **Snippet** (`.snp`): a header like the scene header, then a subset of scene lines selected by `eventtyp`,
  `channels`, `auxbuses` and `maingrps` masks. Not verified against a real file.
- **Bank** (`.bnk`): user-assign banks (`Cuserbank`, `/config/userctrl` and `/-stat/userbank`). Format not
  examined.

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

## 8. Gaps and open items

- Power-on defaults for non-FX parameters are not extracted. A freshly constructed tree holds step 0 everywhere,
  and the real defaults come from an init scene. The string pool contains an older-format init text, at the
  strings starting `/config/chlink OFF...`.
- The header formats for `.shw`, `.snp` and `.bnk` are not confirmed. We need sample files, or emulation of
  `Cfileio::saveNode2File` and the show saver.
- The validator is strict: it requires a full field count. Version-2.0 presets (short lines) would need an
  `--allow-short` mode.
- `/-guiprefs` is X32-Edit's own preference tree, not the console's. It is kept in the schema with
  `in_scene: false`.
