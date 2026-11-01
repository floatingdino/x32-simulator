# X32 signal flow, tap points and routing (X004)

Status: research output for X004 (2026-11-01). Companion: `docs/research/models.md` (every gate/dyn/EQ mode and every
FX type). Exact node paths, value tapers and enum spellings are owned by X003 (`data/schema`); this document owns
*where* each block and tap sits in the audio path and how linking changes the topology.

Evidence tags used below:

| Tag | Source | Notes |
|---|---|---|
| **[O]** | P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol* v0.64 (2016-06-27), copy at wiki.munichmakerlab.de (see Sources) | node paths, ranges, enum lists; pre-fw-3/4 in places |
| **[E]** | Maillot's X32 emulator `X32.c` (github.com/pmaillot/X32-Behringer), `XVERSION "4.06"`, "tested with xedit 4.12" | fw 4.x enum lists and FX parameter formatting |
| **[S]** | `fixtures/Rivers.scn` (header `#4.0#`, i.e. fw 4.x scene) | exact field order actually written by a console |
| **[M]** | Behringer *X32 Digital Mixer User Manual* (PDF, "Preliminary" header, fw 2.x content), incl. the **block diagram (p. 70)** and FX descriptions (pp. 21-28) | processing order, block diagram labels |
| **[M32]** | Midas M32 user manual (manualslib pp. 42-54) | FX "inspired by" lines; same engine as X32 |
| **[W]** | Drew Brashler, "X32 Output Tap - Pre Fader & Pre Fader+M" (2017) and other dBB Audio tutorials | practitioner descriptions of tap behaviour |
| **[X]** | strings in `fixtures/extracted/X32-Edit.app` (X32-Edit 4.4.1) | FX names/ids present in the shipping editor |
| **[I]** | inferred from the above | must be verified on hardware or by X003's editor/emulator work; listed in section 16 |

## 1. Engine overview

```
 INPUT SOURCES                         PROCESSING (48 kHz / 44.1 kHz, 40-bit float [M spec])                OUTPUTS
 ─────────────                         ─────────────────────────────────────────────                       ───────
 Local XLR 1-32 (headamp 000-031)      32 input channels  ch/01..32  (full strip, section 3)
 AES50-A 1-48  (headamp 032-079)  ──►  8 aux inputs      auxin/01..08 (trim/pol/EQ4, section 4)  ──┐
 AES50-B 1-48  (headamp 080-127)  │    8 FX returns      fxrtn/01..08 = FX1L..FX4R (EQ4, sect. 4) ──┤
 Card (X-USB/X-LIVE) 1-32         │                                                               │ 16 mix sends (taps),
 Aux in 1-6, USB player L/R       │    channel source select: any input signal, Aux 1-6, USB L/R,   │ LR assign+pan,
 Talkback (int/ext), oscillator   │    FX 1L..4R returns or Bus 01-16 (/ch/xx/config/source) [O]    │ M/C assign+level
          │                       │                                                               ▼
  /config/routing IN blocks of 8 ─┘   ┌─────────────────────────┐   ┌──────────────────────┐  ┌─────────────────────┐
  (+ fw4 user-in patch /config/       │ 16 mix busses bus/01..16│   │ Main LR  main/st     │  │ Main M/C  main/m    │
   userrout/in) [S]                   │ Ins EQ6 Dyn fdr pan     │──►│ Ins EQ6 Dyn fdr bal  │  │ Ins EQ6 Dyn fdr     │
                                      │ LR/M-C assign, 6 MX sends│   │ 6 MX sends           │  │ 6 MX sends          │
                                      └─────────────────────────┘   └──────────────────────┘  └─────────────────────┘
                                                 │ MX sends (taps)            │                         │
                                                 ▼                            ▼                         ▼
                                      ┌──────────────────────────────────────────────────────────────────────────┐
                                      │ 6 matrices mtx/01..06: polarity, Ins, EQ6 (+X-over types), Dyn, fader    │
                                      └──────────────────────────────────────────────────────────────────────────┘
 FX rack: 8 true-stereo slots. FX1-4: send/return (source L/R = MIX1-16 or M/C) or insert (source INS); returns on
 fxrtn 1-8. FX5-8: insert only. Any slot half (FXnL / FXnR) can be an insert on any ch/bus/main/mtx (section 9).
 OUTPUT PATCH: /outputs/{main 1-16 (local XLR, with delay), aux 1-6, p16 1-16, aes 1-2, rec 1-2}/src + tap
   (+ fw4 polarity flag) [O][S]; AES50-A/B and card outputs mirror blocks of 8 of those signals (/config/routing) [O].
 MONITOR: solo bus (PFL/AFL) / monitor source -> dim, mono, delay -> Monitor L/R + phones; talkback A/B; oscillator.
```

Counts (fixed, [M][O]): 32 input ch, 8 aux in, 8 FX return channels (4 stereo), 16 mix busses, main LR, main M/C,
6 matrices, 8 DCAs, 6 mute groups, 8 FX slots, 6 aux sends/returns, 16 local XLR outs, 16 P16 outs, 2 AES outs,
USB recorder (2-track), 128 headamps (local + 2x AES50 48).

## 2. Input routing (pre-strip)

- **Headamps** `/headamp/000..127/{gain -12..+60 dB (0.5 dB), phantom}`: 000-031 local XLR, 032-079 AES50-A
  devices, 080-127 AES50-B devices [O][S]. Gain is analog in hardware; the simulator applies it as a digital gain
  (+ optional preamp colour) on the corresponding *source signal* before the routing blocks (`/ch/xx/preamp/trim`
  is the digital trim inside the channel, used for digital sources) [O].
- **Routing blocks** `/config/routing/IN` (4 blocks of 8 for ch 1-32 + 1 AUX block for aux in 1-6),
  `/config/routing/AES50A|AES50B|CARD|OUT` (output blocks), and (fw 4) `/config/routing/PLAY` with
  `/config/routing REC|PLAY` switching between the record and playback block sets [S]. fw 4 adds the user patch
  `/config/userrout/in` (32 entries) and `/config/userrout/out` (48 entries) that the `UIN1-8..UIN25-32` block
  values refer to [S]. Entries choose blocks of 8: `AN1-8.., A1-8..A41-48, B1-8..B41-48, CARD1-8..CARD25-32` (+ `UIN`
  in fw 4) [O][S]. Output blocks additionally offer `OUT1-8, OUT9-16, P161-8, P169-16, AUX1-6/Mon, AuxIN1-6/TB` [O].
- **Channel source** `/ch/xx/config/source` 0..64 = `OFF, In01-32, Aux 1-6, USB L, USB R, Fx 1L..Fx 4R, Bus 01-16`
  [O] (the 4th field of `/ch/xx/config` in [S]). An input channel can therefore be fed by an FX return or a mix bus
  (feedback loops are the user's problem; engine must tolerate cycles with one block of delay, section 15).
- **Aux in sources** `/auxin/xx/config/source` same list [O]; default aux 1-6 = aux returns, 7-8 = USB player L/R
  [M][S].
- **Card in/out**: the simulator's virtual 32x32 device is the X-USB card ("CARD" blocks).

## 3. Input channel strip (ch/01..32)

### 3.1 Processing order

```
 source ─► headamp gain / digital trim ─► polarity ─► [delay?] ─► LOW CUT ─►(T1 IN/LC)─► GATE/EXP/DUCK ─►
   [INSERT if pos=PRE] ─►(T2 <-EQ)─► [DYN if pos=PRE] ─► EQ 4-band ─►(T3 EQ->)─► [DYN if pos=POST] ─►
   [INSERT if pos=POST] ─►(T4 PRE)─► automix gain? ─► MUTE ─► FADER (x DCA) ─►(T5 POST)─► PAN/BAL ─► LR, M/C
                                                                                         └► sends 1-16 (tap per pair)
```

| Step | Node(s) | Facts | Evidence |
|---|---|---|---|
| Trim | `/ch/xx/preamp/trim` -18..+18 dB (0.25) | digital trim, for digital sources | [O][S] `/ch/01/preamp -16.8 ON ON 24 27` |
| Polarity | `/ch/xx/preamp/invert` | | [O][S] |
| Low cut | `/ch/xx/preamp/hpon`, `hpslope` 12/18/24 dB/oct, `hpf` 20..400 Hz (101 log steps) | In fw 4 the 3rd field of `/ch/xx/preamp` is the low-cut on/off (phantom lives on `/headamp`); v0.64 doc calls `hpon` "phantom" - superseded | [O][S] |
| Delay | `/ch/xx/delay/{on,time 0.3..500 ms (0.1)}` | Position in chain **unknown**: shown on the Config/Preamp page next to Insert; block-diagram text lists "COMP/EXPAN DELAY" after dynamics | [O][M] **[I]** |
| Gate | `/ch/xx/gate/*` modes EXP2/EXP3/EXP4/GATE/DUCK, key source + key filter | before EQ and before the pre-EQ tap | [O][M][W] |
| Insert PRE | `/ch/xx/insert/{on,pos PRE/POST,sel}` | PRE = after gate, before EQ ("swappable between post-EQ and pre-EQ") ; <-EQ tap is after a PRE insert | [M][W] |
| Dynamics | `/ch/xx/dyn/*`, `pos` PRE/POST (pre- or post-EQ), key source, key filter, mix 0..100 % | factory default POST (fw 1.12 forum report) | [O][M][W] |
| EQ | 4 bands, `/ch/xx/eq/[1-4]/{type,f,g,q}` | types LCut LShv PEQ VEQ HShv HCut | [O][M] |
| Insert POST | | after EQ/dyn; **conflict**: [W] says the PRE (pre-fader) tap is *before* a POST insert | [M] vs [W] **[I]** |
| Mute / fader | `/ch/xx/mix/{on,fader}` | fader 1024 steps, 4-segment law (section 12) | [O] |
| Pan | `/ch/xx/mix/pan` -100..+100 (2) | balance on linked pairs | [O] |
| LR assign | `/ch/xx/mix/st` | | [O] |
| M/C assign + level | `/ch/xx/mix/{mono, mlevel}` | mono/centre send level is post-fader (after the fader, independent of LR pan) [I] | [O][M] |
| Sends | `/ch/xx/mix/01..16/{on,level}` + odd sends `/pan,/type` (+ fw4 5th field) | section 7 | [O][S] |
| Automix | `/ch/xx/automix/{group OFF/X/Y, weight -12..+12 dB}`, `/config/amixenable X Y` | node on all 32 channels in fw 4 but only ch 1-8 offer X/Y (schema enum); fw 3.0 "Dugan-style gain sharing on two independent groups" for ch 1-8. X03B: detect on `PRE`, gain on the post-fader path (pre-fader sends not automixed) [I]; law `sqrt(Pw_i / sum Pw)` (`x32_engine::mix::automix`) | [S][W] |
| DCA / mute grp | `/ch/xx/grp/{dca bitmap 8, mute bitmap 6}` | | [O][S] |

Block diagram text for the channel (p. 70 [M]) reads, in order: `CH 1-32 | LOW CUT | GATE/DUCK | INSERT | 4-BAND EQ |
INSERT | COMP/EXPAN | DELAY | KEY-IN | Pre EQ Post EQ | ... | MUTE | FADER | PAN (LR) / PAN (LCR)`, and the selectable
channel tap list `Pre HP / Pre Gate / Post Gate / Pre EQ / Post EQ / Pre Fader / Post Fader / Post Pan` plus the
labels `PRE LOW CUT OUT`, `POST FADER OUT`, `INSERT SEND`, `INSERT RETURN`. The diagram's tap list is from an
early firmware; the shipping tap enums are the ones in section 7.

### 3.2 Channel tap points (all strips use the same names)

| Tap | Enum (sends / outputs) | Position on an input channel | Notes |
|---|---|---|---|
| T1 | `IN/LC` | after input, trim, polarity and **low cut** ("directly after the Input, Preamp Gain and Low Cut" [W]) | before gate |
| T2 | `<-EQ` | after gate and after a PRE insert, before EQ [W] | with dyn=PRE it is **not specified** whether T2 includes the dynamics; working assumption: T2 is immediately before the EQ, so it *includes* dyn PRE [I] |
| T3 | `EQ->` | immediately after EQ; includes dyn when dyn=PRE, excludes it when dyn=POST [W] | |
| T4 | `PRE` | pre-fader, pre-mute; after dyn POST [W] | relation to POST insert disputed (section 16 Q1) |
| T5 | `POST` | post-fader, post-mute, post-DCA | for sends: pre-pan except for linked bus pairs, where the odd send's pan applies |
| T6 | `GRP` (sends only) | "subgroup" send: post-fader, follows LR pan [I]; used when a bus is a subgroup | [O] lists it; level semantics to verify |
| +M | `IN/LC+M, <-EQ+M, EQ->+M, PRE+M` (outputs only) | same point but **follows the channel mute** ("with mutes enabled" [W]) | `POST` already includes mute |

For bus / main / matrix strips the same names mean: `IN/LC` = strip input (sum), `<-EQ` = before the 6-band EQ
(after a PRE insert), `EQ->` = after EQ (including dyn if dyn=PRE), `PRE` = pre-fader, `POST` = post-fader [O][I].

## 4. Aux input and FX return channels

| Strip | Processing (in order) | Evidence |
|---|---|---|
| Aux in `auxin/01..08` | source select -> trim -18..+18 dB + polarity (`/auxin/xx/preamp`) -> **4-band EQ** -> mute/fader -> pan -> LR / M/C / 16 sends (same tap enum), DCA/mute groups. **No** low cut, gate, dynamics or insert. | [O][S] `/auxin/01/preamp +3.3 OFF` |
| FX return `fxrtn/01..08` | fixed source FX1L, FX1R, ..., FX4L, FX4R -> **4-band EQ** -> mute/fader -> pan -> LR / M/C / 16 sends. **No** trim, polarity, gate, dyn, insert. FX5-8 have no return channels. | [O][M][S] |

Aux / FX-return taps: `IN/LC` = after source/trim (no low cut exists), `<-EQ`/`EQ->` around the EQ, `PRE`, `POST` [I].
Block diagram labels for FX returns: "Pre Fader / Post Fader / Post Pan" [M].

## 5. Mix bus strip (bus/01..16)

Order per manual [M]: **Insert (pre/post-EQ) -> 6-band parametric EQ -> compressor/expander (pre/post-EQ) -> mute/fader
-> sends to 6 matrices -> main LR pan -> mono/centre level**. Nodes [O][S]:

- `/bus/xx/dyn/*` (same dyn as channels, **with** key source `keysrc` and key filter), `/bus/xx/insert/*`,
  `/bus/xx/eq/[1-6]/*` (types LCut..HCut only), `/bus/xx/mix/{on,fader,st,pan,mono,mlevel}`,
  `/bus/xx/mix/01..06/{on,level}` + odd `/pan,/type` (type enum `IN/LC, <-EQ, EQ->, PRE, POST`), `/bus/xx/grp`.
- No gate, no low cut, no trim/polarity on busses.
- Bus input = sum of all channel/aux/FX-return sends to that bus (and oscillator / talkback when routed there).
- A bus can be **source of an input channel** (`/ch/xx/config/source` Bus 01-16) and of a dynamics key.
- Bus send tap presets ("Bus Configuration" pre/post/group per bus pair, in Setup) are UI conveniences that write the
  per-send `type`; the engine only needs the per-send type [M][I].

## 6. Main LR, main M/C and matrices

| Strip | Order / facts | Evidence |
|---|---|---|
| Main LR `main/st` | Insert (pre/post) -> 6-band EQ (type enum includes crossover types, see below) -> dyn (no key source) -> mute/fader -> balance (`/main/st/mix/pan`) -> out; 6 matrix sends `/main/st/mix/01..06` with taps `IN/LC..POST` and pan on odd sends | [O][M][S] `/main/st/dyn ... POST 100 OFF` (no keysrc field) |
| Main M/C `main/m` | same as LR, mono; 6 matrix sends | [O][M] |
| Matrix `mtx/01..06` | **sources only: mix bus 1-16 sends + main LR + main M/C sends** ("fed exclusively by MAIN LRC and Mix Bus 1-16" [M]) -> polarity `/mtx/xx/preamp` (invert) -> Insert (pre/post) -> 6-band EQ -> dyn (no key source) -> mute/fader -> out | [M][O][S] |

- **Crossover filter types** (`BU6, BU12, BS12, LR12, BU18, BU24, BS24, LR24` = Butterworth / Bessel / Linkwitz-Riley
  6..24 dB/oct) are accepted on **EQ band 1 and band 6** of matrices (and main LR / M/C per [E]); when band 1
  (resp. 6) uses a crossover type, band 2 (resp. 5) is ignored [O]. [S] has `/mtx/01/eq/1 BU24 120.5`.
- Linked matrices (`/config/mtxlink 1-2, 3-4, 5-6`) form stereo matrices; sends from a bus/main to a linked pair use
  the odd send's level + pan [O][I].
- Main LR is always stereo; M/C is a separate mono bus with its own fader [M].

### 6.1 Mono / centre and LCR

- `/config/mono/mode` = `LR+M` (default) or `LCR` [O][E][S] (`/config/mono LR+M OFF`).
- `LR+M`: M/C is an independent mono bus; every strip with `mix/mono` = ON sends to it at `mix/mlevel`
  (-oo..+10 dB, 161 steps) post-fader [O][M]. LR assignment (`mix/st`) and pan are independent of M/C.
- `LCR`: the channel pan control pans across L-C-R ("PAN (LCR)" in the block diagram [M]); M/C carries the centre.
  The exact LCR pan law and the role of `mlevel` in LCR mode are **[I]** (section 16).
- `/config/mono/link` ("M/C depends on Main LR", Setup / Global link preferences) [O]: when ON the main LR fader
  acts like a DCA on M/C (the M/C fader does not move; forum reports [S]) and main LR's mute mutes M/C [I] (X065).
- `/config/solo/masterctrl` = "Use Master Fader" (X32-Edit solo options), "allows the Main Fader/mute button to
  control the solo/mon output" (manual 7.10.1) [M]; `/config/solo/mute` = monitor mute [S] (X065, `mix::monitor`).
- `/config/tape/gainL|gainR` = USB recorder input trim L / R (manual 7.11.2) [M]; `autoplay` = the USB player plays
  the next track (7.11.1) [M].

## 7. Sends and their taps

- 16 sends per input channel, aux in, FX return [O]. Odd sends (01,03,..,15) carry `pan` and `type` for the
  **pair** (01/02, 03/04, ...); even sends carry only `on` and `level` [O][S] (`/ch/01/mix/01 ON +3.3 +0 PRE 0`,
  `/ch/01/mix/02 ON +3.3`). fw 4 adds a 5th field on odd sends (`0` in [S]; X003 to name it, likely "pan follow").
- **Send type enum** (input strips): `IN/LC, <-EQ, EQ->, PRE, POST, GRP` [O][E]. Bus/main sends to matrices:
  `IN/LC, <-EQ, EQ->, PRE, POST` [O].
- **Linked busses** (`/config/buslink`): the pair behaves as a stereo bus; the source's odd send provides level and
  pan for both sides (even send ignored) [O][I]. For an unlinked pair the odd send's pan is ignored [I].
- Send from a **linked (stereo) channel pair** to a mono bus: L and R are summed [I]; to a stereo bus the channel's
  L feeds bus L and R feeds bus R, pan acting as balance [I].
- `GRP` type: send acts as a subgroup assignment (post-fader, post-pan); X32 users configure busses as subgroups this
  way (`/ch/01/mix/13 ON -oo +0 GRP 0` in [S]). Whether the send level is applied in GRP mode is **[I]**.
- Send level taper: 161-step "level" law (-oo..+10 dB) [O].

## 8. Output patch and output taps

- `/outputs/main/01..16/{src,pos,(invert)}` + `/delay/{on,time 0.3..500 ms}` (local XLR outs), `/outputs/aux/01..06`,
  `/outputs/p16/01..16` (+ Turbosound iQ settings, control only), `/outputs/aes/01..02`, `/outputs/rec/01..02`
  (USB recorder) [O][S] (`/outputs/main/01 4 POST OFF` = src, tap, polarity).
- `src` 0..76 = `OFF, Main L, Main R, M/C, MixBus 01-16, Matrix 1-6, DirectOut Ch 01-32, DirectOut Aux 1-8,
  DirectOut FX 1L-4R, Monitor L, Monitor R, Talkback` [O].
- `pos` (tap) 0..8 = `IN/LC, IN/LC+M, <-EQ, <-EQ+M, EQ->, EQ->+M, PRE, PRE+M, POST` [O]; applies to the selected
  source strip (a direct out of ch 5 at `<-EQ`, or a bus output at `PRE`, etc.).
- Output delay (local outs only) 0.3..500 ms, applied after the tap [O].
- AES50 A/B and card outputs carry blocks of 8 of the *output* signals (`OUT1-8` = local outs 1-8 after their
  src/tap/delay, `P161-8` = P16 1-8, `AUX1-6/Mon` = aux outs 1-6 + monitor L/R, `AuxIN1-6/TB`) or blocks of inputs
  (direct input patch-through) [O]. fw 4 adds per-output user patch via `/config/userrout/out` [S].
- The **virtual card** (X-USB, 32 ch) is the simulator's host-facing output: `/config/routing/CARD` blocks decide what
  REAPER receives [S].

## 9. FX rack and inserts

- 8 true-stereo slots `/fx/1..8` [M]. **FX1-4**: any of 61 types; `/fx/n/source/{l,r}` = `INS, MIX1..MIX16, M/C`
  [O][S] (`/fx/1/source MIX15 MIX15`). Source `MIXn`/`M/C` = send effect, input taken from that bus output (bus
  post-fader [I]); output returns on `fxrtn` 2n-1/2n. Source `INS` = the slot is used as an insert.
- **FX5-8**: 34 types (no reverbs/delays/chorus/flanger/pitch/combinations/rotary/dimension/combinator), insert only,
  no source selection, no return channels [O][E][M].
- **Insert selection** `/{ch,bus,mtx,main/st,main/m}/xx/insert/sel` = `OFF, FX1L, FX1R, ..., FX8L, FX8R, AUX1..AUX6`
  [O]. A mono strip inserts into one half of a slot; **both halves of a dual-type FX can be inserted into different
  strips** ("Both sides of a dual type effect can be used as inserts on different channels or buses" [M]); a linked
  stereo pair / stereo bus uses both halves [M][I]. The console warns when one slot half is inserted twice [M]; the
  engine must reject (or mirror the console's behaviour for) double use. `/-insert/fx[1-8]{L,R}`, `/-insert/aux[1-6]`
  report which strip owns each insert [O].
- `AUX1..AUX6` inserts loop through physical aux send/return 1-6 (external hardware insert) [O]; in the simulator this
  maps to a host I/O loop or a passthrough.
- Inserting a **stereo-type** FX on a mono strip: only that half's input/output is used; whether the FX receives the
  mono signal on both inputs is **[I]**.
- FX latency: every FX is assumed latency-free relative to the dry path except where the algorithm needs look-ahead
  (precision limiter); X32 does not report FX latency [I].

## 10. DCA and mute groups

- 8 DCAs `/dca/1..8/{on,fader}` + config [O][S] (`/dca/1 OFF -0.6`: `on` field is the DCA *mute* switch state).
  Members: `grp/dca` bitmap on ch, auxin, fxrtn, bus, (fw 4.06: mtx, main) [O][E]. DCA fader offsets the member
  fader in dB (sum of all assigned DCAs) and DCA mute mutes the member [I, standard VCA behaviour]. DCA levels affect
  `POST` taps only.
- 6 mute groups `/config/mute/1..6` (state) + `grp/mute` bitmaps [O][S]. A muted group mutes members like the mute
  button (pre-fader taps without `+M` keep passing) [W][I].

## 11. Solo, monitor, talkback, oscillator

- **Solo bus** (stereo): `/config/solo/chmode PFL|AFL` (input strips), `busmode`, `dcamode` [O][S]. PFL = channel
  `PRE` tap (mono channels to both sides) [I]; AFL = post-fader **post-pan** stereo [M block diagram "Post Fader Post
  Pan"]. DCA solo solos its members [I]. `exclusive` (last-solo), `followsel`, `followsolo`, `mute` (mute monitor when
  ... [I]), `dimpfl`.
- **Monitor source** `/config/solo/source` = `OFF, LR, LR+C, LRPFL, LRAFL, AUX56, AUX78` + `sourcetrim` -18..+18 dB
  [O][E]; solo overrides the source while any solo is active [I]. `LR+C` = L+C / R+C sums (block diagram
  "L+C/R+C MIX") [M].
- Monitor processing: `level` (-oo..+10, 161), `dim` + `dimatt` -40..0 dB, `mono`, `delay` + `delaytime` 0.3..500 ms
  [O]; outputs Monitor L/R (selectable as output source) and phones [M][O].
- **Talkback**: `/config/talk/{enable, source INT|EXT}`, `/A` and `/B` each `{level, dim, latch, destmap}` with
  `destmap` an 18-bit bitmap (bus 1-16, LR, M/C) [O][S] (`/config/talk/A -12.0 OFF OFF %000000111111111111`).
  Block diagram shows a fixed compressor and gain in the talkback path ("TALKBACK COMP ON GAIN") [M]. `dim` dims the
  monitor while talking [I]. Talkback is also an output source.
- **Oscillator**: `/config/osc/{level, f1, f2 (20..20k, 121 log steps), fsel F1|F2, type SINE|PINK|WHITE, dest}`
  [O][S]; `dest` 0..25 = `MixBus 1-16, L, R, L+R, M/C, Matrix 1-6`; on/off via `/-stat/osc/on` [O]. Injection
  point: summed into the destination bus input [I] (block diagram "OSCILLATOR ... GENERATE GAIN").
- **Simulator (X038)**: `crates/x32-engine/src/mix/monitor.rs` / `generator.rs` docs list every choice marked [I]
  above and below: solo replaces the source; mono PFL at unity on both sides; AFL = post-pan; `dimpfl` = PFL x
  `dimatt`; key solo = gate key (`/-stat/keysolo`); `LR` = `LRAFL` = main POST, `LRPFL` = main PRE, `AUX56/78` = raw
  aux in 5-8; `cr` = `phones` = Monitor L/R; noise at the sine's RMS; oscillator / talkback summed into the
  destination (not replacing it); talkback compressor not modelled; `masterctrl` and solo `mute`
  modelled since X065 (`mix::monitor` docs).
- **RTA** (fw 2.0): source selectable, pre/post EQ per channel view [M]; metering only (X039).

## 12. Fader, pan and level laws

- **Fader** (`mix/fader`, 1024 steps 0.0..1.0): four linear segments in dB, breakpoints at -10, -30, -60 dB;
  `f>=0.5: dB=40f-30`, `f>=0.25: 80f-50`, `f>=0.0625: 160f-70`, else `480f-90` (0 = -oo); 0 dB at 0.75, +10 dB at 1.0
  [O appendix]. Internal -oo reported as -144 dB (forum note in [O]).
- **Send / mono / talk / solo levels**: 161-step "level" table, -oo..+10 dB [O appendix].
- **Pan law**: not documented. Working assumption: constant-power (-3 dB at centre) for mono channels into LR, balance
  (attenuate the opposite side only, 0 dB at centre) for linked pairs and stereo busses [I] - measure (section 16).
  X036 decision (`crates/x32-engine/src/mix/law.rs`): a console-written scene stores each side of a linked pair as
  its own pan at -100 / +100 (Rivers.scn), so every mono strip uses one constant-power law (`PAN_LAW`) and a linked
  pair is unity per side without a separate balance law; main LR `pan` is a balance (`MAIN_BALANCE_LAW`).

## 13. Linking rules

| Link | Node | Effect |
|---|---|---|
| Channel pairs (odd/even) | `/config/chlink 1-2 .. 31-32` | stereo channel; parameters mirrored; pan becomes balance [O][M] |
| What is linked | `/config/linkcfg/{hadly, eq, dyn, fdrmute}` | headamp+delay / EQ / dynamics / fader+mute linked when ON [O][S] (`/config/linkcfg ON ON ON ON`) |
| Aux in pairs | `/config/auxlink 1-2..7-8` | [O] |
| FX return pairs | `/config/fxlink 1-2..7-8` | FX1-4 return as stereo strips [O] |
| Bus pairs | `/config/buslink 1-2..15-16` | stereo bus; sends use odd send level+pan [O][I] |
| Matrix pairs | `/config/mtxlink 1-2, 3-4, 5-6` | stereo matrix [O] |
| Dynamics detector on a linked pair | | stereo-linked detection (max of L/R) [I] |
| Gate detector on a linked pair | | stereo-linked [I] |

Linking is a control-plane mirror for most parameters; the DSP consequences are (a) shared detector for gate/dyn,
(b) pan -> balance, (c) stereo send semantics, (d) stereo insert uses both FX halves.

## 14. Sample rate, precision, latency

- 44.1 / 48 kHz, 40-bit floating-point processing, I/O latency (console input to output) **0.8 ms**, network latency
  (stagebox in -> console -> stagebox out) 1.1 ms [M spec p. 69].
- Simulator target: 48 kHz, 32..64-sample blocks (ARCHITECTURE.md); internal processing in f32 with f64 where
  needed (long IIR, reverbs) - 40-bit float is ~f32 precision with a wider exponent.

## 15. Engine DAG implied (for X021/X035/X036)

```
 sources (headamp/routing) ─► 32 ch + 8 aux + 8 fxrtn strips (parallel)
      ─► sums: 16 mix busses, LR, M/C  (+ osc / talkback injection)
      ─► bus strips (parallel) ─► LR/M/C sums (+ bus -> LR/M/C)  ─► main LR, M/C strips
      ─► 6 matrix sums (bus + main sends) ─► matrix strips ─► output patch / monitor
 FX1-4 send effects: input = bus/M-C output of the *current* block -> FX -> fxrtn strips in the *next* block
   (one block of delay for return paths, as on any digital console using feedback-safe scheduling) [I].
 Inserts: inline in the owning strip (same block).
 Cycles (bus -> channel source, FX return -> bus -> FX) resolved by a one-block delay on the back edge.
```

## 16. Open questions (to verify on hardware / in X003's editor work)

1. **POST insert vs PRE tap**: manual says insert is "swappable between post-EQ and pre-EQ"; [W] says the `PRE` tap
   is taken *before* a POST insert. Test: insert a GEQ at -15 dB all bands at POST, measure a `PRE` send and a `POST`
   send.
2. **Channel delay position** (input side vs after dynamics as the block-diagram text order suggests). Test: delay
   500 ms, check `IN/LC` direct out and gate key timing.
3. Whether `<-EQ` includes dynamics when `dyn/pos = PRE`.
4. Order of **dyn PRE vs insert PRE** (both "pre-EQ").
5. **Pan law** (LR and LCR), balance law for stereo strips, M/C `mlevel` behaviour in LCR mode, `/config/mono/link`.
6. `GRP` send semantics (send level applied? follows LR assign?).
7. Automix gain-sharing point in the strip (pre/post fader) and law (X03B implemented PRE detection, post-fader
   gain, constant-power share, 5 ms / 100 ms detector, muted member leaves the sum). Test: ch 1 + 2 in X, equal pink
   noise -> expect -3 dB each on a POST send and 0 dB on a PRE send; ch 1 weight +6 -> -1.0 / -7.0 dB; mute ch 2 ->
   ch 1 back to 0 dB; compare `/meters/16` words with the measured gains.
8. Oscillator injection (replaces or sums with the destination bus signal) and talkback compressor settings.
9. Insert of a stereo FX on a mono strip; stereo FX on linked pair (L/R mapping).
10. fw 4 extra fields: 5th field of odd sends, `/config/userrout`, output polarity, `/ch/xx/automix` (X003).

## Sources

- P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol*, v0.64 (2016-06-27):
  https://wiki.munichmakerlab.de/images/1/17/UNOFFICIAL_X32_OSC_REMOTE_PROTOCOL_%281%29.pdf (author's site:
  https://sites.google.com/site/patrickmaillot/x32)
- P.-G. Maillot, X32 tools and emulator sources (`X32.c` fw 4.06, `X32Fx.h`, `X32Mtx.h`, `X32CfgMain.h`):
  https://github.com/pmaillot/X32-Behringer
- Behringer, *X32 Digital Mixer User Manual* (PDF): https://protolight.com/files/2019/08/Behringer-X32_Manual.pdf
  (same content: https://bclproductions.com.au/downloads/X32_M_EN.pdf) - processing lists p. 11, FX descriptions
  pp. 21-28, specifications p. 69, block diagram p. 70.
- Midas M32 user manual, effects pages: https://www.manualslib.com/manual/819691/Midas-M32.html?page=42 (to page=54)
- Drew Brashler, "X32 Output Tap - Pre Fader & Pre Fader+M": https://drewbrashler.com/2017/x32-output-tap/
- `fixtures/Rivers.scn` (fw 4.x scene) and `fixtures/extracted/X32-Edit.app` (X32-Edit 4.4.1, strings only).
- WING equivalent for comparison: `/Users/sam/code/wing-simulator/docs/research/signal-flow.md`.
