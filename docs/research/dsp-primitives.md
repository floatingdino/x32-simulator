# x32-dsp primitives: inventory and task map (X030)

What `crates/x32-dsp` provides, where each piece came from, and which X32 block / FX family task uses it.
Inputs: `docs/research/models.md` and `signal-flow.md` (X004), `wing-reuse.md` (X006), the X031-X03B, X039,
X041a-l and X056 task files, and wing-simulator @ `957b406` (read-only reference).

Rule of thumb for later tasks: **if a piece is generic DSP, it lives here; if it encodes a console's or a
hardware unit's behaviour (laws, knob scales, voicing, presets, engine topology), it lives in the model in
`x32-blocks`.** Every primitive below has unit tests in its module, a criterion bench (`benches/dsp.rs` for the
X001 fork, `benches/prims.rs` for X030) and is covered by the counting-allocator test `tests/no_alloc.rs`
(allocation only in constructors; all `tick`/`process`/`push`/`split`/`set*` paths and the filter design
functions are allocation-free).

## 1. Gap analysis summary

X001 forked wing-dsp unchanged (biquad/RBJ/Butterworth/LR, SoA bank, TPT SVF, detectors, fractional delay,
2x/4x halfband oversampling, smoothers, gain tables, SIMD dots, denormals). Against what the X32 tasks need,
that left these gaps, all closed by X030 except where noted:

| Need (task) | Was | Now |
|---|---|---|
| EQ prototypes beyond RBJ: decramped PEQ near Nyquist, analog-matched HCut (X033, X031) | only bilinear RBJ (cramps above ~10 kHz at 48 kHz) | `design::peak_orfanidis`, `lowpass_matched`, `lowpass1_matched` |
| Bessel BS12/BS24 crossover types on main/matrix EQ bands 1/6 (X033) | missing | `design::bessel` (orders 1-8; phase / -3 dB / delay normalisation; phase = Wing's BS12/BS24, tested against Wing's constants) |
| VEQ ("vintage" peaking) (X033) | missing | **added by X033**: `design::proto::vintage_peak` (X007 law; = RBJ peak with `Q' = Q 10^(-\|g\|/40)`), with the other X32 band prototypes (`proto::{peak, shelf, lowpass1/2, highpass1/2}`) as `design::AnalogSection`s discretised by `Discretisation::{Bilinear, Matched}` |
| Tilt / first-order shelves (X041k SON, X041l DRV, Pultec make-up) | only RBJ 2nd-order shelves | `design::shelf1`, `design::tilt` |
| LR band split summing flat (X041h CMB, X041k SON/ENH, X041f ROTA 800 Hz) | LR sections only, no split network / all-pass compensation | `design::LrCrossover`, `BandSplitter` (2-6 bands, LR4/LR8), `allpass_of` |
| LFOs, waveforms, noise, random drift, S&H (X041e, X041f, X041b/c, X041g) | missing (private copies inside Wing models) | `lfo::{Lfo, wave, Rng, Drift, SampleHold}` |
| Envelope for FX env-mod (X041e PHAS, X041f FILT/PAN) | missing | `detector::AhrEnvelope` |
| Click-free delay-time changes (X041d DLY/3TAP/4TAP, X041b echo/reflection taps, X031 channel delay) | missing | `delay::CrossfadeTap` |
| Inertial / slew-limited parameter glides (X041f ROTA rotor speed, tape-style delay glides) | one-pole only | `smooth::SlewGlide` (asymmetric up/down tau + rate limit) |
| Dry-path latency alignment (X041k, X041l oversampled paths, X041h look-ahead) | heap `DelayLine` only | `delay::FixedDelay<N>` |
| Reverb building blocks (X041b/c/g) | missing | `diffuse::{SchroederAllpass, DampedComb, hadamard, householder, sign, t60_gain}`, `bank::LaneBiquads<N>` |
| Pitch shifter voice (X041f PIT/PIT2) | missing | `pitch::{GrainVoice, ShiftCfg, Shifter, search_jump, grain_step, ratio}` |
| Anti-aliased saturation (X041l AMP/DRV, X041k EXC/ENH, X041j tube stages, X041e DIMC BBD, X041c VREV Vintage) | missing | `shaper::{soft_clip, Adaa1, BiasedTanh, Curve, Adaa2, RectAdaa, ln_cosh, audio_taper}` |
| Soft-knee gain computers, look-ahead peak hold (X041h LIM/DES/CMB/WAVD, hold/look-ahead in X032/X034) | missing | `dynamics::{soft_knee, compressor_gain_db, expander_gain_db, limiter_gain, isp_peak, SlidingMax, MovingAverage}` |
| LUFS (M/S/I), LRA, true peak, correlation (X056, X050, X062, X041h LIM true-peak acceptance, X041k EDI meter) | LUFS only offline in wing-render (heap-growing) | `loudness::{LoudnessMeter, TruePeakMeter, CorrelationMeter, k_weighting}` (RT-safe) |
| RMS / peak detectors, key-filter biquads, oversampling (X032, X034, X039, X041l) | present (X001 fork) | unchanged |

Deliberately **not** moved into x32-dsp (model code, belongs to the named task): the X32 gate/comp static laws and
time-constant tapers (X032/X034; Wing's `static_gain_db` is the WING `xseries` law, re-derive for X32), Wing's
`wingcoef` table-tweaked f32 ports (X033 replaces them with X32-Edit's own code, X007), GEQ/TruEQ interaction
solver (X041a), the reverb engine `ReverbCore` and presets (X041b), delay/mod/pitch/amp/comp models (X041d-l),
X32 meter laws and RTA bands (X039).

## 2. Inventory

Forked = from wing-simulator @ `957b406` (source noted in each module doc). Bench numbers: M1-class Apple
silicon, `cargo bench -p x32-dsp`, 64-sample block at 48 kHz unless noted (indicative; regenerate with
`make bench`).

### 2.1 From the X001 fork (wing-dsp, unchanged by X030)

| Module | Items | Notes |
|---|---|---|
| `biquad` | `Coeffs` (RBJ LP/HP/BP/notch/AP/peak/shelves, 1st-order LP/HP/AP), `butterworth` (1-8), `linkwitz_riley` (2/4/6/8), `Biquad`, `BiquadF64`, `SmoothedBiquad`, `Cascade`, `Sections` | bilinear, pre-warped at f0; f64 design |
| `bank` | `BiquadBank` (N ch x M stages SoA) | strip EQs (X033), GEQ (X041a), RTA bands (X039) |
| `svf` | `Svf` (TPT) | modulated filters: FILT (X041f), PHAS-adjacent, key filters |
| `detector` | `PeakDetector`, `EnvelopeFollower` (peak/MS, program-dependent release), `RmsWindow` | X032/X034/X039 |
| `delay` | `DelayLine` (int/linear/Lagrange-3/Thiran AP reads), `AllpassReader` | everything delay-based |
| `oversample` | `Oversampler2x/4x` (halfband polyphase, documented latency) | X041l, X041j, X041k |
| `smooth` | `OnePoleSmoother`, `LinearRamp`, `one_pole_coeff` | X03A, every block |
| `gain`, `simd`, `denormal` | dB/lin (exact/fast), fader table, NEON dots, FTZ guard | |

### 2.2 Added by X030

| Module / item | What | Source | Bench (64 smp) |
|---|---|---|---|
| `design::peak_orfanidis` | Orfanidis 1997 PEQ, Nyquist gain = analog; exact inverse boost/cut; same Q as `Coeffs::peak` | new f64 impl. (Wing `wingcoef::peq` = same family) | 19 ns/design |
| `design::lowpass_matched`, `lowpass1_matched` | Massberg 2011 analog-matched LP 2nd/1st order | Wing `wingcoef::lp12`/`lp6` -> f64 | 30 ns/design |
| `design::bessel` + `BesselNorm` | Bessel LP/HP 1-8, poles by Durand-Kerner (fixed arrays) | new | 32 us/design (control rate only) |
| `design::shelf1`, `tilt` | `g0 (1+s/wz)/(1+s/wp)`, per-corner prewarp; 0 dB-pivot tilt | Wing `fx_amp.rs` `Fo` | - |
| `design::allpass_of`, `LrCrossover`, `BandSplitter` | LR4/LR8 2-way and 2-6-band splits, all-pass compensated (flat sum, tested < 0.02 dB) | Wing `fx_eqdyn/combinator.rs` | LR8 split 0.40 us; 5-band LR8 1.8 us |
| `lfo::Lfo`, `wave::*` | f64 phase LFO (exact long-term rate), sine/tri/skew/saws/square/ramp/tri-sine morph | Wing `fx_mod.rs` | 0.19 us (sine) |
| `lfo::Rng`, `Drift`, `SampleHold` | xorshift32, smoothed random wander, per-cycle S&H | Wing `fx_delay.rs` | drift 0.12 us |
| `detector::AhrEnvelope` | attack/hold/release follower | Wing `fx_mod.rs` | 32 ns |
| `smooth::SlewGlide` | f64 one-pole, asymmetric tau, rate limit | Wing `fx_delay.rs` `Glide` | 0.24 us |
| `delay::CrossfadeTap`, `Interp` | read head that cross-fades on delay change | Wing `fx_delay.rs` `XfadeHead`, `fx_reverb/core.rs` `XfadeTap` | 0.32 us (while fading) |
| `delay::FixedDelay<N>` | inline power-of-two delay | Wing `fx_enhance.rs` `Lat` | 58 ns |
| `diffuse::SchroederAllpass` | allpass on own line, int or fractional (modulated) delay | Wing `fx_delay.rs` `Allpass` | 0.14 us |
| `diffuse::DampedComb` | feedback comb + one-pole LP in loop | new | 0.24 us |
| `diffuse::hadamard`, `householder`, `sign`, `t60_gain`, `flush` | FDN mixing / injection vectors / decay gains | Wing `fx_reverb/core.rs` | 16-line lanes+WHT 0.20 us; Householder16 20 ns |
| `bank::LaneBiquads<N>` | N independent inline SoA biquads | Wing `fx_reverb/core.rs` | (in FDN bench) |
| `pitch::GrainVoice`, `ShiftCfg`, `Shifter`, `search_jump`, `grain_step`, `ratio` | dual-head correlated-splice shifter; sine shift tested < 1 cent | Wing `fx_pitch.rs` | 1.2 us (+7 st) |
| `shaper::soft_clip`, `ln_cosh`, `audio_taper` | Pade tanh, overflow-free ln cosh, log pot | Wing `fx_mod/fx_delay/fx_enhance/fx_amp` | 53 ns |
| `shaper::Adaa1`, `BiasedTanh` | 1st-order ADAA of any `f`/`F` pair; biased tanh (+ linear split) | Wing `fx_enhance.rs` | 0.40 us (tanh) |
| `shaper::Curve`, `Adaa2`, `RectAdaa` | asymmetric cubic clipper + exact ADAA2 (1 sample delay); rectifier ADAA | Wing `fx_amp.rs` | 0.34 us |
| `dynamics::soft_knee`, `compressor_gain_db`, `expander_gain_db`, `limiter_gain`, `isp_peak` | Giannoulis quadratic knee; ceiling-safe limiter law; Catmull-Rom ISP estimate | Wing `comp_opto.rs`, `fx_eqdyn/limiter.rs` | comp 36 ns, limiter 0.30 us |
| `dynamics::SlidingMax`, `MovingAverage` | O(1) sliding max (monotonic deque) and box mean (look-ahead limiter gain path, peak hold) | new | 0.24 us together |
| `loudness::LoudnessMeter`, `k_weighting` | BS.1770-4: momentary, short-term, max, integrated (gated, 0.01 LU histogram, exact energy sums), LRA (Tech 3342) | wing-render `loudness.rs`, made RT-safe | 0.41 us stereo; I+LRA readout 26 us (control rate) |
| `loudness::TruePeakMeter` | 4x polyphase, 128-tap Kaiser; within -0.4..+0.2 dB up to 18 kHz | new | 2.3 us stereo |
| `loudness::CorrelationMeter` | one-pole averaged phase correlation | new | 0.17 us |

## 3. Which task uses what

| Task | Primitives |
|---|---|
| X031 preamp / low cut / delay | `butterworth` 2/3/4 (or `bessel`/`lowpass_matched` if X007 says so), `BiquadF64` (20 Hz HPF precision), `DelayLine` + `CrossfadeTap` (0.3-500 ms delay changes), `OnePoleSmoother` |
| X032 gate | `EnvelopeFollower`/`PeakDetector`, key filter `Coeffs` (LC6/LC12/HC6/HC12/BP), `expander_gain_db` (EXP2/3/4 shape, until X007 gives the X32 law), hold counter pattern of `AhrEnvelope` |
| X033 EQ | `Coeffs::peak` vs `peak_orfanidis`, shelves, `lowpass_matched` (HCut), `butterworth`/`linkwitz_riley`/`bessel` (BU/LR/BS types), `BiquadBank` or `SmoothedBiquad`, VEQ fit (to add) |
| X034 dynamics | `EnvelopeFollower` (PEAK/RMS, program-dependent auto release), `RmsWindow`, `soft_knee`/`compressor_gain_db` (knee 0-5 mapping from X007), key filters |
| X035/X036/X037 strips | `gain` tables, smoothers, `LaneBiquads`/`BiquadBank` |
| X039 metering / RTA | `PeakDetector`, `RmsWindow`, `BiquadBank` (100 RTA bands), `TruePeakMeter` optional |
| X03B automixer | `EnvelopeFollower`, smoothers |
| X041a GEQ/TEQ | `BiquadBank` / `Cascade` of `Coeffs::peak` (or `peak_orfanidis` for the 16k/20k bands), `peak_analog_db` for TruEQ interaction maths |
| X041b 480L-style reverbs | `DelayLine` (Lagrange reads), `SchroederAllpass`, `hadamard`/`householder`, `sign`, `t60_gain`, `LaneBiquads` (2-band decay), `Lfo` + `Drift` (tank modulation), `CrossfadeTap` (echo/reflection time changes), `Svf`/`Coeffs` LO/HI CUT |
| X041c VREV/VRM/GATE/RVRS | as X041b + `DampedComb`, `Rng` (noise), `shaper` (VREV Vintage transformer), `FixedDelay` |
| X041d DLY/3TAP/4TAP | `DelayLine`, `CrossfadeTap`, feedback `Coeffs`/`Svf` filters, `soft_clip` (feedback safety), `SchroederAllpass` (diffusion if needed) |
| X041e CRS/FLNG/PHAS/DIMC | `Lfo` + `wave::tri_sine`/`skew`, `DelayLine` Lagrange reads, `Coeffs::allpass1` (phaser stages), `AhrEnvelope`, `soft_clip` (BBD), `SlewGlide` (delay glides) |
| X041f FILT/ROTA/PAN/SUB/PIT/PIT2 | `Svf`, `Lfo`/`wave`/`SampleHold`, `AhrEnvelope`, `LrCrossover` (ROTA 800 Hz split), `SlewGlide` (rotor inertia), `DelayLine` (Doppler), `GrainVoice` (PIT/PIT2), `butterworth` (SUB band-limit) |
| X041g combos | composes X041d/e engines + small FDN (`diffuse`, `LaneBiquads`) |
| X041h DES/WAVD/LIM/CMB | `EnvelopeFollower`, `soft_knee`, `limiter_gain`, `SlidingMax` + `MovingAverage` (look-ahead), `FixedDelay`/`DelayLine` (look-ahead path), `TruePeakMeter` (LIM acceptance test: true peak within 0.1 dB), `BandSplitter` (CMB 5 bands, 12/48 dB slopes: LR4/LR8; the "12" slope needs an LR2 variant, see follow-ups), `isp_peak` |
| X041i Pultec | `shelf1`, `Coeffs`, `shaper` (transformer saturation), `Oversampler2x` |
| X041j FAC/LEC/ULC | `EnvelopeFollower`, `soft_knee`, `BiasedTanh`/`Adaa1` (tube/FET stages), `Oversampler2x`, `SlewGlide` |
| X041k ENH/EXC/IMG/EDI/SON | `BandSplitter`/`LrCrossover` (SON 3-band), `FixedDelay` (SON band delays, latency alignment), `BiasedTanh`/`Adaa1` (EXC Timbre odd/even), `shelf1`/`tilt`, `CorrelationMeter` (EDI meter) |
| X041l AMP/DRV | `Oversampler4x`, `Curve` + `Adaa2`, `RectAdaa` (sag), `BiasedTanh` (DRV even/odd), `audio_taper`, `shelf1` |
| X050 render report, X056 engineer tools, X062 fidelity | `LoudnessMeter` (M/S/I/LRA), `TruePeakMeter`, `CorrelationMeter` |

## 4. Verification (how the claims above are tested)

- Filter designs: exact gain at f0, analog-matched Nyquist gain, boost/cut inversion (`peak_orfanidis`); DC/f0/
  Nyquist vs analog (`lowpass_matched`); Bessel order-2/4 phase-normalised poles equal Wing's BS12/BS24 constants,
  -3 dB normalisation for orders 1-8 LP and HP, DC group delay for delay normalisation; LR splits sum flat.
- Loudness: BS.1770 coefficient table at 48 kHz; EBU Tech 3341 cases 1, 3, 5-like at 44.1/48 kHz (+-0.1 LU);
  Tech 3342 LRA cases 1/2 (+-1 LU); true peak within -0.4..+0.2 dB for sines up to 18 kHz at 8 phases.
- Pitch: shifted sine frequency within 1 cent for +7/-5/+12/-12 semitones, constant amplitude; unison = pure delay.
- ADAA: alias components (folded harmonics of a 4.567 kHz sine at drive 6) at least 6 dB (ADAA1 tanh) / 10 dB
  (ADAA2 cubic) below naive; antiderivatives checked numerically.
- Dynamics helpers: knee continuity, ratio/range laws, limiter ceiling never exceeded, sliding max / mean vs brute
  force.
- Modulation / delay helpers: LFO phase exact after 10 min, waveform ranges, RNG moments, drift bound, crossfade
  tap step bound, Schroeder allpass energy preservation, comb T60.

## 5. Open items / follow-ups

1. ~~VEQ prototype~~: done in X033 (`design::proto::vintage_peak`, `AnalogSection`, `Discretisation`).
2. ~~LR2 (12 dB/oct) split~~: done in X041h (`LrCrossover`/`BandSplitter` order 2: first-order Butterworth squared,
   HP polarity inverted, first-order all-pass compensation; flat sum tested). Used by CMB `Slope 12`.
3. `bessel` with `BesselNorm::Db3` costs ~32 us per design (Durand-Kerner + bisection): fine at control rate; if a
   per-block automation path ever needs it, tabulate the normalised poles for orders 1-8.
4. `TruePeakMeter` runs 128 MACs per channel-sample (2.3 us per stereo 64-sample block); vectorise with
   `simd::dot_acc8` if X056 meters many busses.
