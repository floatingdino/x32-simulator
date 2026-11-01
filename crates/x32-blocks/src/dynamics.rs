//! X32 channel / bus / main / matrix **dynamics** block (`/{ch,bus,main/st,main/m,mtx}/xx/dyn`): compressor
//! (`COMP`) and downward expander (`EXP`), PEAK/RMS detector, LIN/LOG envelope, threshold, the 12-value ratio
//! list, knee 0..5, make-up gain, attack/hold/release, auto time, mix, key filter (`dyn/filter`), external key
//! (`keysrc`, ch and bus only) and the pre/post-EQ position (`pos`, consumed by the strip assembly X035).
//!
//! Forked from wing-simulator wing-blocks `dynamics.rs` @ 957b406 (WING `xseries_comp` / `xseries_exp`, the
//! X32 algorithm carried into the WING; docs/research/models.md §4). Changes for the X32: the 12-value ratio
//! table, the X32 parameter set and ranges (schema `data/schema/x32.json`), the static law exactly as
//! X32-Edit draws it (`Cdyngraph::setDynDiag`, X007), the X32 key filter family (shared with the gate: LC6,
//! LC12, HC6, HC12, band-pass Q 1/2/3/5/10, X007 `keyfilter.json`), `on` with a click-free crossfade, no WING
//! threshold truncation, no WING `dynxo` crossover.
//!
//! Topology (feed-forward, log domain):
//! ```text
//! key (SELF = input, or external buffers from keysrc) -> key filter (if filter on)  [-> key listen]
//!   -> detector (PEAK: |k| instant attack, one-pole release; RMS: one-pole mean of k^2)
//!   -> level dB -> stereo link (max of channel levels) -> static curve (X32-Edit law, quadratic knee)
//!   -> attack / hold / release in dB (LOG: one-pole tau = att/rel; LIN: constant dB rate)
//!   -> optional AUTO slow stage -> gain g
//! out = x * ((1 - w) + w * makeup * g),   w = on_ramp * mix
//! ```
//!
//! # Static law (exact, X007 `reference-curves.md` §0/§4, `tools/curve-extract/x32proto.py::dyn_out`)
//! In 6.0206 dB "bits": `u = s * (thr/6 - in/6.0206)` with `s = +1` (COMP) / `-1` (EXP); the mixed constants
//! put the effective threshold at `thr * 1.0034` [I: X32-Edit; to verify on hardware]. Knee `K` (0..5) is a
//! quadratic knee `1.2 K` bits ([`KNEE_DB_PER_STEP`] `* K` dB) wide centred on the threshold:
//! `v = u` for `u < -0.6K`, `v = 0.5 (c u^2 + u - 0.3K)` with `c = -1/(1.2K)` inside, `v = 0` for
//! `u >= 0.6K`; `out = in - v * k * 6.0206` with `k = 1/ratio - 1` (COMP) or `1 - ratio` (EXP). EXP has no
//! range parameter; a numerical floor of [`EXP_MAX_RANGE_DB`] is applied to the gain. `env`/`det` do not
//! change the static curve.
//!
//! # Time constants ([I] = WING-Edit constants (T03C), not yet measured on an X32: X062)
//! - Detector: RMS one-pole tau 20 ms (COMP) / 2 ms (EXP); PEAK = instant attack, release tau 4.55 ms on |k|
//!   (WING's PEAK constant; WING models it as a symmetric average, here a peak follower so `PEAK` reads sine
//!   peaks, not the rectified mean) [I].
//! - LOG: one-pole with tau = attack / release (attack >= 0.5 ms). LIN: constant [`LIN_DB_PER_TIME`] dB per
//!   attack/release time [I].
//! - Hold: GR held for `hold` after the last attack-direction sample (0.02..2000 ms).
//! - AUTO: programme-dependent dual release (WING constants, topology [I]); see [`AUTO_CHARGE_TAU_S`].
//! - Make-up applies to the wet (compressed) path only, as on the WING [I].
//!
//! # Real time
//! No allocation anywhere (fixed-size state). [`Dynamics::set_param`] only stores; [`Dynamics::commit`] /
//! [`Dynamics::set_params`] recompute coefficients (a few `exp`/`tan`, block rate); `process*` is allocation-,
//! lock- and syscall-free. [`DynBlock`] is the engine's `StripBlock` for the `Dyn` slot (mono strips and the
//! stereo main LR); it publishes the GR meter as `GAIN_REDUCTION_DB` telemetry.

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::gain::{db_to_lin, db_to_lin_fast, lin_to_db_fast};
use x32_dsp::smooth::{one_pole_coeff, LinearRamp};
use x32_engine::params::telemetry_kind;
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::{ProcessCtx, TelemetryWriter};

/// Maximum channels per instance (mono strip, or stereo main LR / linked pair).
pub const MAX_CHANNELS: usize = 2;
/// The X32 `ratio` enum (schema order; index = OSC int). For EXP it is the expansion ratio 1:R.
pub const RATIOS: [f32; 12] = [
    1.1, 1.3, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0, 10.0, 20.0, 100.0,
];
/// Knee width in dB per `knee` step: 1.2 bits x 6.0206 dB.
pub const KNEE_DB_PER_STEP: f32 = 1.2 * DB_PER_BIT;
/// COMP RMS detector time constant [I].
pub const RMS_TAU_S: f64 = 0.020;
/// EXP RMS detector time constant [I].
pub const EXP_RMS_TAU_S: f64 = 0.002;
/// PEAK detector release time constant on |k| (instant attack) [I].
pub const PEAK_TAU_S: f64 = 0.004_553_7;
/// `env = LIN`: attack and release move at a constant 16.64 bits (= this many dB) per att/rel time [I].
pub const LIN_DB_PER_TIME: f32 = 100.183;
/// AUTO slow-stage charge time constant (RMS) [I].
pub const AUTO_CHARGE_TAU_S: f64 = 0.0603;
/// AUTO slow-stage charge time constant (PEAK) [I].
pub const AUTO_PEAK_CHARGE_TAU_S: f64 = 1.0 / 1.197;
/// AUTO fast release [I].
pub const AUTO_FAST_REL_S: f64 = 1.0 / 21.24;
/// AUTO PEAK fast attack [I].
pub const AUTO_PEAK_ATT_S: f64 = 0.0054;
/// AUTO slow release = `release * AUTO_SLOW_FACTOR`, clamped to `AUTO_SLOW_MIN_S..=AUTO_SLOW_MAX_S` (PEAK
/// uses `AUTO_SLOW_MAX_S`) [I].
pub const AUTO_SLOW_FACTOR: f64 = 4.0;
/// See [`AUTO_SLOW_FACTOR`].
pub const AUTO_SLOW_MIN_S: f64 = 0.3;
/// See [`AUTO_SLOW_FACTOR`].
pub const AUTO_SLOW_MAX_S: f64 = 6.05;
/// Numerical floor of the expander's gain (the X32 EXP has no range parameter).
pub const EXP_MAX_RANGE_DB: f32 = 144.0;
/// Minimum attack time used by the envelope (attack 0 ms = 0.5 ms one-pole) [I].
pub const MIN_ATTACK_S: f64 = 0.0005;
/// De-zipper ramp for `on`, `mix` and `mgain` changes.
pub const PARAM_RAMP_S: f64 = 0.005;

/// 20 log10(2) as the console uses it.
const DB_PER_BIT: f32 = 6.0206;
/// 1 / 6.0206.
const BIT_PER_DB: f32 = 1.0 / DB_PER_BIT;

/// `mode`: compressor or downward expander.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynMode {
    Comp,
    Exp,
}

/// `det`: PEAK / RMS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detector {
    Peak,
    Rms,
}

/// `env`: LIN = constant dB rate, LOG = exponential in dB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Envelope {
    Lin,
    Log,
}

/// `pos`: dynamics before (PRE) or after (POST) the EQ. Read by the strip assembly (X035).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Pre,
    Post,
}

/// `dyn/filter/type` (and `gate/filter/type`): schema order, index = OSC int.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFilterType {
    /// 1st-order high-pass ("low cut").
    Lc6,
    /// 2nd-order Butterworth high-pass.
    Lc12,
    /// 1st-order low-pass ("high cut").
    Hc6,
    /// 2nd-order Butterworth low-pass.
    Hc12,
    /// Band-pass, 0 dB peak, Q 1.
    Bp1,
    /// Band-pass Q 2.
    Bp2,
    /// Band-pass Q 3.
    Bp3,
    /// Band-pass Q 5.
    Bp5,
    /// Band-pass Q 10.
    Bp10,
}

impl KeyFilterType {
    /// All types in schema order.
    pub const ALL: [Self; 9] = [
        Self::Lc6,
        Self::Lc12,
        Self::Hc6,
        Self::Hc12,
        Self::Bp1,
        Self::Bp2,
        Self::Bp3,
        Self::Bp5,
        Self::Bp10,
    ];

    /// From the schema index (clamped).
    pub fn from_index(i: usize) -> Self {
        Self::ALL[i.min(Self::ALL.len() - 1)]
    }

    /// The schema / scene token (`LC6`, ..., `10.0`).
    pub fn token(self) -> &'static str {
        [
            "LC6", "LC12", "HC6", "HC12", "1.0", "2.0", "3.0", "5.0", "10.0",
        ][self as usize]
    }

    /// Band-pass Q, if a band-pass type.
    pub fn bp_q(self) -> Option<f64> {
        match self {
            Self::Bp1 => Some(1.0),
            Self::Bp2 => Some(2.0),
            Self::Bp3 => Some(3.0),
            Self::Bp5 => Some(5.0),
            Self::Bp10 => Some(10.0),
            _ => None,
        }
    }
}

/// Key (side-chain) filter coefficients: analog prototype, bilinear transform prewarped at `f`
/// (`K = tan(pi f / fs)`), exactly X32-Edit's `CenvCurve::setCoeffs` family (X007) at the given `fs`.
/// First-order types return `b2 = a2 = 0`.
pub fn key_filter_coeffs(kind: KeyFilterType, f_hz: f64, fs: f64) -> Coeffs {
    let f = f_hz.clamp(1.0, fs * 0.49);
    let k = (core::f64::consts::PI * f / fs).tan();
    // 1st order: (n1 s + n0) / (s + 1), s -> (1/K)(1 - z^-1)/(1 + z^-1)
    let sec1 = |n1: f64, n0: f64| {
        let d0 = 1.0 + k;
        Coeffs::from_raw(n1 + n0 * k, n0 * k - n1, 0.0, d0, k - 1.0, 0.0)
    };
    // 2nd order: (a s^2 + b s + c) / (s^2 + s/q + 1)
    let sec2 = |num: (f64, f64, f64), q: f64| {
        let p = |a: f64, b: f64, c: f64| {
            (
                a + b * k + c * k * k,
                2.0 * (c * k * k - a),
                a - b * k + c * k * k,
            )
        };
        let (n0, n1, n2) = p(num.0, num.1, num.2);
        let (d0, d1, d2) = p(1.0, 1.0 / q, 1.0);
        Coeffs::from_raw(n0, n1, n2, d0, d1, d2)
    };
    const BW: f64 = core::f64::consts::FRAC_1_SQRT_2;
    match kind {
        KeyFilterType::Lc6 => sec1(1.0, 0.0),
        KeyFilterType::Hc6 => sec1(0.0, 1.0),
        KeyFilterType::Lc12 => sec2((1.0, 0.0, 0.0), BW),
        KeyFilterType::Hc12 => sec2((0.0, 0.0, 1.0), BW),
        bp => {
            let q = bp.bp_q().unwrap_or(1.0);
            sec2((0.0, 1.0 / q, 0.0), q)
        }
    }
}

/// `dyn/filter {on type f}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyFilterParams {
    pub on: bool,
    pub kind: KeyFilterType,
    /// 20..20000 Hz.
    pub freq_hz: f32,
}

impl Default for KeyFilterParams {
    /// Console default `OFF 3.0 990.9`.
    fn default() -> Self {
        Self {
            on: false,
            kind: KeyFilterType::Bp3,
            freq_hz: 990.9,
        }
    }
}

/// Per-channel key filter (f64 state: low corner frequencies stay accurate at 48 kHz).
/// Shared shape with the gate's key filter (X032): dedupe follow-up once both are on `main`.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyFilter {
    on: bool,
    bq: [BiquadF64; MAX_CHANNELS],
}

impl KeyFilter {
    /// Configure (keeps state unless the filter is switched on).
    pub fn set(&mut self, p: &KeyFilterParams, fs: f64) {
        if p.on && !self.on {
            self.reset();
        }
        self.on = p.on;
        let c = key_filter_coeffs(p.kind, p.freq_hz as f64, fs);
        for b in &mut self.bq {
            b.set_coeffs(c);
        }
    }

    /// Whether filtering is active.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Filter one sample of channel `ch`.
    #[inline(always)]
    pub fn tick(&mut self, ch: usize, x: f32) -> f32 {
        if self.on {
            self.bq[ch].tick(x as f64) as f32
        } else {
            x
        }
    }

    pub fn reset(&mut self) {
        for b in &mut self.bq {
            b.reset();
        }
    }

    pub fn flush_denormals(&mut self) {
        for b in &mut self.bq {
            b.flush_denormals();
        }
    }
}

/// Typed parameters (field order = the fw 4 `.scn` line `on mode det env thr ratio knee mgain attack hold
/// release pos [keysrc] mix auto`, + `filter`, + `link`). Values are clamped by [`Dynamics::set_params`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynParams {
    pub on: bool,
    pub mode: DynMode,
    pub det: Detector,
    pub env: Envelope,
    /// -60..0 dB.
    pub thr_db: f32,
    /// One of [`RATIOS`] (any value in 1..=100 is accepted).
    pub ratio: f32,
    /// 0..5 (width = `knee * KNEE_DB_PER_STEP` dB).
    pub knee: f32,
    /// Make-up gain 0..24 dB.
    pub mgain_db: f32,
    /// 0..120 ms.
    pub attack_ms: f32,
    /// 0.02..2000 ms.
    pub hold_ms: f32,
    /// 5..4000 ms.
    pub release_ms: f32,
    /// Pre-/post-EQ (strip assembly).
    pub pos: Position,
    /// 0 = SELF, 1..=64 external source (`In01-32, Aux1-6, USB L/R, Fx1L..Fx4R, Bus01-16`); routed by the
    /// engine, which passes the key buffers to [`Dynamics::process`].
    pub keysrc: u8,
    /// 0..100 %.
    pub mix_pct: f32,
    /// Programme-dependent attack/release.
    pub auto: bool,
    pub filter: KeyFilterParams,
    /// Stereo link: one gain for both channels from the max channel level (main LR, linked pairs).
    pub link: bool,
}

impl Default for DynParams {
    /// Console init: `OFF COMP RMS LOG 0.0 3.0 1 0.00 10 10.0 151 POST 0 100 OFF`, filter `OFF 3.0 990.9`.
    fn default() -> Self {
        Self {
            on: false,
            mode: DynMode::Comp,
            det: Detector::Rms,
            env: Envelope::Log,
            thr_db: 0.0,
            ratio: 3.0,
            knee: 1.0,
            mgain_db: 0.0,
            attack_ms: 10.0,
            hold_ms: 10.0,
            release_ms: 151.0,
            pos: Position::Post,
            keysrc: 0,
            mix_pct: 100.0,
            auto: false,
            filter: KeyFilterParams::default(),
            link: true,
        }
    }
}

impl DynParams {
    /// Knee width in dB.
    pub fn knee_db(&self) -> f32 {
        self.knee * KNEE_DB_PER_STEP
    }

    /// Index of the [`RATIOS`] entry nearest to `ratio`.
    pub fn ratio_index(&self) -> usize {
        let mut best = 0;
        for (i, r) in RATIOS.iter().enumerate() {
            if (r - self.ratio).abs() < (RATIOS[best] - self.ratio).abs() {
                best = i;
            }
        }
        best
    }

    fn clamped(&self) -> Self {
        Self {
            thr_db: self.thr_db.clamp(-60.0, 0.0),
            ratio: self.ratio.clamp(1.0, 100.0),
            knee: self.knee.clamp(0.0, 5.0),
            mgain_db: self.mgain_db.clamp(0.0, 24.0),
            attack_ms: self.attack_ms.clamp(0.0, 120.0),
            hold_ms: self.hold_ms.clamp(0.02, 2000.0),
            release_ms: self.release_ms.clamp(5.0, 4000.0),
            keysrc: self.keysrc.min(64),
            mix_pct: self.mix_pct.clamp(0.0, 100.0),
            filter: KeyFilterParams {
                freq_hz: self.filter.freq_hz.clamp(20.0, 20_000.0),
                ..self.filter
            },
            ..*self
        }
    }
}

/// Parameter numbers for [`Dynamics::set_param`] (engineering values; enums = schema index as f32,
/// booleans `>= 0.5` = on). The order follows the `.scn` field order.
pub mod param {
    pub const ON: u16 = 0;
    /// 0 COMP, 1 EXP.
    pub const MODE: u16 = 1;
    /// 0 PEAK, 1 RMS.
    pub const DET: u16 = 2;
    /// 0 LIN, 1 LOG.
    pub const ENV: u16 = 3;
    /// dB.
    pub const THR: u16 = 4;
    /// Index into [`super::RATIOS`].
    pub const RATIO: u16 = 5;
    /// 0..5.
    pub const KNEE: u16 = 6;
    /// dB.
    pub const MGAIN: u16 = 7;
    /// ms.
    pub const ATTACK: u16 = 8;
    /// ms.
    pub const HOLD: u16 = 9;
    /// ms.
    pub const RELEASE: u16 = 10;
    /// 0 PRE, 1 POST.
    pub const POS: u16 = 11;
    /// 0..64.
    pub const KEYSRC: u16 = 12;
    /// %.
    pub const MIX: u16 = 13;
    pub const AUTO: u16 = 14;
    pub const FILTER_ON: u16 = 15;
    /// Index into [`super::KeyFilterType::ALL`].
    pub const FILTER_TYPE: u16 = 16;
    /// Hz.
    pub const FILTER_F: u16 = 17;
    /// Stereo link (set by the strip assembly for main LR / linked pairs).
    pub const LINK: u16 = 18;
}

/// Static output level (dB) for input level `x_db`: X32-Edit's `setDynDiag` law, exactly (see module doc).
/// No EXP floor (the oracle has none); [`static_gain_db`] is what the block applies.
#[inline]
pub fn static_out_db(mode: DynMode, thr_db: f32, ratio: f32, knee: f32, x_db: f32) -> f32 {
    x_db + static_law_gain(mode, thr_db, ratio, knee, x_db)
}

/// Static gain (dB, <= 0) applied for a detected level `level_db`, with the EXP floor
/// [`EXP_MAX_RANGE_DB`].
#[inline]
pub fn static_gain_db(mode: DynMode, thr_db: f32, ratio: f32, knee: f32, level_db: f32) -> f32 {
    static_law_gain(mode, thr_db, ratio, knee, level_db).max(-EXP_MAX_RANGE_DB)
}

#[inline(always)]
fn static_law_gain(mode: DynMode, thr_db: f32, ratio: f32, knee: f32, x_db: f32) -> f32 {
    let (u, k) = match mode {
        DynMode::Comp => (thr_db / 6.0 - x_db * BIT_PER_DB, 1.0 / ratio - 1.0),
        DynMode::Exp => (x_db * BIT_PER_DB - thr_db / 6.0, 1.0 - ratio),
    };
    let half = 0.6 * knee;
    let v = if u >= half {
        0.0
    } else if u < -half {
        u
    } else {
        let c = if knee > 0.1 { -1.0 / (1.2 * knee) } else { 1.0 };
        0.5 * (u * u * c + u - 0.3 * knee)
    };
    -v * k * DB_PER_BIT
}

#[derive(Clone, Copy, Debug, Default)]
struct ChanState {
    /// Detector state (mean square for RMS, peak-follower |k| for PEAK).
    det: f32,
    /// Smoothed control value in "attack-positive" dB (comp: GR, exp: -GR).
    fast: f32,
    /// AUTO slow stage.
    slow: f32,
    hold_left: u32,
    /// Current gain reduction (dB, >= 0).
    gr_db: f32,
    /// Detected key level (dB).
    level_db: f32,
}

/// X32 dynamics instance (mono, or stereo with optional link).
pub struct Dynamics {
    fs: f64,
    channels: usize,
    p: DynParams,
    pending: DynParams,
    dirty: bool,
    // derived
    sign: f32,
    att_c: f32,
    rel_c: f32,
    lin_att: f32,
    lin_rel: f32,
    hold_samples: u32,
    auto_charge_c: f32,
    auto_slow_c: f32,
    det_c: f32,
    // state
    st: [ChanState; MAX_CHANNELS],
    key_filt: KeyFilter,
    active: LinearRamp,
    mix: LinearRamp,
    makeup: LinearRamp,
    block_gr_db: f32,
}

impl Dynamics {
    /// New instance at 48 kHz, mono; call [`Dynamics::prepare`] for another rate / channel count.
    pub fn new(params: DynParams) -> Self {
        let mut d = Self {
            fs: 48_000.0,
            channels: 1,
            p: params,
            pending: params,
            dirty: false,
            sign: 1.0,
            att_c: 0.0,
            rel_c: 0.0,
            lin_att: 0.0,
            lin_rel: 0.0,
            hold_samples: 0,
            auto_charge_c: 0.0,
            auto_slow_c: 0.0,
            det_c: 0.0,
            st: [ChanState::default(); MAX_CHANNELS],
            key_filt: KeyFilter::default(),
            active: LinearRamp::new(0.0, 0),
            mix: LinearRamp::new(1.0, 0),
            makeup: LinearRamp::new(1.0, 0),
            block_gr_db: 0.0,
        };
        d.prepare(48_000.0, 1);
        d
    }

    /// Set sample rate and channel count (1..=[`MAX_CHANNELS`]); resets state. Never allocates.
    pub fn prepare(&mut self, fs: f64, channels: usize) {
        self.fs = fs;
        self.channels = channels.clamp(1, MAX_CHANNELS);
        let ramp = (PARAM_RAMP_S * fs).round() as u32;
        self.active.set_ramp_len(ramp);
        self.mix.set_ramp_len(ramp);
        self.makeup.set_ramp_len(ramp);
        let p = self.p;
        self.set_params(&p);
        self.reset();
    }

    /// Sample rate.
    pub fn sample_rate(&self) -> f64 {
        self.fs
    }

    /// Update all parameters at once (block rate; values are clamped). Also becomes the base for later
    /// [`Dynamics::set_param`] calls.
    pub fn set_params(&mut self, params: &DynParams) {
        let p = params.clamped();
        let fs = self.fs;
        self.sign = match p.mode {
            DynMode::Comp => 1.0,
            DynMode::Exp => -1.0,
        };
        let rms = p.det == Detector::Rms;
        let mut att_s = (p.attack_ms as f64 * 1e-3).max(MIN_ATTACK_S);
        let mut rel_s = p.release_ms as f64 * 1e-3;
        let mut charge_s = AUTO_CHARGE_TAU_S;
        let mut slow_s = (rel_s * AUTO_SLOW_FACTOR).clamp(AUTO_SLOW_MIN_S, AUTO_SLOW_MAX_S);
        if p.auto {
            rel_s = AUTO_FAST_REL_S;
            if rms {
                att_s = 0.0;
            } else {
                att_s = AUTO_PEAK_ATT_S;
                charge_s = AUTO_PEAK_CHARGE_TAU_S;
                slow_s = AUTO_SLOW_MAX_S;
            }
        }
        self.att_c = one_pole_coeff(att_s, fs) as f32;
        self.rel_c = one_pole_coeff(rel_s, fs) as f32;
        let lin = |t: f64| {
            if t <= 0.0 {
                f32::INFINITY
            } else {
                (LIN_DB_PER_TIME as f64 / (t * fs)) as f32
            }
        };
        self.lin_att = lin(att_s);
        self.lin_rel = lin(rel_s);
        self.hold_samples = (p.hold_ms as f64 * 1e-3 * fs).round() as u32;
        self.auto_charge_c = one_pole_coeff(charge_s, fs) as f32;
        self.auto_slow_c = one_pole_coeff(slow_s, fs) as f32;
        let det_tau = match (p.det, p.mode) {
            (Detector::Peak, _) => PEAK_TAU_S,
            (Detector::Rms, DynMode::Comp) => RMS_TAU_S,
            (Detector::Rms, DynMode::Exp) => EXP_RMS_TAU_S,
        };
        self.det_c = one_pole_coeff(det_tau, fs) as f32;
        self.key_filt.set(&p.filter, fs);
        if p.on && !self.p.on {
            // Switched on: start from a clean envelope (state is not advanced while fully off).
            self.st = [ChanState::default(); MAX_CHANNELS];
            self.key_filt.reset();
        }
        if p.auto != self.p.auto {
            for s in &mut self.st {
                s.slow = s.fast;
            }
        }
        self.active.set_target(if p.on { 1.0 } else { 0.0 });
        self.mix.set_target(p.mix_pct * 0.01);
        self.makeup.set_target(db_to_lin(p.mgain_db));
        self.p = p;
        self.pending = p;
        self.dirty = false;
    }

    /// Current (clamped, committed) parameters.
    pub fn params(&self) -> &DynParams {
        &self.p
    }

    /// Set one parameter ([`param`]); takes effect at [`Dynamics::commit`]. RT-safe (stores only).
    pub fn set_param(&mut self, id: u16, v: f32) {
        let p = &mut self.pending;
        let on = v >= 0.5;
        let idx = v.max(0.0).round() as usize;
        match id {
            param::ON => p.on = on,
            param::MODE => p.mode = if on { DynMode::Exp } else { DynMode::Comp },
            param::DET => p.det = if on { Detector::Rms } else { Detector::Peak },
            param::ENV => p.env = if on { Envelope::Log } else { Envelope::Lin },
            param::THR => p.thr_db = v,
            param::RATIO => p.ratio = RATIOS[idx.min(RATIOS.len() - 1)],
            param::KNEE => p.knee = v,
            param::MGAIN => p.mgain_db = v,
            param::ATTACK => p.attack_ms = v,
            param::HOLD => p.hold_ms = v,
            param::RELEASE => p.release_ms = v,
            param::POS => p.pos = if on { Position::Post } else { Position::Pre },
            param::KEYSRC => p.keysrc = idx.min(64) as u8,
            param::MIX => p.mix_pct = v,
            param::AUTO => p.auto = on,
            param::FILTER_ON => p.filter.on = on,
            param::FILTER_TYPE => p.filter.kind = KeyFilterType::from_index(idx),
            param::FILTER_F => p.filter.freq_hz = v,
            param::LINK => p.link = on,
            _ => return,
        }
        self.dirty = true;
    }

    /// Apply the parameters stored by [`Dynamics::set_param`] since the last commit.
    pub fn commit(&mut self) {
        if self.dirty {
            let p = self.pending;
            self.set_params(&p);
        }
    }

    /// Pre/post-EQ position (for the strip assembly's slot order).
    pub fn position(&self) -> Position {
        self.p.pos
    }

    /// Key source (0 = SELF).
    pub fn key_source(&self) -> u8 {
        self.p.keysrc
    }

    /// Clear detector/envelope/filter state and jump parameter ramps to their targets.
    pub fn reset(&mut self) {
        self.st = [ChanState::default(); MAX_CHANNELS];
        self.key_filt.reset();
        self.active.reset(if self.p.on { 1.0 } else { 0.0 });
        self.mix.reset(self.p.mix_pct * 0.01);
        self.makeup.reset(db_to_lin(self.p.mgain_db));
        self.block_gr_db = 0.0;
    }

    /// Latency in samples (always 0: no look-ahead).
    pub fn latency(&self) -> usize {
        0
    }

    /// Current gain reduction in dB (>= 0, max over channels): the GR meter value
    /// (telemetry `GAIN_REDUCTION_DB`). 0 while the block is off.
    pub fn gain_reduction_db(&self) -> f32 {
        self.st[..self.channels]
            .iter()
            .fold(0.0f32, |g, s| g.max(s.gr_db))
    }

    /// Gain reduction of one channel in dB.
    pub fn channel_gain_reduction_db(&self, ch: usize) -> f32 {
        self.st[ch.min(MAX_CHANNELS - 1)].gr_db
    }

    /// Maximum gain reduction (dB) during the last `process` call (peak hold for meters).
    pub fn block_peak_gain_reduction_db(&self) -> f32 {
        self.block_gr_db
    }

    /// Detected key level in dB (max over channels), as the dynamics meter shows it against the threshold.
    pub fn key_level_db(&self) -> f32 {
        self.st[..self.channels]
            .iter()
            .fold(x32_dsp::gain::MIN_DB, |g, s| g.max(s.level_db))
    }

    /// Mono convenience wrapper around [`Dynamics::process`].
    pub fn process_mono(&mut self, buf: &mut [f32], key: Option<&[f32]>) {
        match key {
            Some(k) => self.process_listen(&mut [buf], Some(&[k]), None),
            None => self.process_listen(&mut [buf], None, None),
        }
    }

    /// Process `io` (one slice per channel, up to the prepared channel count) in place.
    ///
    /// `key`: external side-chain (`keysrc` != 0), one slice per channel or one mono slice used for every
    /// channel; `None` = SELF. Key samples beyond a key slice's length read as 0.
    pub fn process(&mut self, io: &mut [&mut [f32]], key: Option<&[&[f32]]>) {
        self.process_listen(io, key, None);
    }

    /// [`Dynamics::process`] plus key listen (key solo): the filtered key the detector sees is written to
    /// `listen` (one slice per channel; samples beyond a slice's length are dropped).
    pub fn process_listen(
        &mut self,
        io: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        let nch = io.len().min(self.channels);
        self.block_gr_db = 0.0;
        if nch == 0 {
            return;
        }
        let n = io[..nch].iter().map(|b| b.len()).min().unwrap_or(0);
        if !self.p.on && !self.active.is_ramping() {
            // Fully off: audio passes untouched, the meter reads no reduction.
            self.active.advance(n as u32);
            self.mix.advance(n as u32);
            self.makeup.advance(n as u32);
            for s in &mut self.st {
                s.gr_db = 0.0;
                s.level_db = x32_dsp::gain::MIN_DB;
            }
            return;
        }
        let key = key.filter(|k| !k.is_empty());
        let link = self.p.link && nch > 1;
        let rms = self.p.det == Detector::Rms;
        let c = self.det_c;
        let mut block_gr = 0.0f32;
        for i in 0..n {
            let mut lv = [0.0f32; MAX_CHANNELS];
            for (ch, l) in lv.iter_mut().enumerate().take(nch) {
                let k = match key {
                    Some(ks) => ks[ch.min(ks.len() - 1)].get(i).copied().unwrap_or(0.0),
                    None => io[ch][i],
                };
                let k = self.key_filt.tick(ch, k);
                if let Some(ls) = listen.as_deref_mut() {
                    if let Some(o) = ls.get_mut(ch).and_then(|s| s.get_mut(i)) {
                        *o = k;
                    }
                }
                let st = &mut self.st[ch];
                st.det = if rms {
                    let v = k * k;
                    v + (st.det - v) * c
                } else {
                    // peak follower: instant attack, exponential release
                    let v = k.abs();
                    v.max(st.det * c)
                };
                *l = st.det;
            }
            let w = self.active.tick() * self.mix.tick();
            let wm = w * self.makeup.tick();
            let dry = 1.0 - w;
            if link {
                let l = lv[..nch].iter().fold(0.0f32, |a, &b| a.max(b));
                let g = self.gain_step(0, l, rms);
                let (gr, lvl) = (self.st[0].gr_db, self.st[0].level_db);
                for s in &mut self.st[1..nch] {
                    s.gr_db = gr;
                    s.level_db = lvl;
                }
                block_gr = block_gr.max(gr);
                let m = dry + wm * g;
                for buf in io[..nch].iter_mut() {
                    buf[i] *= m;
                }
            } else {
                for (ch, buf) in io[..nch].iter_mut().enumerate() {
                    let g = self.gain_step(ch, lv[ch], rms);
                    block_gr = block_gr.max(self.st[ch].gr_db);
                    buf[i] *= dry + wm * g;
                }
            }
        }
        self.block_gr_db = block_gr;
        for st in self.st.iter_mut() {
            if st.det < 1e-30 {
                st.det = 0.0;
            }
        }
        self.key_filt.flush_denormals();
    }

    /// One sample of gain computer + ballistics for channel state `ch`; returns the linear gain.
    #[inline(always)]
    fn gain_step(&mut self, ch: usize, level: f32, rms: bool) -> f32 {
        let level_db = if rms {
            0.5 * lin_to_db_fast(level)
        } else {
            lin_to_db_fast(level)
        };
        let g = static_gain_db(
            self.p.mode,
            self.p.thr_db,
            self.p.ratio,
            self.p.knee,
            level_db,
        );
        // attack-positive domain: comp -> GR (= -g), exp -> g (= -GR)
        let target = -self.sign * g;
        let st = &mut self.st[ch];
        st.level_db = level_db;
        if target >= st.fast {
            st.fast = match self.p.env {
                Envelope::Log => target + (st.fast - target) * self.att_c,
                Envelope::Lin => (st.fast + self.lin_att).min(target),
            };
            st.hold_left = self.hold_samples;
        } else if st.hold_left > 0 {
            st.hold_left -= 1;
        } else {
            st.fast = match self.p.env {
                Envelope::Log => target + (st.fast - target) * self.rel_c,
                Envelope::Lin => (st.fast - self.lin_rel).max(target),
            };
        }
        let mut s = st.fast;
        if self.p.auto {
            let c = if st.fast > st.slow {
                self.auto_charge_c
            } else {
                self.auto_slow_c
            };
            st.slow = st.fast + (st.slow - st.fast) * c;
            s = s.max(st.slow);
        }
        let gain_db = -self.sign * s;
        st.gr_db = -gain_db;
        db_to_lin_fast(gain_db)
    }
}

/// The `Dyn` slot block of a strip: [`Dynamics`] behind the engine's [`StripBlock`] trait.
///
/// - Parameters: [`param`] numbers with engineering values; applied at `commit` (once per cycle).
/// - Stereo strips (main LR) are processed linked unless [`param::LINK`] is 0; linked channel pairs (X035)
///   set `LINK` and run one instance over both channels.
/// - Key source: `process` keys the strip itself. External keys (`keysrc` != 0) are fed by the strip
///   assembly through [`DynBlock::process_keyed`] (X035 + X032's key bank).
/// - Position: [`DynBlock::position`] tells X035 where to order the slot (it also sees [`param::POS`]).
/// - Telemetry: the block's peak GR (dB >= 0) of the last cycle, kind `GAIN_REDUCTION_DB`.
pub struct DynBlock {
    dynamics: Dynamics,
    channels: usize,
}

impl DynBlock {
    /// A block for a strip with `channels` (1 or 2) at `fs`.
    pub fn new(params: DynParams, fs: f64, channels: usize) -> Self {
        let mut dynamics = Dynamics::new(params);
        dynamics.prepare(fs, channels);
        Self {
            dynamics,
            channels: channels.clamp(1, MAX_CHANNELS),
        }
    }

    /// The wrapped processor.
    pub fn dynamics(&self) -> &Dynamics {
        &self.dynamics
    }

    /// Mutable access to the wrapped processor (typed parameter sets, control side).
    pub fn dynamics_mut(&mut self) -> &mut Dynamics {
        &mut self.dynamics
    }

    /// Pre/post-EQ position.
    pub fn position(&self) -> Position {
        self.dynamics.position()
    }

    /// Process with an external key (one slice per channel or one mono slice; `None` = self key).
    pub fn process_keyed(
        &mut self,
        ctx: &ProcessCtx,
        audio: &mut StripAudio<'_>,
        key: Option<&[&[f32]]>,
    ) {
        let fs = ctx.sample_rate as f64;
        if (fs - self.dynamics.sample_rate()).abs() > 0.5 && fs > 0.0 {
            // Rate change between cycles (control rebuilds normally re-create blocks): no allocation.
            self.dynamics.prepare(fs, self.channels);
        }
        match audio.split() {
            (l, Some(r)) => self.dynamics.process(&mut [l, r], key),
            (l, None) => self.dynamics.process(&mut [l], key),
        }
    }
}

impl StripBlock for DynBlock {
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        self.process_keyed(ctx, audio, None);
    }

    fn set_param(&mut self, param: u16, value: f32) {
        if value.is_finite() {
            self.dynamics.set_param(param, value);
        }
    }

    fn commit(&mut self) {
        self.dynamics.commit();
    }

    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        out.push(
            block,
            telemetry_kind::GAIN_REDUCTION_DB,
            self.dynamics.block_peak_gain_reduction_db(),
        );
    }

    fn latency(&self) -> usize {
        self.dynamics.latency()
    }

    fn reset(&mut self) {
        self.dynamics.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// PEAK detector, instant-ish attack, short hold, LOG 100 ms release, hard knee, on.
    fn base(mode: DynMode) -> DynParams {
        DynParams {
            on: true,
            mode,
            det: Detector::Peak,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: 100.0,
            knee: 0.0,
            ..DynParams::default()
        }
    }

    /// f64 reference of the X32-Edit law in its "textbook" form (effective threshold thr * 6.0206/6, knee
    /// width w = 1.2 K bits, quadratic interpolation).
    fn reference_gain(mode: DynMode, x: f64, t: f64, r: f64, knee: f64) -> f64 {
        let t = t * 6.0206 / 6.0;
        let w = knee * 1.2 * 6.0206;
        match mode {
            DynMode::Comp => {
                if 2.0 * (x - t) < -w {
                    0.0
                } else if 2.0 * (x - t).abs() <= w && w > 0.0 {
                    (1.0 / r - 1.0) * (x - t + w / 2.0).powi(2) / (2.0 * w)
                } else {
                    (1.0 / r - 1.0) * (x - t)
                }
            }
            DynMode::Exp => {
                if 2.0 * (x - t) > w {
                    0.0
                } else if 2.0 * (x - t).abs() <= w && w > 0.0 {
                    -(r - 1.0) * (x - t - w / 2.0).powi(2) / (2.0 * w)
                } else {
                    (r - 1.0) * (x - t)
                }
            }
        }
    }

    #[test]
    fn static_law_is_the_textbook_quadratic_knee() {
        for mode in [DynMode::Comp, DynMode::Exp] {
            for &thr in &[-60.0f32, -40.0, -20.5, 0.0] {
                for &ratio in &RATIOS {
                    for knee in 0..=5 {
                        let knee = knee as f32;
                        let mut x = thr - 20.0;
                        while x <= thr + 20.0 {
                            let g = static_out_db(mode, thr, ratio, knee, x) - x;
                            let r = reference_gain(
                                mode,
                                x as f64,
                                thr as f64,
                                ratio as f64,
                                knee as f64,
                            );
                            assert!(
                                (g as f64 - r).abs() < 1e-3 + 1e-5 * r.abs(),
                                "{mode:?} thr {thr} ratio {ratio} knee {knee} x {x}: {g} vs {r}"
                            );
                            x += 0.25;
                        }
                    }
                }
            }
        }
        // 4:1, knee 1 at the effective threshold: GR = 0.75 * w / 8.
        let te = -20.0 * 6.0206 / 6.0;
        let g = static_gain_db(DynMode::Comp, -20.0, 4.0, 1.0, te);
        assert!((g + 0.75 * KNEE_DB_PER_STEP / 8.0).abs() < 1e-3, "{g}");
        // effective threshold is thr * 1.0034: hard knee, 4:1, no GR just below it
        assert_eq!(static_gain_db(DynMode::Comp, -30.0, 4.0, 0.0, -30.15), 0.0);
        assert!(static_gain_db(DynMode::Comp, -30.0, 4.0, 0.0, -30.0) < 0.0);
        // EXP 2:1 hard, 10 dB below the effective threshold -> -10 dB; floor
        assert!((static_gain_db(DynMode::Exp, -20.0, 2.0, 0.0, te - 10.0) + 10.0).abs() < 1e-3);
        assert_eq!(
            static_gain_db(DynMode::Exp, 0.0, 100.0, 0.0, -60.0),
            -EXP_MAX_RANGE_DB
        );
    }

    #[test]
    fn key_filter_matches_x32proto_formulas() {
        // spot checks at 96 kHz against the analog prototypes (exact at f by prewarping)
        let fs = 96_000.0;
        let f = 1000.0;
        let db = |t| key_filter_coeffs(t, f, fs).magnitude_db(fs, f);
        assert!((db(KeyFilterType::Lc6) + 3.0103).abs() < 1e-3);
        assert!((db(KeyFilterType::Hc6) + 3.0103).abs() < 1e-3);
        assert!((db(KeyFilterType::Lc12) + 3.0103).abs() < 1e-3);
        assert!((db(KeyFilterType::Hc12) + 3.0103).abs() < 1e-3);
        for t in &KeyFilterType::ALL[4..] {
            assert!(db(*t).abs() < 1e-9, "{t:?} 0 dB peak");
        }
        // Q 10 band-pass one octave away: -23.5 dB (reference-curves.md sanity value)
        let c = key_filter_coeffs(KeyFilterType::Bp10, f, fs);
        assert!((c.magnitude_db(fs, 2.0 * f) + 23.5).abs() < 0.1);
        assert_eq!(KeyFilterType::from_index(99), KeyFilterType::Bp10);
        assert_eq!(KeyFilterType::Bp3.token(), "3.0");
    }

    /// Steady GR (dB) of the full block for a DC key level (PEAK, instant attack).
    fn steady_gain_db(p: DynParams, level_db: f32) -> f32 {
        let mut d = Dynamics::new(DynParams {
            release_ms: 5.0,
            ..p
        });
        let x = db_to_lin(level_db);
        let mut buf = [x; 240];
        for _ in 0..40 {
            buf.fill(x);
            d.process_mono(&mut buf, None);
        }
        20.0 * (buf[239] / x).log10()
    }

    #[test]
    fn static_curve_end_to_end() {
        for mode in [DynMode::Comp, DynMode::Exp] {
            for knee in [0.0f32, 2.0, 5.0] {
                for &ratio in &[2.0f32, 4.0, 20.0] {
                    let thr = -20.0;
                    let p = DynParams {
                        thr_db: thr,
                        ratio,
                        knee,
                        ..base(mode)
                    };
                    let mut x = -40.0f32;
                    while x <= 0.0 {
                        let got = steady_gain_db(p, x);
                        let want = static_gain_db(mode, thr, ratio, knee, x);
                        assert!(
                            (got - want).abs() < 0.01,
                            "{mode:?} knee {knee} ratio {ratio} x {x}: {got} vs {want}"
                        );
                        x += 1.0;
                    }
                }
            }
        }
    }

    fn sine(f: f64, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f64::consts::PI * f * i as f64 / FS).sin() as f32)
            .collect()
    }

    /// GR after `n` samples of `sig` (looped).
    fn run_gr(p: DynParams, sig: &[f32]) -> f32 {
        let mut d = Dynamics::new(p);
        let mut buf = sig.to_vec();
        d.process_mono(&mut buf, None);
        d.gain_reduction_db()
    }

    #[test]
    fn rms_vs_peak_detector() {
        // ratio 100 hard knee: GR ~= level - effective threshold. Long attack averages the PEAK ripple.
        let thr = -40.0f32;
        let te = thr * 6.0206 / 6.0;
        let p = DynParams {
            thr_db: thr,
            ratio: 100.0,
            attack_ms: 20.0,
            release_ms: 20.0,
            ..base(DynMode::Comp)
        };
        let s = sine(1000.0, 1.0, 48_000);
        let slope = 1.0 - 1.0 / 100.0;
        // RMS: 0 dBFS-peak sine reads -3.01 dB
        let rms = run_gr(
            DynParams {
                det: Detector::Rms,
                ..p
            },
            &s,
        );
        let want = (-3.0103 - te) * slope;
        assert!((rms - want).abs() < 0.1, "rms gr {rms} want {want}");
        // PEAK reads the sine's peak (within the release ripple, < 1 dB below 0 dBFS)
        let pk = run_gr(
            DynParams {
                det: Detector::Peak,
                ..p
            },
            &s,
        );
        let top = (0.0 - te) * slope;
        assert!(pk <= top + 0.01 && pk > top - 1.0, "peak gr {pk} vs {top}");
        assert!(pk > rms + 2.0);
        // crest factor: a 1 ms burst every 20 ms. PEAK sees the full burst, RMS its 20 ms mean (-13 dB).
        let burst: Vec<f32> = (0..48_000)
            .map(|i| if i % 960 < 48 { 0.5 } else { 0.0 })
            .collect();
        let p2 = DynParams {
            attack_ms: 0.0,
            hold_ms: 20.0,
            ..p
        };
        let pk = run_gr(
            DynParams {
                det: Detector::Peak,
                ..p2
            },
            &burst,
        );
        let rms = run_gr(
            DynParams {
                det: Detector::Rms,
                ..p2
            },
            &burst,
        );
        assert!(
            (pk - (-6.0206 - te) * slope).abs() < 0.2,
            "burst peak gr {pk}"
        );
        assert!(pk > rms + 6.0, "PEAK {pk} vs RMS {rms}");
    }

    #[test]
    fn rms_detector_time_constants() {
        // step 0 -> 1: mean square follows 1 - exp(-t/tau); level dB = 10 log10(ms)
        for (mode, tau) in [(DynMode::Comp, RMS_TAU_S), (DynMode::Exp, EXP_RMS_TAU_S)] {
            let mut d = Dynamics::new(DynParams {
                det: Detector::Rms,
                thr_db: 0.0,
                ..base(mode)
            });
            let n = (tau * FS).round() as usize;
            let mut buf = vec![1.0f32; n];
            d.process_mono(&mut buf, None);
            let want = 10.0 * (1.0 - (-1.0f64).exp()).log10();
            assert!(
                (d.key_level_db() as f64 - want).abs() < 0.02,
                "{mode:?} {} vs {want}",
                d.key_level_db()
            );
        }
    }

    /// GR per sample for a constant key level.
    fn gr_trace(d: &mut Dynamics, level: f32, n: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(n);
        let mut buf = [0.0f32; 1];
        for _ in 0..n {
            buf[0] = level;
            d.process_mono(&mut buf, None);
            out.push(d.gain_reduction_db());
        }
        out
    }

    #[test]
    fn attack_hold_release_time_constants() {
        let p = DynParams {
            thr_db: -40.0,
            ratio: 100.0,
            attack_ms: 50.0,
            hold_ms: 20.0,
            release_ms: 100.0,
            ..base(DynMode::Comp)
        };
        let mut d = Dynamics::new(p);
        let target = -static_gain_db(DynMode::Comp, -40.0, 100.0, 0.0, 0.0);
        let att = gr_trace(&mut d, 1.0, 48_000);
        // one-pole tau = attack: 63.2 % after 50 ms (PEAK detector has instant attack)
        let at_tau = att[(0.050 * FS) as usize - 1];
        assert!(
            (at_tau / target - 0.632).abs() < 0.002,
            "attack {at_tau} / {target}"
        );
        let start = *att.last().unwrap();
        assert!((start - target).abs() < 0.01);
        let rel = gr_trace(&mut d, 0.0, 48_000);
        let hold = (0.020 * FS) as usize;
        assert!((rel[hold - 1] - start).abs() < 1e-4, "held during hold");
        assert!(rel[hold + 1] < start, "released after hold");
        let at_tau = rel[hold + (0.100 * FS) as usize];
        assert!(
            (at_tau / start - 0.368).abs() < 0.01,
            "release {at_tau} / {start}"
        );
    }

    #[test]
    fn lin_envelope_constant_db_rate() {
        let p = DynParams {
            thr_db: -40.0,
            ratio: 100.0,
            attack_ms: 100.0,
            release_ms: 1000.0,
            env: Envelope::Lin,
            ..base(DynMode::Comp)
        };
        let mut d = Dynamics::new(p);
        // attack: LIN_DB_PER_TIME dB per 100 ms -> 10 ms = 10.02 dB
        let att = gr_trace(&mut d, 1.0, 480);
        assert!(
            (att[479] - LIN_DB_PER_TIME / 10.0).abs() < 0.05,
            "{}",
            att[479]
        );
        gr_trace(&mut d, 1.0, 48_000);
        let rel = gr_trace(&mut d, 0.0, 9600);
        let a = rel[480];
        let b = rel[480 + 4800];
        // 100 ms of a 1000 ms release
        assert!(
            ((a - b) - LIN_DB_PER_TIME / 10.0).abs() < 0.05,
            "{a} -> {b}"
        );
    }

    #[test]
    fn auto_release_is_programme_dependent() {
        let p = DynParams {
            thr_db: -40.0,
            ratio: 100.0,
            release_ms: 50.0,
            auto: true,
            ..base(DynMode::Comp)
        };
        let measure = |p: DynParams, overload: usize| {
            let mut d = Dynamics::new(p);
            gr_trace(&mut d, 1.0, overload);
            let start = d.gain_reduction_db();
            gr_trace(&mut d, 0.0, 4801)[4800] / start
        };
        let short = measure(p, 960);
        let long = measure(p, 96_000);
        let fixed = measure(DynParams { auto: false, ..p }, 96_000);
        assert!(long > 2.0 * short, "long {long} short {short}");
        assert!(long > 3.0 * fixed, "long {long} fixed {fixed}");
        assert!(short < 0.45, "short transient releases fast: {short}");
        // AUTO with RMS: instant attack
        let mut d = Dynamics::new(DynParams {
            det: Detector::Rms,
            ..p
        });
        let t = gr_trace(&mut d, 1.0, 4800);
        let lvl_target = -static_gain_db(DynMode::Comp, -40.0, 100.0, 0.0, d.key_level_db());
        assert!((t[4799] - lvl_target).abs() < 0.01);
    }

    #[test]
    fn expander_attack_opens_release_closes() {
        let p = DynParams {
            thr_db: -30.0,
            ratio: 100.0,
            attack_ms: 1.0,
            hold_ms: 10.0,
            release_ms: 50.0,
            ..base(DynMode::Exp)
        };
        let mut d = Dynamics::new(p);
        let quiet = db_to_lin(-60.0);
        let closed = gr_trace(&mut d, quiet, 48_000);
        assert!((closed.last().unwrap() - EXP_MAX_RANGE_DB).abs() < 0.05);
        let open = gr_trace(&mut d, 0.5, 4800);
        let r = open[47] / EXP_MAX_RANGE_DB;
        assert!((r - 0.368).abs() < 0.01, "attack tau 1 ms: {r}");
        assert!(open[4799] < 0.01, "fully open");
        let rel = gr_trace(&mut d, quiet, 48_000);
        assert!(rel[479] < 0.01, "held open");
        // PEAK release 4.55 ms lets the level fall below threshold after ~ln(0.5/1e-3*1.0034..)
        // tau; then release tau 50 ms.
        let r = rel[480 + 2400 + 300] / EXP_MAX_RANGE_DB;
        assert!((0.45..0.75).contains(&r), "{r}");
    }

    #[test]
    fn mix_and_makeup() {
        let g = db_to_lin(static_gain_db(DynMode::Comp, -20.0, 2.0, 0.0, -10.0));
        for (mix, makeup) in [(100.0f32, 0.0f32), (50.0, 0.0), (0.0, 6.0), (50.0, 12.0)] {
            let p = DynParams {
                thr_db: -20.0,
                ratio: 2.0,
                mix_pct: mix,
                mgain_db: makeup,
                ..base(DynMode::Comp)
            };
            let x = db_to_lin(-10.0);
            let mut d = Dynamics::new(p);
            let mut buf = [x; 4800];
            d.process_mono(&mut buf, None);
            let m = mix * 0.01;
            let want = x * ((1.0 - m) + m * g * db_to_lin(makeup));
            assert!(
                (buf[4799] / want - 1.0).abs() < 1e-3,
                "mix {mix} mgain {makeup}"
            );
        }
    }

    #[test]
    fn on_off_is_bypass_and_click_free() {
        let mut d = Dynamics::new(DynParams {
            on: false,
            thr_db: -40.0,
            ratio: 4.0,
            ..base(DynMode::Comp)
        });
        let mut buf = [0.5f32; 480];
        d.process_mono(&mut buf, None);
        assert!(buf.iter().all(|&v| v == 0.5), "off = untouched");
        assert_eq!(d.gain_reduction_db(), 0.0);
        d.set_param(param::ON, 1.0);
        d.commit();
        let mut buf = [0.5f32; 4800];
        d.process_mono(&mut buf, None);
        let steps = buf
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(steps < 0.01, "ramped in: max step {steps}");
        let want = 0.5 * db_to_lin(static_gain_db(DynMode::Comp, -40.0, 4.0, 0.0, -6.0206));
        assert!((buf[4799] - want).abs() < 1e-4);
        d.set_param(param::ON, 0.0);
        d.commit();
        let mut buf = [0.5f32; 480];
        d.process_mono(&mut buf, None);
        let mut buf = [0.5f32; 64];
        d.process_mono(&mut buf, None);
        assert!(buf.iter().all(|&v| v == 0.5));
    }

    #[test]
    fn set_param_and_commit() {
        let mut d = Dynamics::new(DynParams::default());
        let sets = [
            (param::ON, 1.0),
            (param::MODE, 1.0),
            (param::DET, 0.0),
            (param::ENV, 0.0),
            (param::THR, -48.0),
            (param::RATIO, 7.0),
            (param::KNEE, 3.0),
            (param::MGAIN, 12.0),
            (param::ATTACK, 96.0),
            (param::HOLD, 0.02),
            (param::RELEASE, 25.0),
            (param::POS, 0.0),
            (param::KEYSRC, 33.0),
            (param::MIX, 50.0),
            (param::AUTO, 1.0),
            (param::FILTER_ON, 1.0),
            (param::FILTER_TYPE, 8.0),
            (param::FILTER_F, 120.0),
            (param::LINK, 0.0),
            (999, 1.0),
        ];
        for (id, v) in sets {
            d.set_param(id, v);
        }
        assert!(!d.params().on, "deferred to commit");
        d.commit();
        let p = *d.params();
        assert!(
            p.on && p.mode == DynMode::Exp && p.det == Detector::Peak && p.env == Envelope::Lin
        );
        assert_eq!(
            (p.thr_db, p.ratio, p.knee, p.mgain_db),
            (-48.0, 5.0, 3.0, 12.0)
        );
        assert_eq!((p.attack_ms, p.hold_ms, p.release_ms), (96.0, 0.02, 25.0));
        assert_eq!((d.position(), d.key_source()), (Position::Pre, 33));
        assert_eq!((p.mix_pct, p.auto, p.link), (50.0, true, false));
        assert_eq!(
            p.filter,
            KeyFilterParams {
                on: true,
                kind: KeyFilterType::Bp10,
                freq_hz: 120.0
            }
        );
        assert_eq!(p.ratio_index(), 7);
        // clamping
        d.set_param(param::THR, -100.0);
        d.set_param(param::RELEASE, 1.0);
        d.set_param(param::RATIO, 50.0);
        d.commit();
        assert_eq!(d.params().thr_db, -60.0);
        assert_eq!(d.params().release_ms, 5.0);
        assert_eq!(d.params().ratio, 100.0);
    }

    #[test]
    fn key_filter_shapes_detection() {
        let run = |on: bool, kind: KeyFilterType, f: f64| {
            let p = DynParams {
                thr_db: -20.0,
                ratio: 10.0,
                det: Detector::Rms,
                filter: KeyFilterParams {
                    on,
                    kind,
                    freq_hz: 2000.0,
                },
                ..base(DynMode::Comp)
            };
            run_gr(p, &sine(f, 0.5, 24_000))
        };
        let off = run(false, KeyFilterType::Lc12, 100.0);
        let off_2k = run(false, KeyFilterType::Lc12, 2000.0);
        assert!(off > 10.0, "off {off}");
        assert!(
            run(true, KeyFilterType::Lc12, 100.0) < 0.01,
            "LC12 2k removes 100 Hz"
        );
        assert!((run(true, KeyFilterType::Hc12, 100.0) - off).abs() < 0.1);
        assert!(
            (run(true, KeyFilterType::Bp5, 2000.0) - off_2k).abs() < 0.05,
            "BP 0 dB at f"
        );
        // LC6 at 2 kHz: 100 Hz is -26 dB -> 0.5 sine at -32 dB RMS, below -20
        assert!(run(true, KeyFilterType::Lc6, 100.0) < 0.01);
    }

    #[test]
    fn external_key_and_listen() {
        let p = DynParams {
            thr_db: -20.0,
            ratio: 4.0,
            ..base(DynMode::Comp)
        };
        let g15 = static_gain_db(DynMode::Comp, -20.0, 4.0, 0.0, 0.0);
        let mut d = Dynamics::new(p);
        let silent = [0.0f32; 4800];
        let mut buf = [0.9f32; 4800];
        d.process_mono(&mut buf, Some(&silent));
        assert!(
            buf.iter().all(|&v| (v - 0.9).abs() < 1e-6),
            "silent key: untouched"
        );
        let loud = [1.0f32; 4800];
        let mut buf = [0.01f32; 4800];
        d.process_mono(&mut buf, Some(&loud));
        let g = 20.0 * (buf[4799] / 0.01).log10();
        assert!((g - g15).abs() < 0.01, "{g}");
        // key listen hears the filtered key
        let mut d = Dynamics::new(DynParams {
            filter: KeyFilterParams {
                on: true,
                kind: KeyFilterType::Lc12,
                freq_hz: 4000.0,
            },
            ..p
        });
        let mut buf = sine(100.0, 0.5, 4800);
        let mut lis = vec![0.0f32; 4800];
        d.process_listen(&mut [&mut buf], None, Some(&mut [&mut lis]));
        let pk = lis[2400..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(pk < 0.5 * db_to_lin(-40.0), "{pk}");
    }

    #[test]
    fn stereo_link_and_mono_key() {
        let g15 = static_gain_db(DynMode::Comp, -20.0, 4.0, 0.0, 0.0);
        for link in [true, false] {
            let mut d = Dynamics::new(DynParams {
                thr_db: -20.0,
                ratio: 4.0,
                link,
                ..base(DynMode::Comp)
            });
            d.prepare(FS, 2);
            let mut l = [1.0f32; 4800];
            let mut r = [0.01f32; 4800];
            d.process(&mut [&mut l, &mut r], None);
            let gl = 20.0 * l[4799].log10();
            let gr = 20.0 * (r[4799] / 0.01).log10();
            assert!((gl - g15).abs() < 0.01);
            if link {
                assert!((gr - g15).abs() < 0.01, "linked R follows L: {gr}");
            } else {
                assert!(gr.abs() < 1e-3, "unlinked R untouched: {gr}");
            }
            assert!((d.gain_reduction_db() + g15).abs() < 0.01);
            assert!((d.block_peak_gain_reduction_db() + g15).abs() < 0.01);
        }
        let mut d = Dynamics::new(DynParams {
            thr_db: -20.0,
            ratio: 4.0,
            link: false,
            ..base(DynMode::Comp)
        });
        d.prepare(FS, 2);
        let key = [1.0f32; 4800];
        let mut l = [0.01f32; 4800];
        let mut r = [0.01f32; 4800];
        d.process(&mut [&mut l, &mut r], Some(&[&key]));
        assert!((d.channel_gain_reduction_db(0) + g15).abs() < 0.01);
        assert!((d.channel_gain_reduction_db(1) + g15).abs() < 0.01);
    }

    #[test]
    fn defaults_match_console_init() {
        let p = DynParams::default();
        assert!(!p.on);
        assert_eq!(
            (p.mode, p.det, p.env),
            (DynMode::Comp, Detector::Rms, Envelope::Log)
        );
        assert_eq!(
            (p.thr_db, p.ratio, p.knee, p.mgain_db),
            (0.0, 3.0, 1.0, 0.0)
        );
        assert_eq!((p.attack_ms, p.hold_ms, p.release_ms), (10.0, 10.0, 151.0));
        assert_eq!(
            (p.pos, p.keysrc, p.mix_pct, p.auto),
            (Position::Post, 0, 100.0, false)
        );
        assert_eq!(p.filter.kind.token(), "3.0");
        assert!(RATIOS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn silence_stays_silent_and_finite() {
        for mode in [DynMode::Comp, DynMode::Exp] {
            let mut d = Dynamics::new(DynParams {
                on: true,
                mode,
                ..DynParams::default()
            });
            d.prepare(FS, 2);
            let mut l = [0.0f32; 64];
            let mut r = [0.0f32; 64];
            for _ in 0..100 {
                d.process(&mut [&mut l, &mut r], None);
            }
            assert!(l.iter().chain(r.iter()).all(|v| *v == 0.0));
            assert!(d.gain_reduction_db().is_finite());
        }
    }

    #[test]
    fn strip_block_adapter() {
        let ctx = ProcessCtx {
            cycle: 1,
            block_size: 64,
            sample_rate: 48_000.0,
        };
        let mut b: Box<dyn StripBlock> = Box::new(DynBlock::new(DynParams::default(), FS, 2));
        for (id, v) in [
            (param::ON, 1.0),
            (param::DET, 0.0),
            (param::THR, -20.0),
            (param::RATIO, 6.0),
            (param::KNEE, 0.0),
            (param::ATTACK, 0.0),
            (param::THR, f32::NAN),
        ] {
            b.set_param(id, v);
        }
        b.commit();
        let g = static_gain_db(DynMode::Comp, -20.0, 4.0, 0.0, 0.0);
        let mut l = [1.0f32; 64];
        let mut r = [0.01f32; 64];
        for _ in 0..20 {
            l.fill(1.0);
            r.fill(0.01);
            b.process(&ctx, &mut StripAudio::stereo(&mut l, &mut r));
        }
        assert!((20.0 * l[63].log10() - g).abs() < 0.01);
        assert!(
            (20.0 * (r[63] / 0.01).log10() - g).abs() < 0.01,
            "main LR linked by default"
        );
        assert_eq!(b.latency(), 0);
        // rate change re-prepares; external key path
        let ctx44 = ProcessCtx {
            sample_rate: 44_100.0,
            ..ctx
        };
        let mut d = DynBlock::new(
            DynParams {
                thr_db: -20.0,
                ratio: 4.0,
                ..base(DynMode::Comp)
            },
            FS,
            1,
        );
        let key = [1.0f32; 64];
        let mut m = [0.01f32; 64];
        for _ in 0..20 {
            m.fill(0.01);
            d.process_keyed(&ctx44, &mut StripAudio::mono(&mut m), Some(&[&key]));
        }
        assert_eq!(d.dynamics().sample_rate(), 44_100.0);
        assert!((20.0 * (m[63] / 0.01).log10() - g).abs() < 0.01);
        assert_eq!(d.position(), Position::Post);
        b.reset();
    }
}
