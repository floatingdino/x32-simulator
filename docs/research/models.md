# X32 processing-block and FX model catalog (X004)

Status: research output for X004 (2026-11-01). Companion: `docs/research/signal-flow.md` (where each block sits).
Scope: every standard processing block of the X32 (input stage, gate, dynamics, channel/bus EQ, inserts) and every
one of the **61 FX types** of the FX rack, with parameters, ranges, I/O topology, slot availability, referenced
hardware, WING-simulator counterpart and a proposed emulation approach. Section 9 proposes the decomposition of the
FX epic **X041**.

## 0. Sources and method (read first)

| Tag | Source | Used for | Confidence |
|---|---|---|---|
| **[O]** | P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol* v0.64 (2016-06-27) - chapter "Effects Parameters" (pp. 73-103) and appendix "Effects enums" (p. 124) | FX type ids, parameter **order, names, ranges, lin/log** per type; channel/bus block parameters | High for order; ranges are the doc's (fw 2.x/3.x era) |
| **[E]** | Maillot's X32 emulator `X32.c` (`XVERSION "4.06"`, github.com/pmaillot/X32-Behringer) - `GetFxPar1()` | fw-4 FX parameter ranges as the emulator formats them | Medium: hand-written, has visible bugs (fall-throughs, swapped labels) but several ranges agree with `Rivers.scn` where [O] does not |
| **[X]** | `fixtures/extracted/X32-Edit.app` (4.4.1): FX names and the short parameter-label table (`PreDelay, Size, ..., LoAtten, HiWidth, HiAttenF, Transf, DCBias, InGainM ...`) via `strings` | confirms the 61 types still ship and fixes several [O] label errors | High for names; ordering of labels to be tied to types by X003 |
| **[S]** | `fixtures/Rivers.scn` (fw 4.x) | real values: ROOM, HALL, FAC2, DES2, LEC2, LIM | High |
| **[M]** | Behringer *X32 Digital Mixer User Manual* (FX descriptions pp. 21-28, block diagram p. 70) | behaviour descriptions, "inspired by" lines | High for intent |
| **[M32]** | Midas M32 manual (manualslib pp. 42-54) | "inspired by" lines (same engine) | High for intent |
| **[WING]** | `/Users/sam/code/wing-simulator/docs/research/models.md` | WING models with the same hardware reference / near-identical parameter sets | High (read-only reference) |

Conventions:

- Parameter tables list the **[O] order** (= `/fx/n/par/01..` index and the order in a `.scn` `/fx/n/par` line)
  with [O] range; a "fw4 [E]" note is given when the emulator or `Rivers.scn` disagree. **X003 owns the
  authoritative ranges/tapers** (from X32-Edit 4.4.1); every "verify" here is an X003/X011 cross-check item.
- OSC carries every parameter as a float 0..1 mapped through `linf` (linear) or `logf` (logarithmic) over the stated
  range, or as an enum index; `.scn` files carry engineering values/tokens (`3k94`, `MALE`, `ON`) [O][S].
- "Stereo" = one parameter set, true-stereo L/R in -> L/R out. "Dual" = two independent mono processors (A on the
  slot's L, B on its R); each half can be inserted on a different strip [M]. "M/S" = mid/side processing.
- Difficulty: **S** (standard DSP, < 1 day), **M** (several days incl. tests), **L** (algorithm design + tuning),
  **XL** (research-grade modelling or no reference available).

## 1. Counts

| Block | Variants | Notes |
|---|---|---|
| Input stage (ch) | 1 | trim, polarity, low cut 12/18/24 dB/oct, delay; headamp gain on the source |
| Gate (ch only) | 5 modes | EXP2, EXP3, EXP4, GATE, DUCK; key source + key filter (9 types) |
| Dynamics (ch, bus, LR, M/C, mtx) | 2 modes | COMP, EXP; PEAK/RMS, LIN/LOG, pre/post EQ, mix, auto time; key source on ch + bus only |
| EQ band types | 6 (+8 X-over) | LCut LShv PEQ VEQ HShv HCut; LR / M/C / matrix bands 1 & 6 add BU6 BU12 BS12 LR12 BU18 BU24 BS24 LR24 |
| EQ blocks | 2 | 4-band (ch, aux in, FX return), 6-band (bus, LR, M/C, matrix) |
| FX types, FX1-4 | **61** | ids 0..60 [O][E][X] |
| FX types, FX5-8 | **34** | subset, insert-only (no reverbs, delays, chorus/flanger, pitch, combos, rotary, dimension, combinator) |

The 61-type list is unchanged from fw 2.x through fw 4.x: [O] (2016), [E] (fw 4.06) and the type-name strings of
X32-Edit 4.4.1 [X] all agree.

## 2. Input stage (channel)

| Param | Node | Range | Notes |
|---|---|---|---|
| Headamp gain | `/headamp/NNN/gain` | -12..+60 dB, 0.5 dB | on the *source* (local / AES50 A / B); `phantom` flag is control-only |
| Trim | `/ch/xx/preamp/trim` | -18..+18 dB, 0.25 dB | digital sources [O] |
| Polarity | `/ch/xx/preamp/invert` | OFF/ON | |
| Low cut on | `/ch/xx/preamp/hpon` | OFF/ON | fw 4: 3rd field of `/ch/xx/preamp` [S] |
| Low cut slope | `/ch/xx/preamp/hpslope` | 12 / 18 / 24 dB/oct | |
| Low cut freq | `/ch/xx/preamp/hpf` | 20..400 Hz, 101 log steps | |
| Delay | `/ch/xx/delay/{on,time}` | 0.3..500 ms, 0.1 ms | position in chain open (signal-flow Q2) |

- **Emulation:** gain = scalar; low cut = Butterworth HPF of order 2/3/4 (assumed, **measure** the slope/Q and
  whether 18 dB/oct is 3rd-order Butterworth) [I]; delay = integer + fractional (Lagrange/allpass) delay line,
  smoothed changes. WING counterpart: filter block LC (6/12/18/24) in `wing-blocks/src/filter.rs`.
- Difficulty S.

## 3. Gate (`/ch/xx/gate`, channels only)

Fields (fw 4 `.scn` order) `on mode thr range attack hold release keysrc` [S] (`/ch/01/gate ON EXP2 -53.5 60.0 1 502
983 0`) + `/gate/filter {on type f}` [O].

| Param | Range | Scale | Notes |
|---|---|---|---|
| mode | EXP2 / EXP3 / EXP4 / GATE / DUCK | enum | EXPn = downward expander ratio 1:2, 1:3, 1:4 [I from naming, M "3 types of expander"] |
| thr | -80..0 dB, 0.5 | lin | |
| range | 3..60 dB, 1 | lin | max attenuation (gate / expander floor) or duck depth |
| attack | 0..120 ms, 1 | lin | |
| hold | 0.02..2000 ms, 101 steps | log | |
| release | 5..4000 ms, 101 steps | log | |
| keysrc | 0..64 = OFF(self), In01-32, Aux1-6, USB L/R, Fx1L..Fx4R, Bus01-16 | enum | external key = signal *at that source's tap* [I: likely post-input / bus output] |
| filter on / type / f | LC6, LC12, HC6, HC12, BP with Q 1.0/2.0/3.0/5.0/10.0; 20..20k Hz (201 log) | enum / log | detector-only filter; "Keysolo" listens to it [O] |

- **Behaviour [M][I]:** GATE: when the (filtered) key falls below thr, gain falls to -range after hold, release ramp;
  opens with the attack ramp. EXPn: below thr, gain = (ratio-1)*(level-thr) dB (ratio 2/3/4), floored at -range.
  DUCK: attenuate by range while the key is *above* thr (attack/hold/release apply to the ducking). Gate meter
  (`/meters`) shows key level vs threshold and the gain state.
- **Curves known:** none published; the WING's `WING GATE`/`WING DUCKER` are internally `xseries_gate` /
  `xseries_ducker` [WING], i.e. the X32 algorithm carried over (WING adds ACCENT and a 1:1.5 ratio).
- **Emulation:** reuse/fork WING `gate.rs` (`xseries_gate` model): peak detector on the key-filtered side-chain,
  open/hold/release state machine, gain smoothing in dB. Map EXP2/3/4 to WING ratios 1:2/1:3/1:4, GATE to `gate`,
  DUCK to the ducker. Validate attack/hold/release constants by measurement (X032, X062).
- Difficulty S (fork) / M (with measurement-driven tuning).

## 4. Dynamics (`/{ch,bus,main/st,main/m,mtx}/xx/dyn`)

Fields (fw 4 order) `on mode det env thr ratio knee mgain attack hold release pos [keysrc] mix auto` [S]
(`/ch/01/dyn ON COMP RMS LOG -48.0 5.0 1 12.0 96 0.02 25 POST 0 100 OFF`; main/mtx lines have no `keysrc`) +
`/dyn/filter {on type f}`.

| Param | Range | Scale | Notes |
|---|---|---|---|
| mode | COMP / EXP | enum | EXP = downward expander with the same ratio list |
| det | PEAK / RMS | enum | |
| env | LIN / LOG | enum | release curve: linear-in-dB vs exponential (log) [I, as WING] |
| thr | -60..0 dB, 0.5 | lin | |
| ratio | 1.1, 1.3, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0, 10, 20, 100 | enum (12) | WING `xseries_comp` has 17 values (adds 1.2, 1.7, 3.5, 6, 8, 50) |
| knee | 0..5, 1 | lin | soft-knee width index; dB mapping unknown (WING notes 0..5 -> 0..10 dB commonly assumed) **measure** |
| mgain | 0..24 dB, 0.5 | lin | make-up gain |
| attack | 0..120 ms, 1 | lin | |
| hold | 0.02..2000 ms, 101 | log | |
| release | 5..4000 ms, 101 | log | |
| pos | PRE / POST | enum | pre-/post-EQ |
| keysrc | as gate (ch, bus only) | enum | |
| mix | 0..100 %, 5 | lin | parallel (wet/dry) compression |
| auto | OFF/ON | enum | programme-dependent attack/release (fw 2.10+) |
| filter on/type/f | as gate | | side-chain filter |

- **Emulation:** fork WING `dynamics.rs` `xseries_comp`/`xseries_exp` (feed-forward log-domain, quadratic soft
  knee, PEAK/RMS detector, hold, LIN/LOG release, auto = dual release), with the X32 12-value ratio table. Stereo
  linked strips: shared detector (max of L/R) [I]. GR meter output for `/meters`. Measurements needed: knee width,
  RMS window, auto time constants, LIN/LOG release shapes (X034, X062).
- Difficulty S (fork) / M (tuning).

## 5. EQ

### 5.1 Parameters

| Block | Bands | Node | Per band |
|---|---|---|---|
| ch, auxin, fxrtn | 4 | `/xx/eq/{on}`, `/eq/[1-4]/{type,f,g,q}` | type, f 20..20k Hz (201 log steps), g -15..+15 dB (0.25), q 10..0.3 (72 log steps) |
| bus | 6 | `/bus/xx/eq/[1-6]` | same, types LCut..HCut |
| main/st, main/m, mtx | 6 | `/eq/[1-6]` | + crossover types on band 1 and 6 (band 2 / 5 then ignored) [O]; [S] `/mtx/01/eq/1 BU24 120.5 +0.00 2.0` |

Default channel EQ: band 1 LShv/PEQ 124.7 Hz, 2 PEQ 496.6, 3 PEQ 1k97, 4 HShv 10k02, Q 2.0 [S fxrtn/auxin
defaults]; default bus EQ 6 bands LShv 79.6, PEQ 158.9 / 496.6 / 1k97 / 5k02, HShv 10k02 [S].

### 5.2 Band types (what is known about the curves)

| Type | Meaning | Uses Q? | Known / assumed |
|---|---|---|---|
| `LCut` | low cut (HPF) inside the EQ | **no** (Q shown only for PEQ/VEQ [M]) | slope not documented; assume 12 dB/oct 2nd-order Butterworth [I] - measure |
| `LShv` | low shelf | no [M] | fixed-slope shelf; RBJ shelf with S=1 assumed [I] - measure (gain at f = half the dB gain?) |
| `PEQ` | standard parametric (peaking) | yes | constant-Q peaking (RBJ "peakingEQ", Q as RBJ Q) assumed [I]; WING `xseries` EQ is the same family |
| `VEQ` | "vintage style" peaking [M] | yes | believed proportional-Q / analog-style (bandwidth widens at low gain) and possibly asymmetric boost/cut [I] - **must measure** (X033) |
| `HShv` | high shelf | no | as LShv |
| `HCut` | high cut (LPF) | no | as LCut |
| `BU6/12/18/24` | Butterworth LPF/HPF (band 1 = HPF, band 6 = LPF) | no | standard Butterworth of order 1..4 |
| `BS12/24` | Bessel 2nd/4th order | no | Bessel normalisation (phase-matched vs -3 dB) to verify |
| `LR12/24` | Linkwitz-Riley 2nd/4th order | no | cascaded Butterworth (LR24 = BW12^2) |

- **Emulation:** cascaded biquads (TDF-II, f64 state for low frequencies), matched-z / Vicanek magnitude-matched
  design to avoid cramping near Nyquist at 48 kHz, coefficient interpolation per block. Fork WING `eq.rs`
  (`xseries` / `xseries_bus`: PEQ/SHV/CUT + BW/BS/LR types already implemented). VEQ needs its own design once
  measured.
- **Measurement plan (X033/X062):** sweep each type at f in {100, 1k, 10k} Hz, g in {-15, -6, +6, +15} dB, q in
  {0.3, 1, 2, 10} on hardware (or the X32 "EQ curve" display from X32-Edit as a weak proxy) and fit.
- Difficulty S (PEQ/shelves/cuts/X-overs), M (VEQ fit).

## 6. Inserts

- Insert point `/xx/insert/{on, pos PRE|POST, sel}` on ch, bus, LR, M/C, mtx (not on aux in / FX return) [O].
- `sel` = `OFF, FX1L..FX8R` (slot halves) or `AUX1..AUX6` (external loop via aux send/return) [O].
- DSP: the insert is a routing node; the FX slot (or aux loop) processes inline in the owning strip's block.

## 7. FX rack: type catalogue

Slot rules [O][E][M]: FX1-4 accept all 61 types (as send effects fed from MIX1-16 / M/C, or as inserts with source
`INS`); FX5-8 accept 34 types and are insert-only. Ids below are `/fx/n/type` integers for FX1-4 [O appendix]; FX5-8
use their own 0..33 numbering (column "5-8 id").

| id | 5-8 id | token | X32 name [X] | Topology | Referenced hardware ("inspired by") | WING model with same reference [WING] | Family (sect. 9) | Diff |
|---|---|---|---|---|---|---|---|---|
| 0 | - | HALL | Hall Reverb | stereo | Lexicon 480L hall ("Lexicon Hall") [M][M32] | HALL (`hall_reverb`; same 11 params) | F2 | L |
| 1 | - | AMBI | Ambience | stereo | Lexicon 480L ambience ("Lexicon Ambience Algorithm") [M][M32] | AMBI (same params) | F2 | L |
| 2 | - | RPLT | Rich Plate Reverb | stereo | Lexicon 480L plate ("Lexicon Plate") [M][M32] | PLATE (`lex_plate`: attack/spin/echo/feed = RPLT) | F2 | L |
| 3 | - | ROOM | Room Reverb | stereo | Lexicon 480L room [M][M32] | ROOM (`lex_room`, identical param set) | F2 | L |
| 4 | - | CHAM | Chamber Reverb | stereo | Lexicon 480L chamber [M][M32] | CHAMBER (`lex_chamber`) | F2 | L |
| 5 | - | PLAT | Plate Reverb | stereo | Lexicon PCM-70 plate [M32] (prelim. manual: PCM 300L) | none exact (WING PLATE is the 480L-style RPLT) | F2 | L |
| 6 | - | VREV | Vintage Reverb | stereo | EMT 250 [M][M32] | V-REV (`vintage_reverb`) | F3 | L |
| 7 | - | VRM | Vintage Room | stereo | Quantec QRS [M][M32] | V-ROOM (`vintage_room`) | F3 | L |
| 8 | - | GATE | Gated Reverb | stereo | Lexicon 300/480L [M][M32] | GATED | F3 | M |
| 9 | - | RVRS | Reverse Reverb | stereo | Lexicon 300/480L [M][M32] | REVERSE | F3 | M |
| 10 | - | DLY | Stereo Delay | stereo | - | ST-DL (similar) | F4 | S |
| 11 | - | 3TAP | 3-Tap Delay ("Triple Delay") | stereo | - | (TAP-DL differs) | F4 | S |
| 12 | - | 4TAP | Rhythm Delay (4-tap) | stereo | - | - | F4 | S |
| 13 | - | CRS | Stereo Chorus | stereo | "Danish-style" (TC) digital chorus / analog sine blend [M] | CHORUS | F5 | M |
| 14 | - | FLNG | Stereo Flanger | stereo | tape flanging [M] | FLANGER | F5 | M |
| 15 | 30 | PHAS | Stereo Phaser | stereo | - | PHASER | F5 | M |
| 16 | - | DIMC | Dimensional Chorus (Dimension-C) | stereo (M/ST in) | Roland SDD-320 Dimension D [M32] | DIMCRS (`dimension_crs`) | F5 | M |
| 17 | 31 | FILT | Mood Filter | stereo / side-chain | Minimoog VCF [M][M32] | MOOD | F6 | M |
| 18 | - | ROTA | Rotary Speaker | stereo | Leslie [M] | ROTARY | F6 | L |
| 19 | 32 | PAN | Tremolo / Panner | stereo | vintage amp tremolo [M] | PANNER | F6 | S |
| 20 | 33 | SUB | Suboctaver | dual (A/B) | (Boss OC-2-style; not named) | SUB (`suboct`) | F6 | M |
| 21 | - | D/RV | Delay + Chamber | stereo | reverb: Lexicon PCM 70 [M] | (DEL/REV partial) | F7 | M |
| 22 | - | CR/R | Chorus + Chamber | stereo | reverb: Lexicon PCM 70 [M] | - | F7 | M |
| 23 | - | FL/R | Flanger + Chamber | stereo | reverb: Lexicon PCM 70 [M] | - | F7 | M |
| 24 | - | D/CR | Delay + Chorus | stereo | TC Electronic D-Two [M][M32] | - | F7 | M |
| 25 | - | D/FL | Delay + Flanger | stereo | TC Electronic D-Two [M][M32] | - | F7 | M |
| 26 | - | MODD | Modulation Delay | stereo | - (delay + chorus + amb/club/hall reverb) | - | F7 | M |
| 27 | 0 | GEQ2 | Dual Graphic EQ | dual | standard 31-band 1/3-oct GEQ | GEQ (STD) | F1 | S |
| 28 | 1 | GEQ | Stereo Graphic EQ | stereo | " | GEQ (STD) | F1 | S |
| 29 | 2 | TEQ2 | Dual TruEQ | dual | Behringer "TruEQ" (band-interaction compensated) | GEQ (TRU) | F1 | M |
| 30 | 3 | TEQ | Stereo TruEQ | stereo | " | GEQ (TRU) | F1 | M |
| 31 | 4 | DES2 | Dual DeEsser | dual | (SPL De-Esser-style 2-band; not named) | DE-S2 (`deesser`, same params) | F8 | M |
| 32 | 5 | DES | Stereo DeEsser | stereo / M-S | " | DE-S2 | F8 | M |
| 33 | 6 | P1A | Stereo Xtec EQ1 | stereo | Pultec EQP-1A [M][M32] | PULSAR (EQ1 section) | F9 | M |
| 34 | 7 | P1A2 | Dual Xtec EQ1 | dual | Pultec EQP-1A | PULSAR (EQ1) | F9 | M |
| 35 | 8 | PQ5 | Stereo Xtec EQ5 | stereo | Pultec MEQ-5 [M][M32] | PULSAR (EQ5 section) | F9 | M |
| 36 | 9 | PQ5S | Dual Xtec EQ5 | dual | Pultec MEQ-5 | PULSAR (EQ5) | F9 | M |
| 37 | 10 | WAVD | Wave Designer | dual (A/B) | SPL Transient Designer [M][M32] | WAVE (dyn model `transient`) | F8 | M |
| 38 | 11 | LIM | Precision Limiter | stereo | - (look-ahead brickwall) | LIMITER (`prec_limiter`, same params) | F8 | M |
| 39 | - | CMB | Stereo Combinator | stereo | "famous broadcasting and mastering compressors" (5-band, SBC) [M] | C5-CMB (`combinator`) | F8 | L |
| 40 | - | CMB2 | Dual Combinator | dual | " | C5-CMB | F8 | L |
| 41 | 12 | FAC | Stereo Fair Compressor | stereo | Fairchild 670 [M][M32] | FAIR KID `F670` (dyn model) | F10 | L |
| 42 | 13 | FAC1M | M/S Fair Compressor | M/S | Fairchild 670 (lat/vert mode) | F670 | F10 | L |
| 43 | 14 | FAC2 | Dual Fair Compressor | dual | Fairchild 660/670 | F670 | F10 | L |
| 44 | 15 | LEC | Stereo Leisure Compressor | stereo | Teletronix LA-2A [M][M32] | LA LEVELER `LA` | F10 | L |
| 45 | 16 | LEC2 | Dual Leisure Compressor | dual | LA-2A | LA | F10 | L |
| 46 | 17 | ULC | Stereo Ultimo Compressor | stereo | UREI 1176LN (Rev. E) [M][M32] | 76 LIMITER AMP `76LA` | F10 | L |
| 47 | 18 | ULC2 | Dual Ultimo Compressor | dual | 1176LN | 76LA | F10 | L |
| 48 | 19 | ENH2 | Dual Enhancer | dual | SPL Vitalizer [M][M32] | ENHANCE (`uenhancer`, same params) | F11 | M |
| 49 | 20 | ENH | Stereo Enhancer | stereo | SPL Vitalizer | ENHANCE | F11 | M |
| 50 | 21 | EXC2 | Dual Exciter | dual | Aphex Aural Exciter [M][M32] | EXCITER (same params) | F11 | M |
| 51 | 22 | EXC | Stereo Exciter | stereo | Aphex Aural Exciter | EXCITER | F11 | M |
| 52 | 23 | IMG | Stereo Imager | stereo | Behringer Edison (prelim. manual) | (V-IMG partial) | F11 | S |
| 53 | 24 | EDI | Edison EX1 | stereo (ST or M/S in/out) | Behringer Edison EX1 [M32] | (V-IMG partial) | F11 | S |
| 54 | 25 | SON | Sound Maxer | dual (A/B) | BBE Sonic Maximizer 482i [M][M32] | - | F11 | M |
| 55 | 26 | AMP2 | Dual Guitar Amp | dual | Tech 21 SansAmp [M][M32] | RACK AMP (`rack_amp`, same params) | F12 | L |
| 56 | 27 | AMP | Stereo Guitar Amp | stereo | Tech 21 SansAmp | RACKAMP | F12 | L |
| 57 | 28 | DRV2 | Dual Tube Stage | dual | "modern and classic tube preamps" [M] | (TAPE / WARM partial) | F12 | M |
| 58 | 29 | DRV | Stereo Tube Stage | stereo | " | - | F12 | M |
| 59 | - | PIT2 | Dual Pitch Shifter | dual voices | - | D-PITCH (`dual_pitch`) | F6 | L |
| 60 | - | PIT | Stereo Pitch | stereo | - | PITCH (`stereo_pitch`) | F6 | L |

Notes: (1) [E]'s string table orders some pairs differently (P1A2/P1A, PQ5S/PQ5, CMB2/CMB, FAC2/FAC1M/FAC,
LEC2/LEC, ULC2/ULC, and FX5-8 GEQ2/TEQ2/GEQ/TEQ) while its own enum and [O] use the order above; since `.scn` stores
tokens, only OSC integer `type` sets depend on this. **X003 must confirm the integer order from X32-Edit.**
(2) Every slot is stereo-in/stereo-out at the routing level; "dual" types process L and R independently.

## 8. FX parameter reference (per type)

Format: `#` = parameter index (1-based, `/fx/n/par/NN`), range [O], scale, and fw-4 differences.

### 8.1 Lexicon-480L family reverbs (HALL, AMBI, RPLT, ROOM, CHAM) and PLAT

Common behaviour [M]: PRE DELAY, DECAY (RT60), SIZE (scales delay lengths), DAMP (HF decay), DIFF (input/early
diffusion density), LEVEL (output), LO/HI CUT (input band-limit), BASS MULT (LF decay multiplier), SPREAD (stereo
width of the tail), SHAPE (envelope contour), MOD SPEED (tail modulation), TAIL GAIN (AMBI). Rich Plate / Room:
stereo ECHO delay + FEEDBACK per side; Chamber: REFLection delay + gain per side.

**HALL** (12): 1 Pre Delay 0..200 ms lin; 2 Decay 0.2..5 s log; 3 Size 2..100 lin; 4 Damping 1k..20k Hz log;
5 Diffuse 1..30 lin; 6 Level -12..+12 dB lin; 7 Lo Cut 10..500 Hz log; 8 Hi Cut 200..20k Hz log; 9 Bass Multi
0.5..2 log; 10 Spread 0..50 lin; 11 Shape 0..250 lin; 12 Mod Speed 0..100 lin. [S]: `60 2.80 54 4k47 30 0.0 76 6k6
1.06 40 140 30`.

**AMBI** (10): 1 Pre Delay 0..200; 2 Decay 0.2..7.3 s log; 3 Size 2..100; 4 Damping 1k..20k log; 5 Diffuse 1..30;
6 Level -12..+12; 7 Lo Cut 10..500 log; 8 Hi Cut 200..20k log; 9 Modulate 0..100; 10 Tail Gain 0..100.

**RPLT** (16): 1 Pre Delay 0..200; 2 Decay 0.3..29 s log; 3 Size 4..39; 4 Damping 1k..20k log; 5 Diffuse 1..30
(fw4 [E]: 0..100); 6 Level -12..+12; 7 Lo Cut 10..500; 8 Hi Cut 200..20k; 9 Bass Multi 0.25..4 log; 10 Spread 0..50;
11 Attack 0..100; 12 Spin 0..100; 13 Echo L 0..1200 ms; 14 Echo R 0..1200 ms; 15 Echo Feed L -100..+100; 16 Echo Feed R
-100..+100 ([O] labels both "Feed L"; [X] `EcLeft EcRight EcFbL EcFbR`).

**ROOM** (16): as RPLT except 3 Size 4..72 (fw4 [E] 4..76), 5 Diffuse (fw4 0..100; [S] value 68), 11 Shape
0..250 (instead of Attack). [S]: `60 2.95 18 3k94 68 1.5 83 5k0 1.00 18 40 25 10 20 0 0`.

**CHAM** (16): as ROOM (Size 4..72) but 13/14 Reflection L/R 0..500 ms and 15/16 Reflection Gain L/R 0..100
([X] `ERLvlL ERLvlR`).

**PLAT** (12): 1 Pre Delay 0..200; 2 Decay 0.2..10 s log (fw4 [E] 0.5..10); 3 Size 2..100; 4 Damping 1k..20k;
5 Diffuse 1..30; 6 Level; 7 Lo Cut 10..500; 8 Hi Cut 200..20k; 9 Bass Multi 0.5..2; 10 Xover 10..500 Hz log;
11 Mod (depth) 0..50 ([E] 1..50); 12 Mod Speed 0..100.

- **Emulation (family F2):** one parameterised Lexicon-style engine: input band-limit -> pre-delay -> input
  diffusers (allpass chain, density = DIFF) -> early reflections (CHAM reflections / RPLT-ROOM echo taps with
  feedback) -> figure-8 / FDN tank (8-16 lines, lengths scaled by SIZE) with two-band decay (BASS MULT around a
  crossover; PLAT exposes the Xover), HF damping, chorused delay modulation (MOD/SPIN), SHAPE as an envelope on the
  tank output/early part, SPREAD as output matrix width. Fork the WING `fx_reverb` models: the WING HALL, AMBI, ROOM,
  CHAMBER and PLATE (= RPLT) have the same parameters (WING ranges slightly narrower: lo cut 20..400, decay ..25 s).
  Tuning target: hardware IRs or published 480L algorithm descriptions; no X32 IRs public - **record IRs** (X062).
- Difficulty L each (M once the engine exists).

### 8.2 Vintage / special reverbs (VREV, VRM, GATE, RVRS)

**VREV** (10) EMT 250: 1 Pre Delay 0..120 ms; 2 Decay 0.3..4.5 s log ([E] 0.4..4.5; manual "4 ms to 4.5 s");
3 Modulate 0..10 ([E] 0..100); 4 Vintage OFF/ON (input-transformer/noise simulation [M]); 5 Position FRONT/REAR
(virtual outputs; rear less reflective [M]); 6 Level -12..+12; 7 Lo Cut 10..500 log; 8 Hi Cut 200..20k ([E]
10k..20k); 9 Lo Multiply 0.5..2 log; 10 Hi Multiply 0.25..1 log. WING V-REV: same set (HI MULT 0.25..0.67).

**VRM** (13) Quantec QRS: 1 Reverb Delay 0..20 ([E] 0..200 ms); 2 Decay 0.1..20 s log; 3 Size 0..10 ([E] 2..100);
4 Density 1..30; 5 ER Level 0..190 ([E] 0..100); 6 Level -12..+12; 7 Lo Multiply 0.1..10 log; 8 Hi Multiply 0.1..10
log; 9 Lo Cut 10..500; 10 Hi Cut 200..20k; 11 ER Left 0..10 ([E] 0..200); 12 ER Right 0..10 ([E] 0..200);
13 Freeze OFF/ON. WING V-ROOM has the same parameters (+ ADD, LEVEL).

**GATE** (10): 1 Pre Delay 0..200; 2 Decay 140..1000 ms log ([E] lin); 3 Attack 0..30; 4 Density 1..30 ([E] 1..50);
5 Spread 0..100; 6 Level -12..+12; 7 Lo Cut 10..500; 8 Hi Shv Freq 200..20k ([O] labels it "Hi Cut", manual/[X]
`HiSvFreq`); 9 Hi Shv Gain -30..0 dB; 10 Diffuse 1..30.

**RVRS** (9): 1 Pre Delay 0..200; 2 Decay 140..1000 ms log; 3 Rise 0..50; 4 Diffuse 1..30; 5 Spread 1..100;
6 Level -12..+12; 7 Lo Cut 10..500; 8 Hi Shv Freq 200..20k; 9 Hi Shv Gain -30..0.

- **Emulation (F3):** VREV: EMT 250-style (delay-network reverb with 2-band decay, modulation, optional transformer
  saturation + noise for Vintage, front/rear = two output tap sets). VRM: Quantec-style room (dense early-reflection
  pattern with L/R ER delays, statistically flat late field, Freeze = infinite feedback with input muted). GATE/RVRS:
  dense noise-like reverb tail shaped by a fixed-length envelope (gated: flat then cut at Decay; reverse: rising over
  Decay), input hi-shelf. Fork WING V-REV, V-ROOM, GATED, REVERSE.
- Difficulty VREV L, VRM L, GATE M, RVRS M.

### 8.3 Delays (DLY, 3TAP, 4TAP)

**DLY** (12): 1 Mix 0..100; 2 Time 0..3000 ms ([E] 1..3000); 3 Mode ST / X / M (feedback normal / cross / mono);
4 Factor L, 5 Factor R in {1/4, 3/8, 1/2, 2/3, 1, 4/3, 3/2, 2, 3}; 6 Offset L/R -100..+100; 7 Lo Cut 10..500 log;
8 Hi Cut 200..20k log; 9 Feed Lo Cut 10..500; 10 Feed Left 1..100; 11 Feed Right 1..100; 12 Feed Hi Cut 200..20k.

**3TAP** (15): 1 Time (base) 1..3000 ms ([O] mislabels "Dry"); 2 Gain Base 0..100; 3 Pan Base -100..+100;
4 Feedback 0..100; 5 Lo Cut 10..500; 6 Hi Cut 200..20k; 7 Factor A (enum as DLY); 8 Gain A; 9 Pan A; 10 Factor B;
11 Gain B; 12 Pan B; 13 Cross Feed OFF/ON; 14 Mono OFF/ON; 15 Dry OFF/ON.

**4TAP** "Rhythm Delay" (15): 1 Time 1..3000; 2 Gain Base 0..100; 3 Feedback 0..100; 4 Lo Cut; 5 Hi Cut; 6 Spread
0..6; 7 Factor A; 8 Gain A; 9 Factor B; 10 Gain B; 11 Factor C; 12 Gain C; 13 Cross Feed; 14 Mono; 15 Dry.

- **Emulation (F4):** fractional delay lines (cubic/Lagrange, smoothed time changes with no pitch glitch on
  parameter jumps: crossfade), feedback path with 1-pole/2-pole LC/HC, cross/mono feedback matrix, tap gains/pans.
  Tempo/tap sync is UI-only (time value). Fork WING `fx_delay.rs` (ST-DL has Mode ST/X/M, factors, offset).
- Difficulty S.

### 8.4 Modulation (CRS, FLNG, PHAS, DIMC)

**CRS** (11): 1 Speed 0.05..5 Hz log; 2 Depth L 0..100; 3 Depth R 0..100; 4 Delay L 0.5..20 ms log ([E] 0.5..50);
5 Delay R 0.5..20 ([E] 0.5..50); 6 Mix 0..100; 7 Lo Cut 10..500; 8 Hi Cut 200..20k; 9 Phase 0..180 deg; 10 Wave
0..100 (triangle "Danish" <-> sine blend); 11 Spread 0..100 (L/R cross-mix).

**FLNG** (12): 1 Speed 0.05..5 log; 2 Depth L; 3 Depth R; 4 Delay L 0.5..20 log; 5 Delay R; 6 Mix; 7 Lo Cut; 8 Hi
Cut; 9 Phase 0..180; 10 Feed Lo Cut 10..500; 11 Feed Hi Cut 200..20k; 12 Feed -90..+90 %.

**PHAS** (12) (FX1-4 and FX5-8): 1 Speed 0.05..5 log; 2 Depth 0..100; 3 Resonance 0..80; 4 Base 0..50; 5 Stages
2..12; 6 Mix 0..100; 7 Wave -50..+50 (LFO symmetry); 8 Phase 0..180; 9 Env Modulation -100..+100; 10 Attack 10..1000 ms
log; 11 Hold 1..2000 ms log; 12 Release 10..1000 ms log.

**DIMC** (7): 1 Active OFF/ON; 2 Mode M/ST (input mono or stereo); 3 Dry OFF/ON; 4..7 Mode 1..4 buttons OFF/ON (can be
combined, as on the SDD-320).

- **Emulation (F5):** modulated fractional delay (chorus/flanger) with LFO morphing tri<->sine, feedback with
  band-limit; phaser = N first-order allpass stages (2..12) with feedback (resonance), LFO + envelope follower
  modulation; DIMC = SDD-320 model (BBD-style dual delay, fixed LFO rates/depths per button, anti-phase L/R, button
  combinations as on the hardware; the SDD-320 internals are well documented in service notes). Fork WING CHORUS,
  FLANGER, PHASER, DIMCRS (`fx_mod`).
- Difficulty M each.

### 8.5 Filter, rotary, tremolo, sub-octave, pitch (FILT, ROTA, PAN, SUB, PIT, PIT2)

**FILT** Mood Filter (14) (FX1-4 and FX5-8): 1 Speed 0.05..20 Hz log; 2 Depth 0..100; 3 Resonance 0..100; 4 Base
10..15000 Hz log ([E] 20..15000; manual 20 Hz..15 kHz); 5 Mode LP/HP/BP/NO(tch); 6 Mix 0..100; 7 Wave TRI, SIN, SAW,
SAW-, RMP, SQU, RND; 8 Phase 0..180; 9 Env Modulation -100..+100; 10 Attack 10..250 ms log; 11 Release 10..500 ms
log; 12 Drive 0..100; 13 4 Pole OFF/ON (2-pole / 4-pole); 14 Side Chain OFF/ON (only L processed, sent to both outs;
R input's envelope is the modulation source [M]).

**ROTA** (8): 1 Lo Speed 0.1..4 Hz log; 2 Hi Speed 2..10 Hz log; 3 Accelerate 0..100; 4 Distance 0..100 (mic
distance); 5 Balance -100..+100 (drum/horn); 6 Mix 0..100; 7 Stop OFF/ON ([E] RUN/STOP); 8 Slow OFF/ON (slow/fast).

**PAN** Tremolo/Panner (9) (FX1-4 and FX5-8): 1 Speed 0.05..4 Hz log ([E] ..5); 2 Phase 0..180; 3 Wave -50..+50
(triangle<->square); 4 Depth 0..100; 5 Env Speed 0..100; 6 Env Depth 0..100; 7 Attack 10..1000 log; 8 Hold 1..2000
log; 9 Release 10..1000 log.

**SUB** Suboctaver (10) (FX1-4 and FX5-8), two channels A (L) and B (R): Active, Range LO/MID/HI (input tracking
range), Dry 0..100, Octave -1 0..100, Octave -2 0..100, then the same for B.

**PIT** (6): 1 Semitone -12..+12; 2 Cent -50..+50; 3 Delay 1..100 ms log ([E] 1..500); 4 Lo Cut 10..500; 5 Hi Cut
2k..20k; 6 Mix 0..100.

**PIT2** (12 in [O]): per voice A/B Semitone, Cent, Delay, Lo Cut, Hi Cut, Mix. [X] labels `Semi1 Cent1 Delay1 Gain1
Pan1 Semi2 Cent2 Delay2 Gain2 Pan2` and the manual mentions gain compensation and panning for Dual Pitch; [E] formats
13 values. **Exact list/order unresolved: X003.**

- **Emulation:** FILT = TPT/ZDF state-variable filter (2-pole) / ladder or cascaded SVF (4-pole) with drive
  (tanh) and self-oscillation, LFO (7 shapes, random = S&H) + envelope follower, side-chain from R. ROTA = Leslie
  model: crossover ~800 Hz, horn and drum rotors with inertia (separate acceleration), Doppler (modulated delay) +
  AM + rotating-mic panning, cabinet colouring. PAN = gain LFO with L/R phase, envelope modulation of speed/depth.
  SUB = OC-2-style: band-limited input per Range, zero-crossing flip-flop divide-by-2 and divide-by-4 square waves
  amplitude-shaped by the input envelope, low-passed. PIT/PIT2 = granular / dual-delay-line pitch shifter with
  crossfaded read heads (classic H910-style) or PSOLA-lite; low latency (X32 has a Delay parameter, so latency is
  user-visible). Fork WING MOOD, ROTARY, PANNER, SUB, PITCH, D-PITCH.
- Difficulty FILT M, ROTA L, PAN S, SUB M, PIT/PIT2 L.

### 8.6 Combination effects (D/RV, CR/R, FL/R, D/CR, D/FL, MODD)

Delay section (D/RV, D/CR, D/FL): 1 Time 1..3000 ms (L delay); 2 Pattern {1/4, 1/3, 3/8, 1/2, 2/3, 3/4, 1, 1/4X,
1/3X, 3/8X, 1/2X, 2/3X, 3/4X, 1X} (R delay ratio; `X` = cross feedback); 3 Feed Hi Cut 1k..20k log; 4 Feedback
0..100; 5 Cross Feed (X-FEED, delay -> second effect) 0..100; 6 Balance -100..+100 (delay vs second effect).

| Type | Params 7..12 |
|---|---|
| D/RV | 7 Pre Delay 0..200; 8 Decay 0.1..5 s log; 9 Size 2..100; 10 Damping 1k..20k; 11 Lo Cut 10..500; 12 Mix 0..100 |
| D/CR | 7 Speed 0.05..4 log; 8 Depth 0..100; 9 Delay 0.5..50 ms log; 10 Phase 0..180; 11 Wave 0..100; 12 Mix |
| D/FL | 7 Speed 0.05..4; 8 Depth; 9 Delay 0.5..20; 10 Phase; 11 Feed -90..+90; 12 Mix |

**CR/R** (12): 1 Speed 0.05..4; 2 Depth; 3 Delay 0.5..50; 4 Phase; 5 Wave; 6 Balance; 7 Pre Delay; 8 Decay 0.1..5;
9 Size 2..100; 10 Damping; 11 Lo Cut; 12 Mix. **FL/R** (12): 1 Speed; 2 Depth; 3 Delay 0.5..20; 4 Phase; 5 Feed
-90..+90; 6 Balance; 7..12 as CR/R ([E] formats 13 values - likely an emulator bug).

**MODD** (13): 1 Time 1..3000; 2 Delay factor {1, 1/2, 2/3, 3/2}; 3 Feed 0..100; 4 Lo Cut 10..500; 5 Hi Cut 200..20k;
6 Depth 0..100; 7 Rate 0.05..10 Hz log; 8 Setup PAR/SER; 9 Type AMB/CLUB/HALL (reverb); 10 Decay 1..10; 11 Damping
1k..20k; 12 Balance -100..+100; 13 Mix 0..100.

- **Emulation (F7):** compositions of the F4 delay, F5 chorus/flanger and a small PCM-70-style chamber (a compact
  FDN reverb, cheaper than the 480L engine); MODD's three reverb types are presets of the same small engine.
  Implement after F2/F4/F5 exist. WING DEL/REV is a partial match only.
- Difficulty M each (given F4/F5 + small reverb).

### 8.7 Graphic EQs (GEQ, GEQ2, TEQ, TEQ2)

- GEQ / TEQ (32): 31 band gains -15..+15 dB (20, 25, 31.5, 40, 50, 63, 80, 100, 125, 160, 200, 250, 315, 400, 500,
  630, 800, 1k, 1k25, 1k6, 2k, 2k5, 3k15, 4k, 5k, 6k3, 8k, 10k, 12k5, 16k, 20k Hz) + Master Level -15..+15.
  GEQ2 / TEQ2 (64): 31 bands + master for A, then for B.
- GEQ: 31 constant-Q (or proportional-Q, measure) 1/3-octave peaking biquads in series. **TruEQ**: compensates
  band interaction so the response matches the slider positions [M] - implement by solving for internal band gains
  (least squares on the summed log-magnitude at the 31 centre frequencies, iterated 2-3 times, or a precomputed
  31x31 interaction-matrix inverse) on the control thread, then feed the same filter bank.
- GEQ on bus/main/matrix is also reachable by "EQ on faders" UI (control only).
- Fork WING `GEQ` (STD/TRU). Family F1. Difficulty S (GEQ), M (TEQ).

### 8.8 Dynamics FX (DES, DES2, WAVD, LIM, CMB, CMB2)

**DES** (6): 1 Lo Band L 0..50; 2 Hi Band L 0..50; 3 Lo Band R; 4 Hi Band R; 5 Voice FEM/MALE; 6 Mode ST/M-S.
**DES2** (6): 1 Lo Band A; 2 Hi Band A; 3 Lo Band B; 4 Hi Band B; 5 Voice A; 6 Voice B. [S] `4.0 21.0 14.0 27.0 MALE
MALE`. Two-band split-band de-esser; Lo/Hi Band = reduction amount per band; Voice selects detection frequencies.
Same parameters as WING DE-S2 (SPL De-Esser-style) - fork.

**WAVD** (6): 1 Attack A -100..+100; 2 Sustain A -100..+100; 3 Gain A -24..+24 dB; 4..6 the same for B (dual
transient designer). Model: two envelope followers (fast/slow) per channel, gain = f(attack diff, sustain diff), as
SPL TD; fork WING `WAVE` (gate-slot model `transient`).

**LIM** (8): 1 Input Gain 0..18 dB ([E] 0..10); 2 Out Gain -18..+18 ([E] -18..0; WING -18..0); 3 Squeeze 0..100;
4 Knee 0..10 dB; 5 Attack 0.05..1 ms log; 6 Release 20..2000 ms log; 7 Stereo Link OFF/ON; 8 Auto Gain OFF/ON. [S]
`6.0 -1.0 20 3 0.07 458 ON ON`. Look-ahead brickwall limiter (look-ahead ~= attack), soft knee, squeeze = parallel
compression / soft clip, auto gain = slow long-term gain normalisation [M]. Fork WING LIMITER.

**CMB** (29): 1 Active; 2 Band Solo OFF/Bd1..Bd5; 3 Mix 0..100; 4 Attack 0..19; 5 Release 20..3000 ms log;
6 Autorelease; 7 SBC Speed 0..10; 8 SBC ON; 9 Xover -50..+50 (shift of the 4 crossover points); 10 Xover Slope 12/48
dB/oct; 11 Ratio {1.1, 1.2, 1.3, 1.5, 1.7, 2, 2.5, 3, 3.5, 4, 5, 7, 10, LIM}; 12 Threshold -40..0; 13 Gain -10..+10;
14..28 per band 1..5: Threshold offset -10..+10, Gain -10..+10, Lock 0/1; 29 Meter Mode GR/SBC/PEAK. **CMB2** (58):
the same for A then B. 5-band multiband compressor with Spectral Balance Control (automatic per-band make-up to keep
the long-term spectrum constant) [M]. Fork WING C5-CMB (`combinator`, same structure). Difficulty L (SBC behaviour
must be reverse-engineered by listening/measurement).

### 8.9 Pultec family (P1A, P1A2, PQ5, PQ5S)

**P1A** (11; [O] lists 10 with wrong labels - corrected from [X] `On Gain LoBoost LoFreq LoAtten HiWidth HiBoost
HiFreq HiAtten HiAttenF Transf` and the type string `iffifffifii`): 1 Active OFF/ON; 2 Gain -12..+12 dB; 3 Lo Boost
0..10; 4 Lo Freq {20, 30, 60, 100} Hz ([O] "0"); 5 Lo Atten 0..10; 6 Hi Width (bandwidth) 0..10; 7 Hi Boost 0..10;
8 Hi Freq {3k, 4k, 5k, 8k, 10k, 12k, 16k}; 9 Hi Atten 0..10; 10 Hi Atten Freq {5k, 10k, 20k}; 11 Transformer OFF/ON.
**P1A2**: 11 for A then 11 for B.

**PQ5** (9): 1 Active; 2 Gain -12..+12; 3 Lo Freq {200, 300, 500, 700, 1000}; 4 Lo Boost 0..10; 5 Mid Freq {200, 300,
500, 700, 1k, 1k5, 2k, 3k, 4k, 5k, 7k}; 6 Mid Cut 0..10 ([O] "Mid Boost"; manual + [X] `MidCut`); 7 Hi Freq {1k5, 2k,
3k, 4k, 5k}; 8 Hi Boost 0..10; 9 Transformer OFF/ON. **PQ5S**: 9 for A then 9 for B.

- **Emulation (F9):** passive-network models: EQP-1A = LC low-shelf boost and RC low-shelf cut acting on the same
  frequency (the famous simultaneous boost/cut "Pultec trick" must emerge from the network, not from two independent
  biquads), resonant HF peak with bandwidth control, HF shelf cut; MEQ-5 = LC peak boosts and dip. Best fidelity:
  nodal/WDF model of the passive network + tube make-up stage (gain) + output transformer (LF saturation, HF
  roll-off) when Transformer = ON. Fork the WING PULSAR (`pultec_duo` = EQ1 + EQ5 with identical knob sets) and
  split it into the 4 X32 types.
- Difficulty M (with WING reuse) / L (from scratch).

### 8.10 Vintage compressors (FAC, FAC1M, FAC2, LEC, LEC2, ULC, ULC2)

**FAC** (7): 1 Active; 2 Input Gain -20..+20 dB ([E] -20..0); 3 Threshold 0..10; 4 Time 0..6 ([E] 1..6; the 670's
6-position time-constant switch); 5 Bias 0..100 ([X] `DCBias`); 6 Gain (output) -18..+6; 7 Balance -100..+100.
**FAC2** / **FAC1M** (14): the 7 parameters for A (or M) then for B (or S) ([X] `InGainM ThreshM TimeM DCBiasM
OutGainM BalanceM`, `...S`). [S] FAC2 `ON -10.5 1.4 2 100 -6.0 100 ON -10.5 1.5 5 100 -6.0 100`.
- Model: variable-mu (remote-cutoff tube) gain cell with the 670's six fixed attack/release combinations (pos 5/6
  programme-dependent dual release), soft knee from the tube curve, DC bias shifting the knee/threshold, push-pull
  balance (control-voltage thump when unbalanced). Fork WING F670.

**LEC** (5): 1 Active; 2 Gain (input) 0..100; 3 Peak (reduction) 0..100; 4 Mode COMP/LIM; 5 Out Gain -18..+6.
**LEC2** (10): A then B. [S] `ON 36 48 COMP 1.0 ...`. Model: T4 optical cell (EL panel + photoresistor) with fast
attack (~10 ms) and two-stage programme-dependent release (~60 ms to 50 %, then 1..15 s), COMP/LIMIT ratio change,
tube make-up colouration. Fork WING LA.

**ULC** (6): 1 Active; 2 Input Gain -48..0; 3 Out Gain -48..0; 4 Attack 1..7; 5 Release 1..7 (1176 knob scale;
attack 20 us..800 us, release 50 ms..1.1 s on the hardware); 6 Ratio {4, 8, 12, 20, ALL} (ALL = "all buttons in").
**ULC2** (12): A then B. Model: FET gain cell, feedback topology, ratio-dependent knee, ALL-buttons distortion and
ratio/attack anomalies, class-A output stage saturation (Rev. E [M32]). Fork WING 76LA.

- Family F10. Difficulty L each (M with WING forks; parameter-to-knob mapping must be re-derived since X32 knob
  scales differ from WING's).

### 8.11 Enhancers and stereo tools (ENH, ENH2, EXC, EXC2, IMG, EDI, SON)

**ENH** (9): 1 Out Gain -12..+12; 2 Spread 0..100 (stereo only); 3 Bass Gain 0..100; 4 Bass Freq 1..50; 5 Mid Gain
0..100; 6 Mid Q 1..50 ([O] "Mid Freq"; manual + [X] `MidQ`); 7 Hi Gain 0..100; 8 Hi Freq 1..50; 9 Solo OFF/ON.
**ENH2** (18): per A/B: Out Gain, Bass Gain, Bass Freq, Mid Gain, Mid Q, Hi Gain, Hi Freq, Solo (no Spread) - note
[O] lists "Speed" as #2 per side; [X] has no Spread for A/B. **Verify order (X003).**
Model: SPL Vitalizer-style "psycho EQ": bass = resonant LP shelf + phase-shifted mix, mid = complementary
mid-scoop, hi = HP-filtered band with dynamic (process) gain; solo = added signal only. Fork WING ENHANCE (same
1..50 knob scales).

**EXC** (7): 1 Tune 1k..10k Hz log; 2 Peak 0..100; 3 Zero Fill 0..100; 4 Timbre -50..+50 (odd <-> even); 5 Harmonics
0..100; 6 Mix 0..100; 7 Solo OFF/ON. **EXC2** (14): A then B. Model: Aural Exciter: side-chain HPF (Tune, Peak =
resonance, Zero Fill = slope fill), harmonic generator (asymmetric/symmetric waveshaper, Timbre), mixed back.
Fork WING EXCITER.

**IMG** (7): 1 Balance -100..+100 (mono vs stereo content); 2 Mono Pan; 3 Stereo Pan; 4 Shv Gain 0..12 dB; 5 Shv Freq
100..1000 Hz log; 6 Shv Q 1..10; 7 Out Gain -12..+12. Model: M/S matrix, independent M and S panning, shelving
filter on S (phase/width at low frequencies). Difficulty S.

**EDI** Edison EX1 (8): 1 Active; 2 Stereo Input ST/M-S; 3 Stereo Output ST/M-S; 4 ST Spread -50..+50; 5 LMF Spread
-50..+50 (low-mid spread); 6 Balance -50..+50; 7 Center Distance -50..+50; 8 Out Gain -12..+12. Model: M/S width with
a frequency-dependent (low-mid) spread band, centre-distance = M level/filtering. A correlation meter is shown in the
UI (meter output). Difficulty S.

**SON** Sound Maxer (8): per A/B: Active, Lo Contour 0..10, Process 0..10, Out Gain -12..+12. Model: BBE 482i:
3-band split (~150 Hz, ~2.4 kHz crossover), band delays (LF delayed ~2.5 ms, mid ~0.5 ms relative to HF) to
"phase-correct", Lo Contour and Process = LF/HF band gains (Process also level-dependent in the 482i). Difficulty M
(no WING counterpart).

- Family F11.

### 8.12 Amp and tube (AMP, AMP2, DRV, DRV2)

**AMP** (9): 1 Preamp 0..10; 2 Buzz 0..10; 3 Punch 0..10; 4 Crunch 0..10; 5 Drive 0..10; 6 Low 0..10; 7 High 0..10;
8 Level 0..10; 9 Cabinet OFF/ON. **AMP2** (18): A then B. Model: SansAmp PSA-1/GT2-style: input gain, three
frequency-weighted distortion stages (Buzz = LF breakup, Punch = mid, Crunch = HF), power-amp drive, post-EQ,
cabinet IR/filter. WING RACK AMP has the identical knob set - fork. Oversampling (4x) required.

**DRV** (10): 1 Drive 0..100; 2 Even Ear 0..50; 3 Odd Ear 0..50; 4 Gain -12..+12; 5 Lo Cut 20..200 Hz log; 6 Hi Cut
4k..20k log; 7 Lo Gain -12..+12; 8 Lo Freq 50..400 log; 9 Hi Gain -12..+12; 10 Hi Freq 1k..10k log. **DRV2** (20): A then
B. Model: input band-limit -> waveshaper with independent even (asymmetric) and odd (symmetric) harmonic amounts ->
output shelves; oversampled. Difficulty M (no exact WING counterpart; reuse WING `fx_amp`/tape saturation building
blocks).

- Family F12.

## 9. Proposed decomposition of the FX epic X041

Prerequisites shared by all: **X040** (FX rack framework: 8 slots, slot rules FX1-4 vs FX5-8, send/return vs
insert, stereo / dual / M-S topologies, per-half insert ownership, parameter plumbing `/fx/n/par/NN` with
lin/log/enum tapers, RT-safe type switching with crossfade/state reset), **X030** (x32-dsp primitives forked from
wing-dsp: biquads, SVF, delay lines, oversampling, detectors, smoothing), **X006** (Wing reuse audit/licensing) and
**X003** (authoritative FX parameter tables). Every family task: one module per type in `crates/x32-blocks/src/fx/`,
unit tests + criterion bench per type (CLAUDE.md), `.scn` round-trip of its parameter line (X011), and a fidelity
entry in the X062 report.

Generic acceptance tests per type (abbreviated "GT" below):
(a) parameter parse/print round-trip for every value of every enum and the range ends; (b) silence in -> silence
out (no denormals, no DC), no NaN/Inf under full-scale noise and parameter-automation fuzz; (c) bypass/mix 0 % =
bit-exact dry (where the type has a mix); (d) dual types: A and B independent (impulse on L only leaves R untouched);
(e) RT: zero allocations in `process()` (alloc-counting test), CPU per slot within the X060 budget at 48 kHz/64
samples; (f) type switch mid-stream produces no click above -60 dBFS.

| Task | Title | Members (tokens) | Depends | Type-specific acceptance tests | Size |
|---|---|---|---|---|---|
| **X041a** | FX family F1: graphic EQs | GEQ, GEQ2, TEQ, TEQ2 | X040, X030 | GT; each band at +/-15 dB hits its centre gain within 0.5 dB (GEQ: ISO 1/3-oct centres); TEQ: for random slider sets the response at the 31 centres matches sliders within 1 dB; master level exact | S |
| **X041b** | F2: Lexicon-480L-style reverb engine | HALL, AMBI, RPLT, ROOM, CHAM, PLAT | X040, X030, X006 | GT; measured RT60 (500 Hz-2 kHz) within 10 % of DECAY over the range; BASS MULT changes LF RT60 ratio within 15 %; pre-delay exact to 1 sample; LO/HI CUT -3 dB points within 5 %; stereo decorrelation (IACC < 0.3) at SPREAD max; RPLT/ROOM echo taps and CHAM reflections at the set times; Rivers.scn ROOM/HALL settings render without artefacts | L |
| **X041c** | F3: vintage + shaped reverbs | VREV, VRM, GATE, RVRS | X041b | GT; VREV decay range 0.3..4.5 s and LO/HI MULT ratios; Vintage ON adds noise floor/transformer THD; VRM ER L/R delays exact, Freeze sustains indefinitely with input muted; GATE tail length = DECAY +/-5 % with abrupt cut; RVRS envelope rises over DECAY and peaks at its end | L |
| **X041d** | F4: delays | DLY, 3TAP, 4TAP | X040, X030 | GT; tap times = TIME x FACTOR within 1 sample; feedback decay per repeat matches FEED; Mode X crosses L/R; MONO sums input; time change without zipper/pitch artefacts; feedback filters' corner frequencies | S |
| **X041e** | F5: chorus / flanger / phaser / dimension | CRS, FLNG, PHAS, DIMC | X040, X030 | GT; LFO rate = SPEED (spectral peak of modulation); L/R phase offset = PHASE; flanger comb notches move between DELAY bounds; FEED sign changes notch/peak pattern; phaser notch count = STAGES/2; DIMC 4 modes x combinations match SDD-320 delay/rate table (documented in the task) | M |
| **X041f** | F6: filter / rotary / tremolo / sub / pitch | FILT, ROTA, PAN, SUB, PIT, PIT2 | X040, X030 | GT; FILT cutoff tracks BASE, 2- vs 4-pole slope 12/24 dB/oct, self-oscillation at max RESO, side-chain mode uses R envelope; ROTA horn/drum speeds at LO/HI SPEED, acceleration time-constant, STOP; PAN depth/phase; SUB output at f/2 and f/4 for a sine in each RANGE; PIT shifts a sine by exactly SEMI+CENT (within 1 cent), latency reported | L |
| **X041g** | F7: combination effects | D/RV, CR/R, FL/R, D/CR, D/FL, MODD | X041d, X041e, small PCM-70 chamber (new, shares X041b's FDN primitives) | GT; BALANCE extremes = pure delay / pure second effect; X-FEED routes delay into effect 2; Pattern X variants cross-feed; MODD PAR vs SER topology; MODD reverb types AMB/CLUB/HALL decay ordering | M |
| **X041h** | F8: dynamics FX | DES, DES2, WAVD, LIM, CMB, CMB2 | X040, X030 | GT; LIM: output never exceeds OUT GAIN ceiling (true-peak within 0.1 dB with look-ahead), attack/release time constants, AUTO GAIN; DES: sibilant-band GR on a 6-8 kHz burst, none on a 500 Hz tone, MALE/FEM detection bands; WAVD: attack +100 raises transient crest factor, sustain -100 shortens decay; CMB: 5-band split sums flat (Xover 0, all band gains 0, compressor idle), per-band solo, ratio/threshold static curve, SBC moves band gains toward a long-term balance | L |
| **X041i** | F9: Pultec family | P1A, P1A2, PQ5, PQ5S | X040, X030, X006 | GT; magnitude response vs published EQP-1A / MEQ-5 curves (boost/atten at each frequency step within 1 dB); simultaneous LF boost+atten produces the characteristic shelf-with-dip; Transformer ON adds LF THD < 1 % at -10 dBFS | M |
| **X041j** | F10: vintage compressors | FAC, FAC1M, FAC2, LEC, LEC2, ULC, ULC2 | X040, X030, X006 | GT; static curves vs published hardware curves (670 vari-mu knee, LA-2A COMP vs LIM, 1176 ratios incl. ALL); FAC TIME positions 1-6 attack/release; LEC two-stage release; ULC attack/release knob ranges (20-800 us / 50-1100 ms); FAC1M M/S matrix exact; Rivers.scn FAC2/LEC2 settings render with plausible GR | L |
| **X041k** | F11: enhancers and stereo tools | ENH, ENH2, EXC, EXC2, IMG, EDI, SON | X040, X030 | GT; SOLO outputs only the added signal; EXC Timbre -50 / +50 generates predominantly odd / even harmonics; IMG/EDI: mono input stays mono at neutral settings, M/S spread changes S/M ratio as set, ST/M-S in/out modes invertible; SON LF/HF band gains and relative band delays | M |
| **X041l** | F12: amp and tube | AMP, AMP2, DRV, DRV2 | X040, X030 (oversampling) | GT; aliasing below -80 dB for a 5 kHz sine at max drive (4x OS); DRV Even/Odd controls harmonic parity; AMP cabinet ON band-limits (~80 Hz-5 kHz); level knobs monotonic | M |

Suggested order: X041a (validates the framework, also needed for the very common GEQ inserts), X041h-LIM and X041j
(used in `Rivers.scn`: FAC2, DES2, LEC2, LIM), X041b (ROOM/HALL in `Rivers.scn`), then X041d, X041e, X041c, X041f,
X041i, X041k, X041l, X041g.

## 10. X32 <-> WING model map (same hardware reference)

| X32 | WING [WING] | Match |
|---|---|---|
| HALL, AMBI, ROOM, CHAM | HALL, AMBI, ROOM, CHAMBER | same parameter sets (WING ranges narrower) - fork |
| RPLT | PLATE (`lex_plate`) | same set (attack, spin, echo/feed) - fork |
| PLAT (PCM-70) | - | new |
| VREV, VRM, GATE, RVRS | V-REV, V-ROOM, GATED, REVERSE | same sets - fork |
| DLY | ST-DL | close (WING adds pattern) - fork |
| 3TAP, 4TAP | - (TAP-DL is UltraTap) | new, trivial |
| CRS, FLNG, PHAS, DIMC | CHORUS, FLANGER, PHASER, DIMCRS | same sets - fork |
| FILT, ROTA, PAN, SUB | MOOD, ROTARY, PANNER, SUB | close - fork |
| PIT, PIT2 | PITCH, D-PITCH | close - fork |
| D/RV | DEL/REV | partial |
| CR/R, FL/R, D/CR, D/FL, MODD | - | compose |
| GEQ/GEQ2/TEQ/TEQ2 | GEQ (STD/TRU) | fork |
| DES/DES2 | DE-S2 | same set - fork |
| P1A/P1A2 + PQ5/PQ5S | PULSAR (EQ1 + EQ5) | same knob sets - split |
| WAVD | WAVE (gate-slot) | fork |
| LIM | LIMITER | same set - fork |
| CMB/CMB2 | C5-CMB | same structure - fork |
| FAC/FAC1M/FAC2 | F670 (dyn) | fork (X32 knob mapping) |
| LEC/LEC2 | LA (dyn) | fork |
| ULC/ULC2 | 76LA (dyn) | fork |
| ENH/ENH2, EXC/EXC2 | ENHANCE, EXCITER | same sets - fork |
| IMG, EDI | (V-IMG partial) | new, simple |
| SON | - | new |
| AMP/AMP2 | RACK AMP | same knob set - fork |
| DRV/DRV2 | - (WARM/TAPE building blocks) | new |
| gate EXP2-4/GATE/DUCK, dyn COMP/EXP, EQ PEQ/shelves/cuts/X-overs | WING GATE/DUCK (`xseries_gate/ducker`), COMP/EXP (`xseries_comp/exp`), EQ STD (`xseries`) | X32-native algorithms carried into WING - fork |

About 47 of the 61 X32 types (plus D/RV partially) have a WING model with the same hardware reference and (nearly) the same parameters.
The WING models' fidelity status (measured vs guessed) must be checked per model in X006 before trusting them as
references.

## 11. Open questions

1. Integer FX `type` order for the pairs listed in section 7 note (1) - X003.
2. fw-4 ranges where [O] and [E] differ (RPLT/ROOM/CHAM diffuse 1..30 vs 0..100 - `Rivers.scn` ROOM diffuse 68
   supports 0..100; ROOM size ..72 vs ..76; VRM sizes/ER ranges; VREV decay/hi cut; LIM in/out gain; FAC input gain
   and time; CRS delay max; PIT delay max; FILT base min) - X003 from X32-Edit 4.4.1.
3. PIT2 and ENH2 parameter lists/order.
4. EQ curve shapes: VEQ, shelf slope, EQ-band LCut/HCut order, Q definition; low-cut slopes - measure (X033).
5. Gate/dyn time constants, knee width mapping, RMS window, auto attack/release - measure (X032/X034).
6. Combinator SBC algorithm and crossover frequencies (Xover -50..+50 shifts what?).
7. Stereo FX inserted on a mono strip (input duplication?).
8. No public X32 impulse responses or FX measurements were found; X062 should capture IRs/sweeps from a console for
   every reverb/delay/mod type (tools/verify-hardware kit from wing-simulator).

## Sources

- P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol* v0.64:
  https://wiki.munichmakerlab.de/images/1/17/UNOFFICIAL_X32_OSC_REMOTE_PROTOCOL_%281%29.pdf
- P.-G. Maillot, X32 sources incl. emulator `X32.c` (fw 4.06) and `X32Fx.h`: https://github.com/pmaillot/X32-Behringer
- Behringer X32 user manual: https://protolight.com/files/2019/08/Behringer-X32_Manual.pdf (also
  https://bclproductions.com.au/downloads/X32_M_EN.pdf), FX descriptions pp. 21-28.
- Behringer X32 preliminary manual FX pages: https://manualsdump.com/en/manuals/behringer-x32/244652/21 (to /25)
- Midas M32 manual FX pages: https://www.manualslib.com/manual/819691/Midas-M32.html?page=42 (to page=54)
- Dana Tucker, X32/M32 effects overview: https://danatucker.com/x-m-32-effects-overview/
- Drew Brashler (dBB Audio) X32 effect tutorials, e.g. https://drewbrashler.com/2016/behringer-x32-effects-tutorial-ultimo-compressor/,
  https://drewbrashler.com/2016/behringer-x32-effects-tutorial-leisure-compressor/,
  https://drewbrashler.com/2016/behringer-x32-effects-tutorial-vintage-reverb/
- `fixtures/Rivers.scn`, `fixtures/extracted/X32-Edit.app` (strings), WING reference
  `/Users/sam/code/wing-simulator/docs/research/models.md`.
