# Verify on hardware: what only a real X32 can settle

Consolidated from the X062 task log (the wishlist every DSP / engine task left behind: X007, X031-X03B,
X036-X040, X041a-l, X065). Everything here is an assumption the simulator makes because X32-Edit, the
manuals and the firmware we can read do not say. [docs/fidelity-report.md](fidelity-report.md) lists what
*is* verified against X32-Edit's own curves (`make fidelity-report`: EQ, low cut 24 dB/oct, key filter,
static dyn / gate laws) and measures everything else as UNVERIFIED rows; this file says how to settle
those rows with a console.

Three effort tiers:

1. **Quick (~20 min)**: the `tools/verify-hardware` kit's quick tier (14 scenes recorded in one REAPER
   pass). Settles the items marked **Q** below, the ones that colour every mix.
2. **Full (~70 min)**: the kit's full tier (46 scenes). Adds the items marked **F**.
3. **Manual (~30-45 min)**: checks the kit cannot automate (console UI, meters, monitor section), marked
   **M**, each with its procedure.

Procedure and commands for 1 and 2: [tools/verify-hardware/README.md](../tools/verify-hardware/README.md).
In short: `tools/verify-hardware/verify.sh gen kit`, import `kit/scenes/*.scn`, record `kit/session.RPP`,
`tools/verify-hardware/verify.sh analyse kit <take.wav> verify-report --update-doc`. The analysis reports
deviations per assumption, **fits** the parameter value the console behaves like and **ranks the
alternatives** where the question is discrete (pan law, slope, discretisation). Results land in the
Results block at the end of this file.

## Priority 1: every mix (quick tier)

| # | Tier | Area | Assumption (simulator today) | How it is settled | Scene / check | Source |
|---|---|---|---|---|---|---|
| 1 | Q | Path | Unity path card in -> ch -> Main L -> card out, flat, no colouration; console I/O latency (baseline for all others) | level, FR, THD, latency | `00-thru` | X050 |
| 2 | Q | Pan | PAN_LAW: mono channel at centre = -3 dB on each side (constant power): -20 dBFS in -> -23 dBFS on Main L | stairs offset; hypothesis ranks 0 / -3 / -4.5 / -6 dB | `01-pan-centre` | X036 |
| 3 | Q | Low cut | 12 dB/oct (and 18) = Butterworth of that order at `hpf`; X32-Edit only ever draws 24 dB/oct | FR; fits the corner, ranks 12/18/24 slopes | `02-lowcut-12` (F: `03`, `04`) | X007, X031 |
| 4 | Q | EQ | Discretisation near Nyquist (`eq::DEFAULT_DISCRETISATION` = bilinear, pre-warped at f): PEQ +12 dB Q2 at 10 kHz reads +1.58 dB at 15 kHz (bilinear) vs +3.13 (matched) vs +2.98 (X32-Edit display) | FR 6-16 kHz; ranks bilinear / matched / display; fits the gain | `05-eq-peq10k` (F: `06-eq-hshv10k`: 11.73 vs 11.33) | X007, X033 |
| 5 | Q | Gate | GATE time constants: attack = 10-90 % in dB, hold, release (Wing-derived), 40 Hz detector release (3.98 ms); static law is X007-exact | stairs, steps, bursts; fits threshold and release | `10-gate` | X032 |
| 6 | Q | Dynamics | PEAK follower (4.55 ms) vs averaging; attack/release definitions; the 1.0034 threshold factor (`thr/6` vs `in/6.0206`) | stairs (threshold offset), steps; fits thr, attack, release | `13-dyn-peak` | X034 |
| 7 | Q | Dynamics | RMS detector time constant 20 ms (EXP 2 ms) | steps; fits attack, release | `14-dyn-rms` | X034 |
| 8 | Q | FX reverb | HALL (Lexicon-style engine): Decay = mid-band RT60, PreDelay exact, level/voicing | RT60, first arrival, decay curve; fits Decay | `20-fx-hall` | X041b |
| 9 | Q | FX reverb | VREV: Decay = RT60 (Vintage off), LO/HI MULT | as above | `26-fx-vrev` | X041c |
| 10 | Q | FX delay | DLY taps = Time x Factor (+ Offset), feedback per repeat | first arrival, decay curve; fits Time | `30-fx-dly` | X041d |
| 11 | Q | FX GEQ | GEQ band = constant-Q 4.32 (1/3 octave) bell (WING `fx_parchg_geq` law, [H] for X32; X32-Edit draws no GEQ curve) | FR of 1k +12 dB | `32-fx-geq` | X041a, X007 |
| 12 | Q | FX dynamics | LIM: ceiling = OutGain (Auto Gain off: OutGain - InGain), squeeze/auto, 64-sample look-ahead | stairs, steps, latency vs `00-thru` | `36-fx-lim` | X041h |
| 13 | Q | FX dynamics | ULC (FET): curve, attack/release taper, 53-sample latency | stairs, steps, tone, latency | `39-fx-ultimo` | X041j |
| 14 | Q | FX amp | AMP: voicing / cabinet sweep, default level, 47-sample latency | FR, stairs, tone, latency | `45-fx-amp` | X041l |
| 15 | Q | Latency | Every FX type's console latency vs the simulator's reported latency (the rack compensates exactly that) | each scene's latency minus `00-thru`'s, beyond the simulator's | every FX scene | X040 |

## Priority 2: per-block detail (full tier)

| # | Tier | Area | Assumption | Scene | Source |
|---|---|---|---|---|---|
| 16 | F | EQ | VEQ asymmetric bell (pole Q fixed for boost) at 48 kHz; fits Q | `07-eq-veq` | X007, X033 |
| 17 | F | EQ | main/mtx eq/1 = 1-section crossover (BU6/BU12/BS12): eq/2 stays active (X32-Edit skips drawing it); 18/24 dB types take eq/2's slot | `08-eq-xover-main` | X007, X033 |
| 18 | F | Gate | EXP2/3/4 slopes and floor at range; DUCK above threshold | `11-gate-exp2`, `12-gate-duck` | X032 |
| 19 | F | Dynamics | LIN envelope ballistics (100.183 dB/s per unit); AUTO programme-dependent constants (charge 60 ms, fast release 47 ms, slow x4, 0.3-6 s) | `15-dyn-lin`, `16-dyn-auto` | X034 |
| 20 | F | Dynamics | knee width 1.2 x knee bits; make-up applied after the dry/wet mix (order); EXP floor | `17-dyn-knee-makeup-mix`, `18-dyn-exp` | X034 |
| 21 | F | FX reverb | PLAT, ROOM, AMBI, RPLT, CHAM, VRM: Decay = RT60, pre-delay, ER / echo taps; GATE reverb envelope cut at Decay; RVRS swell peaks at PreDelay + Decay, Rise; VREV Vintage noise / band-limit; QRS bandwidth, Attack/Rise units | `21`-`29` | X041b, X041c |
| 22 | F | FX delay | 3TAP / 4TAP tap times and pans | `31-fx-3tap` | X041d |
| 23 | F | FX GEQ | TEQ (TruEQ) solver: slider = response at the band centre | `33-fx-teq` | X041a |
| 24 | F | FX Pultec | P1A / PQ5 boost/atten curves (from WING PULSAR curves), transformer colour (EQ1/EQ5) | `34-fx-p1a`, `35-fx-pq5` | X041i |
| 25 | F | FX dynamics | FAC vari-mu curve and Time presets; LEC opto curve and release memory; DES side bands; WAVD attack/sustain dB mapping; CMB crossover spacing (XOSpc), attack, band lock, SBC | `37`-`42` | X041h, X041j |
| 26 | F | FX colour | ENH / EXC band maps, harmonic shares, 46-sample latency; DRV drive range / unity, Even = 0 gives no H2, cut slopes; SON contours, low-band delay | `43`-`47` | X041k, X041l |

Not in the kit (time-variant or no fitting stimulus yet), listen / measure by hand if needed: PHAS
octave mapping, chorus / flanger swing, DIMC button table (X041e); FILT resonance / oscillation, ROTA
acceleration / ratio, SUB ranges 200/400/800 Hz, PIT delay / gain (X041f); IMG / EDI laws (X041k); the
combination FX D/RV, CR/R, FL/R, D/CR, D/FL, MODD (X041g; their reverb / delay parts can be checked like 21 / 22 by adding a scene); the 6 slot-insert variants of
split-stereo inserts (+64 samples, X040).

## Priority 3: manual checks (console UI / OSC)

| # | Tier | Area | Assumption (simulator) | Procedure | Source |
|---|---|---|---|---|---|
| 27 | M | Low cut / delay | Channel delay sits inside the input slot: the IN/LC tap and the gate/dyn key include the delay | ch 1 delay 10 ms, key = self, send a click: compare card out of a direct out tapped at IN/LC with one at POST | X031 |
| 28 | M | Key | Key tap point; key filter at 48 kHz bilinear vs analog-matched (fidelity report: up to 2.9 dB at 11 kHz for HC12 at 1.26 kHz) | gate keyed from ch 2 with a filtered key; compare GR meter vs simulator | X031, X032 |
| 29 | M | Strip order | PRE insert before PRE dyn; the <-EQ tap includes PRE dyn; low cut mirrored on stereo-linked pairs; linked detection = max of both sides | direct outs at each tap with insert / dyn positions toggled | X035 |
| 30 | M | Mix | LCR law (M/C send level vs pan); GRP_USES_LEVEL = false; SENDS_FOLLOW_MUTE = true; STEREO_TO_MONO = 0.5 | -20 dBFS tone, read M/C and bus meters while panning / muting | X036 |
| 31 | M | Main | LR mute also mutes M/C under mono-link; main fader holds level during Use-Master-Fader solo, drives the monitor only while soloed | mute main LR with M/C linked; solo with the setting on/off | X065 |
| 32 | M | Automix | Automix detection tap PRE, gain applied post-fader; 5 ms / 100 ms detector; muting a channel removes it from its group | 2 channels in group X, one muted: watch the other's automix gain | X03B |
| 33 | M | Monitor | PFL is mono at unity on both sides; dimpfl; monitor source LR == LRAFL; osc / talkback add to (not replace) the destination. Not modelled: `/config/solo/mute`, masterctrl, talkback latch + comp | solo a channel, read phones / CR via card out; toggle each setting | X038 |
| 34 | M | Meters | RTA peak hold / decay law; `/meters/10` and `/meters/14` per-FX word layouts; per-type meter words | subscribe with OSC (`/meters ,si /meters/10 0`) during the kit's steps section and compare with `x32-sim` | X039, X040, X041a-l |
| 35 | M | FX solo | Solo of inserted FX (FX 5-8 node outputs, monitor per-slot source) is not built | solo an FX return with an insert FX | X040 |
| 36 | M | Dynamics | Auto mode, LIN/LOG shapes: also visible on the GR meter (`/meters/2`) | as 34 | X034 |
| 37 | M | FX rack | An insert's type switch crossfades through the dry signal (can be louder than wet-only types on either side); does the X32 mute the slot on a type change instead? | insert a reverb on a channel with a steady tone, switch types, record the card return | X041g |

## Scenes and the assumptions they test

Generated by `tools/verify-hardware/verify.sh scenes --update-doc` from the kit's catalog
(`apps/x32-render/src/verify/scenes.rs`).

<!-- verify:scenes:begin -->

| Scene | Tier | Tests | Fits / hypotheses | Area | Assumption under test | Source |
|---|---|---|---|---|---|---|
| `00-thru` | quick | fr, stairs, tone | - | Path | unity path: card in 1 -> ch 1 (hard left) -> Main L -> card out 1 at 0 dB, flat, no colouration; console I/O latency baseline for every other scene | X050 |
| `01-pan-centre` | quick | stairs | centre pan law on Main L | Pan law | PAN_LAW: mono channel panned centre is -3 dB on Main L (constant power); -20 dBFS in -> -23 dBFS out | X036 |
| `02-lowcut-12` | quick | fr | low-cut corner (Hz); low-cut slope at 101 Hz | Low cut | channel low cut 12 dB/oct is a 2nd-order Butterworth at hpf (X32-Edit only ever draws 24 dB/oct) | X007, X031 |
| `03-lowcut-18` | full | fr | low-cut corner (Hz); low-cut slope at 101 Hz | Low cut | channel low cut 18 dB/oct is a 3rd-order Butterworth at hpf | X007, X031 |
| `04-lowcut-24` | full | fr | low-cut slope at 101 Hz | Low cut | channel low cut 24 dB/oct is a 4th-order Butterworth (as X32-Edit draws it) | X007, X031 |
| `05-eq-peq10k` | quick | fr | PEQ gain (dB); PEQ discretisation near Nyquist | EQ discretisation | EQ near Nyquist: PEQ +12 dB Q2 at 10 kHz reads +1.6 dB at 15 kHz (bilinear) vs +3.1 (matched) vs +3.0 (X32-Edit display) | X007, X033 |
| `06-eq-hshv10k` | full | fr | HShv discretisation near Nyquist | EQ discretisation | EQ near Nyquist: HShv +12 dB at 10 kHz reads 11.73 dB at 15 kHz (bilinear) vs 11.33 (matched) | X007, X033 |
| `07-eq-veq` | full | fr | VEQ Q | EQ | VEQ asymmetric bell: +12 dB Q 2 at 1 kHz (pole Q fixed for boost, bell widens with gain) | X007, X033 |
| `08-eq-xover-main` | full | fr | eq/2 under a 1-section crossover on eq/1 | EQ crossover | main eq/1 = BU12 (1-section crossover) leaves eq/2 active on the console (X32-Edit does not draw it) | X007, X033 |
| `10-gate` | quick | stairs, steps, bursts | gate threshold (dB); gate release (ms) | Gate | GATE static law (X007 exact) and time constants: attack 10 ms = 10-90 % (dB), hold 50 ms, release 200 ms, 40 Hz detector | X032 |
| `11-gate-exp2` | full | stairs, steps | - | Gate | EXP2 expander: 2:1 below threshold, floor at range | X032 |
| `12-gate-duck` | full | stairs | - | Gate | DUCK: -range at or above threshold | X032 |
| `13-dyn-peak` | quick | stairs, steps | comp threshold (dB); comp attack (ms); comp release (ms) | Dynamics | COMP PEAK LOG: static law with the 1.0034 threshold factor, PEAK follower, attack 10 / release 150 ms | X034 |
| `14-dyn-rms` | quick | stairs, steps | comp attack (ms); comp release (ms) | Dynamics | COMP RMS LOG: RMS detector 20 ms (EXP 2 ms) vs averaging, same static law | X034 |
| `15-dyn-lin` | full | stairs, steps | comp release (ms) | Dynamics | COMP LIN envelope: linear-time ballistics (100.183 dB/s per unit), same static law | X034 |
| `16-dyn-auto` | full | steps, bursts | - | Dynamics | COMP AUTO: programme-dependent attack/release constants | X034 |
| `17-dyn-knee-makeup-mix` | full | stairs | - | Dynamics | knee 5 (1.2 x knee bits wide), make-up +6 dB applied after the 50 % mix (order) | X034 |
| `18-dyn-exp` | full | stairs, steps | - | Dynamics | EXP mode: downward expansion below threshold and its floor | X034 |
| `20-fx-hall` | quick | ir | HALL Decay (s) | FX reverb | HALL: Decay = mid-band RT60, PreDelay exact, voicing (insert on ch 1, FX1L) | X041b |
| `21-fx-plate` | full | ir | PLAT Decay (s) | FX reverb | PLAT: Decay = RT60, PreDelay | X041b |
| `22-fx-room` | full | ir | ROOM Decay (s) | FX reverb | ROOM: Decay = RT60, early reflections | X041b |
| `23-fx-ambi` | full | ir | - | FX reverb | AMBI: Decay = RT60 | X041b |
| `24-fx-rplt` | full | ir | - | FX reverb | RPLT: Decay = RT60, echo taps | X041b |
| `25-fx-cham` | full | ir | - | FX reverb | CHAM: Decay = RT60, ER taps | X041b |
| `26-fx-vrev` | quick | ir | VREV Decay (s) | FX reverb | VREV: Decay = RT60 (Vintage off), LO/HI MULT, PreDelay | X041c |
| `27-fx-vrm` | full | ir | - | FX reverb | VRM: Decay = RT60, ER delays | X041c |
| `28-fx-gate-rev` | full | ir | - | FX reverb | GATE reverb: envelope cut at Decay, attack | X041c |
| `29-fx-rvrs` | full | ir | - | FX reverb | RVRS: swell peaks at PreDelay + Decay, Rise | X041c |
| `30-fx-dly` | quick | ir | DLY Time (ms) | FX delay | DLY: tap = Time x Factor (+ Offset), feedback decay per repeat, LC/HC filters | X041d |
| `31-fx-3tap` | full | ir | - | FX delay | 3TAP: tap times = Time x Factor | X041d |
| `32-fx-geq` | quick | fr | - | FX GEQ | GEQ: band 1k +12 dB is a constant-Q 4.32 (1/3 oct) bell (WING law, [H] for X32) | X041a |
| `33-fx-teq` | full | fr | - | FX GEQ | TEQ: TruEQ solver, 1k +12 dB lands at the slider | X041a |
| `34-fx-p1a` | full | fr, tone | - | FX Pultec | P1A: LoBoost 5 at 60 Hz + HiBoost 5 at 12 kHz curves, transformer colour | X041i |
| `35-fx-pq5` | full | fr, tone | - | FX Pultec | PQ5: EQ5 curves, transformer colour | X041i |
| `36-fx-lim` | quick | stairs, steps | - | FX dynamics | LIM: ceiling = OutGain, Squeeze/Knee/Auto Gain, release, 64-sample look-ahead latency | X041h |
| `37-fx-fair` | full | stairs, steps, tone | - | FX dynamics | FAC: vari-mu static curve and Time constants | X041j |
| `38-fx-leisure` | full | stairs, steps | - | FX dynamics | LEC: opto curve and release memory | X041j |
| `39-fx-ultimo` | quick | stairs, steps, tone | - | FX dynamics | ULC: FET curve, attack/release taper, 53-sample latency | X041j |
| `40-fx-deesser` | full | fr, bursts | - | FX dynamics | DES: side bands and range | X041h |
| `41-fx-wavd` | full | steps, bursts | - | FX dynamics | WAVD: attack/sustain dB mapping | X041h |
| `42-fx-cmb` | full | fr, stairs, steps | - | FX dynamics | CMB: crossover spacing, attack, band lock, SBC | X041h |
| `43-fx-enh` | full | fr, tone | - | FX enhancer | ENH: band maps, harmonic shares, 46-sample latency | X041k |
| `44-fx-exc` | full | fr, tone | - | FX enhancer | EXC: tune/harmonics/timbre, latency | X041k |
| `45-fx-amp` | quick | fr, stairs, tone | - | FX amp | AMP: voicing, cabinet, default level, latency | X041l |
| `46-fx-drv` | full | fr, stairs, tone | - | FX amp | DRV: drive range/unity, Even=0 no H2, cut slopes | X041l |
| `47-fx-son` | full | fr, tone | - | FX enhancer | SON: contours, low-band delay | X041k |
<!-- verify:scenes:end -->

## Results

Not run yet. `tools/verify-hardware/verify.sh analyse kit <take> verify-report --update-doc` replaces this
block with the latest run (write the date, console model and firmware in the line below it by hand).

<!-- verify:results:begin -->
<!-- verify:results:end -->
