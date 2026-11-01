//! X32 strip EQ (X033): the 4-band EQ of input channels, aux ins and FX returns, the 6-band EQ of mix busses,
//! and the 6-band EQ of main LR, main M/C and matrices with crossover types on bands 1 and 6.
//!
//! Parameters (models.md section 5, schema `data/schema/x32.json`): `eq/on`, per band `type`, `f` 20..20000 Hz,
//! `g` -15..+15 dB, `q` 10..0.3. Band types (schema enum order = [`BandType`] index): `LCut LShv PEQ VEQ HShv
//! HCut` everywhere, plus `BU6 BU12 BS12 LR12 BU18 BU24 BS24 LR24` on bands 1 and 6 of main/matrix strips.
//!
//! # Curves (X007, `docs/research/reference-curves.md`)
//!
//! Analog prototypes recovered from X32-Edit 4.4.1 `eqHelper` / `CeqCurve::setCoeffs` (s normalised to `f`,
//! `G = 10^(|g|/20)`; built from [`x32_dsp::design::proto`]):
//! - **PEQ**: constant-Q (RBJ) peak `(s^2 + s A/Q + 1)/(s^2 + s/(A Q) + 1)`, `A = 10^(g/40)`.
//! - **VEQ**: boost `(s^2 + s G/Q + 1)/(s^2 + s/Q + 1)`, cut the inverse = RBJ peak with `Q' = Q 10^(-|g|/40)`
//!   (the bell widens with gain).
//! - **LShv / HShv**: 2nd-order shelf with Butterworth poles at `f` (the corner on the unity-gain side), cut =
//!   inverse. `q` is ignored.
//! - **LCut / HCut**: 2nd-order Butterworth high/low-pass (12 dB/oct). `g` and `q` are ignored.
//! - **Crossover types** (main/matrix band 1 = high-pass, band 6 = low-pass; `g`, `q` ignored): BU6 (1st order),
//!   BU12 (Q 0.7071), BS12 (Q 0.5774, -4.77 dB at f), LR12 (two 1st order), BU18 (1st + Q 1), BU24 (Q 0.5412,
//!   1.3066), BS24 (sections at 1.0588175 f and 0.9444499 f, each pre-warped at its own frequency; high-pass
//!   Q 0.8055 / 0.5219, low-pass Q 0.5219 / 0.8055: the Qs are swapped relative to a textbook phase-normalised
//!   Bessel, exactly as X32-Edit computes them), LR24 (two Q 0.7071).
//! - **Slot sharing**: a crossover type on band 1 (band 6) takes over band 2's (band 5's) biquad, so band 2
//!   (band 5) is silent while it is set (X32-Edit does not draw it; \[O] "band 2 / 5 then ignored"). This
//!   applies to the 1-section types (BU6/BU12/BS12) too, as in X32-Edit; whether the console really mutes
//!   band 2 then is a hardware check (X062).
//!
//! # Discretisation near Nyquist (a single switchable design choice: [`DEFAULT_DISCRETISATION`])
//!
//! X32-Edit designs and draws every band at a fixed 96 kHz; the console runs at 48 / 44.1 kHz and its
//! coefficient code is encrypted SHARC firmware (X005), so how the console discretises near its Nyquist
//! frequency is unknown. The default is [`Discretisation::Bilinear`]: the X32-Edit `eqHelper` law (bilinear,
//! pre-warped at the band frequency) applied at the engine rate. Reasons: it is the only discretisation
//! actually observed in Behringer's code (eqHelper's unused types 0..15 are the same designs in another
//! coefficient layout, plausibly the DSP one); it is exact at f and DC; it reproduces the oracle exactly at
//! 96 kHz. Its cost is bilinear cramping above ~fs/4 (a PEQ +12 dB Q2 at 10 kHz reads +1.58 dB at 15 kHz instead
//! of the analog +3.49). [`Discretisation::Matched`] (Vicanek magnitude match for sections at `f >= fs/8`
//! when it is closer to the analog prototype; bilinear otherwise; ~0.6 us per section design) is the alternative, selected per block with [`Eq::set_discretisation`] (or by
//! changing the constant). Hardware verification (X062): sweep PEQ/HShv at 10 / 15 kHz on a console at 48 kHz
//! and compare with both.
//!
//! # Real-time behaviour
//!
//! f64 state (TDF-II), f64 coefficients. Gain (dB), log2(f) and log2(q) follow 20 ms one-pole smoothers; while
//! gliding, bands are redesigned every [`SUB_BLOCK`] samples and their coefficients interpolated linearly per
//! sample in between (zipper- and click-free; linear interpolation of stable biquads is stable). A change of
//! the effective band type (including a band 2/5 being taken over by a crossover) cross-fades over 10 ms from
//! the old filter to the new one; `on` ramps over a 5 ms one-pole. Bands at 0 dB with a gain type, and a
//! switched-off EQ, cost nothing. Stereo strips (main LR, linked pairs run by the engine as one block) process
//! both channels with one design (stereo-linked: same coefficients and smoothing, separate filter state).
//! Nothing allocates after [`Eq::new`]; every method is RT-safe (`tests/eq_no_alloc.rs`).
//!
//! # Engine integration
//!
//! The engine's `StripBlock` adapter (X035/X037) forwards `set_param(param, value)` to [`Eq::set_param`] with
//! decoded engineering values ([`param`]) and `process` to [`Eq::process`] (mono or stereo).
//!
//! Adapted (not forked line by line) from wing-simulator `wing-blocks/src/eq.rs` @ 957b406 (runtime band
//! smoothing / cross-fade structure); the X32 curves replace WING's `wingcoef` designs.

use x32_dsp::design::{proto, AnalogSection, Discretisation};
use x32_dsp::{Coeffs, Complex, LinearRamp, OnePoleSmoother};

/// Discretisation used by new blocks (see the module doc).
pub const DEFAULT_DISCRETISATION: Discretisation = Discretisation::Bilinear;
/// Coefficient redesign interval while a parameter glides (samples).
pub const SUB_BLOCK: usize = 16;
/// Maximum number of bands.
pub const MAX_BANDS: usize = 6;

pub const GAIN_MIN_DB: f32 = -15.0;
pub const GAIN_MAX_DB: f32 = 15.0;
pub const FREQ_MIN_HZ: f32 = 20.0;
pub const FREQ_MAX_HZ: f32 = 20_000.0;
pub const Q_MIN: f32 = 0.3;
pub const Q_MAX: f32 = 10.0;

const PARAM_TAU_S: f64 = 0.02;
const WET_TAU_S: f64 = 0.005;
const XFADE_S: f64 = 0.01;
const MAX_SECTIONS: usize = 2;

/// BS24 section frequency scales and pole Qs (X32-Edit `CeqCurve::setCoeffs`, recovered from
/// `data/reference-curves/eq-xover.json`).
const BS24_SCALE: [f64; 2] = [1.058_817_5, 0.944_449_9];
const BS24_Q_HP: [f64; 2] = [0.805_538_296_699_524, 0.521_934_568_881_988_5];
const BS24_Q_LP: [f64; 2] = [0.521_934_568_881_988_5, 0.805_538_296_699_524];
/// BU24 pole Qs (`1/(2 cos(pi/8))`, `1/(2 cos(3 pi/8))`).
const BU24_Q: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_5];

/// Which EQ a strip has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EqKind {
    /// Input channel, aux in, FX return: 4 bands, types `LCut..HCut`.
    #[default]
    Input,
    /// Mix bus: 6 bands, types `LCut..HCut`.
    Bus,
    /// Main LR, main M/C, matrix: 6 bands, crossover types on bands 1 and 6.
    MainMatrix,
}

impl EqKind {
    /// Number of bands.
    pub fn bands(self) -> usize {
        match self {
            EqKind::Input => 4,
            EqKind::Bus | EqKind::MainMatrix => 6,
        }
    }

    /// Whether band `band` (0-based) accepts type `t`.
    pub fn allows(self, band: usize, t: BandType) -> bool {
        band < self.bands()
            && (!t.is_crossover() || (self == EqKind::MainMatrix && (band == 0 || band == 5)))
    }
}

/// Band type, in the schema's enum order (`as usize` = OSC int value).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum BandType {
    LCut = 0,
    LShv,
    #[default]
    Peq,
    Veq,
    HShv,
    HCut,
    Bu6,
    Bu12,
    Bs12,
    Lr12,
    Bu18,
    Bu24,
    Bs24,
    Lr24,
}

impl BandType {
    pub const ALL: [BandType; 14] = [
        BandType::LCut,
        BandType::LShv,
        BandType::Peq,
        BandType::Veq,
        BandType::HShv,
        BandType::HCut,
        BandType::Bu6,
        BandType::Bu12,
        BandType::Bs12,
        BandType::Lr12,
        BandType::Bu18,
        BandType::Bu24,
        BandType::Bs24,
        BandType::Lr24,
    ];

    /// From the schema enum index.
    pub fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    /// Schema / scene token.
    pub fn key(self) -> &'static str {
        [
            "LCut", "LShv", "PEQ", "VEQ", "HShv", "HCut", "BU6", "BU12", "BS12", "LR12", "BU18",
            "BU24", "BS24", "LR24",
        ][self as usize]
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == s)
    }

    /// Crossover type (main/matrix bands 1 and 6 only).
    pub fn is_crossover(self) -> bool {
        self as u8 >= BandType::Bu6 as u8
    }

    /// PEQ, VEQ and the shelves use the gain and are identity at 0 dB.
    pub fn uses_gain(self) -> bool {
        matches!(
            self,
            BandType::LShv | BandType::Peq | BandType::Veq | BandType::HShv
        )
    }

    /// Only PEQ and VEQ use q.
    pub fn uses_q(self) -> bool {
        matches!(self, BandType::Peq | BandType::Veq)
    }
}

/// One band in engineering units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandParams {
    pub ty: BandType,
    /// 20 .. 20000 Hz.
    pub freq: f32,
    /// -15 .. +15 dB.
    pub gain_db: f32,
    /// 0.3 .. 10.
    pub q: f32,
}

impl BandParams {
    pub const fn new(ty: BandType, freq: f32, gain_db: f32, q: f32) -> Self {
        Self {
            ty,
            freq,
            gain_db,
            q,
        }
    }

    /// Values clamped to the console ranges (NaN -> range minimum).
    pub fn clamped(self) -> Self {
        let c = |v: f32, lo: f32, hi: f32| if v.is_nan() { lo } else { v.clamp(lo, hi) };
        Self {
            ty: self.ty,
            freq: c(self.freq, FREQ_MIN_HZ, FREQ_MAX_HZ),
            gain_db: c(self.gain_db, GAIN_MIN_DB, GAIN_MAX_DB),
            q: c(self.q, Q_MIN, Q_MAX),
        }
    }
}

/// Whole EQ in engineering units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqParams {
    pub on: bool,
    /// Bands `0..kind.bands()` are used.
    pub bands: [BandParams; MAX_BANDS],
}

impl EqParams {
    /// Console defaults (models.md 5.1, scene fixtures): channel `LShv 124.7, PEQ 496.6, PEQ 1k97, HShv 10k02`,
    /// bus/main/matrix `LShv 79.6, PEQ 158.9 / 496.6 / 1k97 / 5k02, HShv 10k02`, all 0 dB, q 2.0, EQ off
    /// (the power-on scene, X016, sets `on`).
    pub fn defaults(kind: EqKind) -> Self {
        use BandType::*;
        let b = |ty, f| BandParams::new(ty, f, 0.0, 2.0);
        let bands = match kind {
            EqKind::Input => [
                b(LShv, 124.7),
                b(Peq, 496.6),
                b(Peq, 1970.0),
                b(HShv, 10_020.0),
                b(Peq, 1000.0),
                b(Peq, 1000.0),
            ],
            EqKind::Bus | EqKind::MainMatrix => [
                b(LShv, 79.6),
                b(Peq, 158.9),
                b(Peq, 496.6),
                b(Peq, 1970.0),
                b(Peq, 5020.0),
                b(HShv, 10_020.0),
            ],
        };
        Self { on: false, bands }
    }
}

/// Parameter numbers for [`Eq::set_param`] (decoded engineering values).
pub mod param {
    /// `eq/on`: `>= 0.5` is on.
    pub const ON: u16 = 0;
    /// Field offsets within a band.
    pub const TYPE: u16 = 0;
    /// Frequency (Hz).
    pub const FREQ: u16 = 1;
    /// Gain (dB).
    pub const GAIN: u16 = 2;
    /// Q.
    pub const Q: u16 = 3;
    /// Fields per band.
    pub const FIELDS: u16 = 4;

    /// Parameter number of `field` of band `band` (0-based): `eq/<band+1>/{type,f,g,q}`. `type` is the schema
    /// enum index (as `f32`).
    pub const fn band(band: usize, field: u16) -> u16 {
        1 + band as u16 * FIELDS + field
    }

    /// Number of parameters of a 6-band EQ.
    pub const COUNT: u16 = band(super::MAX_BANDS, 0);
}

/// Up to two biquads of one band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandSections {
    pub coeffs: [Coeffs; MAX_SECTIONS],
    pub len: usize,
}

impl BandSections {
    pub const EMPTY: Self = Self {
        coeffs: [Coeffs::IDENTITY; MAX_SECTIONS],
        len: 0,
    };

    fn push(&mut self, c: Coeffs) {
        self.coeffs[self.len] = c;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[Coeffs] {
        &self.coeffs[..self.len]
    }

    /// Product of the section responses at `f` Hz.
    pub fn response(&self, fs: f64, f: f64) -> Complex {
        self.as_slice()
            .iter()
            .fold(Complex::new(1.0, 0.0), |acc, c| acc * c.response(fs, f))
    }
}

/// Biquads of one band of type `ty` at `f` Hz, `g` dB, `q`. `band` (0-based) only matters for the crossover
/// types: band 0 is a high-pass, any other band a low-pass.
pub fn band_sections(
    ty: BandType,
    band: usize,
    f: f64,
    g: f64,
    q: f64,
    fs: f64,
    d: Discretisation,
) -> BandSections {
    use core::f64::consts::FRAC_1_SQRT_2;
    let mut s = BandSections::EMPTY;
    let hp = band == 0;
    let cut2 = |q: f64| {
        if hp {
            proto::highpass2(q)
        } else {
            proto::lowpass2(q)
        }
    };
    let cut1 = || {
        if hp {
            proto::highpass1()
        } else {
            proto::lowpass1()
        }
    };
    let mut at = |a: AnalogSection, f0: f64| s.push(a.design(fs, f0, d));
    match ty {
        BandType::LCut => at(proto::highpass2(FRAC_1_SQRT_2), f),
        BandType::HCut => at(proto::lowpass2(FRAC_1_SQRT_2), f),
        BandType::Peq => at(proto::peak(q, g), f),
        BandType::Veq => at(proto::vintage_peak(q, g), f),
        BandType::LShv => at(proto::shelf(false, g), f),
        BandType::HShv => at(proto::shelf(true, g), f),
        BandType::Bu6 => at(cut1(), f),
        BandType::Bu12 => at(cut2(FRAC_1_SQRT_2), f),
        BandType::Bs12 => at(cut2(1.0 / 3f64.sqrt()), f),
        BandType::Lr12 => {
            at(cut1(), f);
            at(cut1(), f);
        }
        BandType::Bu18 => {
            at(cut1(), f);
            at(cut2(1.0), f);
        }
        BandType::Bu24 => {
            at(cut2(BU24_Q[0]), f);
            at(cut2(BU24_Q[1]), f);
        }
        BandType::Bs24 => {
            let qs = if hp { BS24_Q_HP } else { BS24_Q_LP };
            at(cut2(qs[0]), f * BS24_SCALE[0]);
            at(cut2(qs[1]), f * BS24_SCALE[1]);
        }
        BandType::Lr24 => {
            at(cut2(FRAC_1_SQRT_2), f);
            at(cut2(FRAC_1_SQRT_2), f);
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------------------------------------

type Buf = [[f64; SUB_BLOCK]; 2];

/// TDF-II section (two channels of state) with a per-sample linear coefficient ramp.
#[derive(Clone, Copy, Debug, Default)]
struct Sec {
    /// b0, b1, b2, a1, a2.
    c: [f64; 5],
    d: [f64; 5],
    t: [f64; 5],
    s: [[f64; 2]; 2],
}

fn carr(c: &Coeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

#[inline(always)]
fn tick(c: &[f64; 5], s: &mut [f64; 2], x: f64) -> f64 {
    let y = c[0] * x + s[0];
    s[0] = c[1] * x - c[3] * y + s[1];
    s[1] = c[2] * x - c[4] * y;
    y
}

#[derive(Clone, Copy, Debug, Default)]
struct Chain {
    secs: [Sec; MAX_SECTIONS],
    len: usize,
    ramping: bool,
}

impl Chain {
    /// Load coefficients immediately with zero state (`len == 0`: identity).
    fn load(&mut self, s: &BandSections) {
        self.len = s.len;
        self.ramping = false;
        for (sec, c) in self.secs.iter_mut().zip(s.as_slice()) {
            sec.c = carr(c);
            sec.t = sec.c;
            sec.s = [[0.0; 2]; 2];
        }
    }

    /// Ramp linearly to `s` (same section count) over the next `n` samples.
    fn ramp_to(&mut self, s: &BandSections, n: usize) {
        debug_assert_eq!(s.len, self.len);
        let inv = 1.0 / n as f64;
        for (sec, c) in self.secs.iter_mut().zip(s.as_slice()) {
            sec.t = carr(c);
            for i in 0..5 {
                sec.d[i] = (sec.t[i] - sec.c[i]) * inv;
            }
        }
        self.ramping = true;
    }

    fn run(&mut self, buf: &mut Buf, nch: usize, n: usize) {
        let secs = &mut self.secs[..self.len];
        if self.ramping {
            for i in 0..n {
                for sec in secs.iter_mut() {
                    for k in 0..5 {
                        sec.c[k] += sec.d[k];
                    }
                    for (ch, b) in buf.iter_mut().enumerate().take(nch) {
                        b[i] = tick(&sec.c, &mut sec.s[ch], b[i]);
                    }
                }
            }
            for sec in secs.iter_mut() {
                sec.c = sec.t;
            }
            self.ramping = false;
        } else {
            for sec in secs.iter_mut() {
                for (ch, b) in buf.iter_mut().enumerate().take(nch) {
                    let s = &mut sec.s[ch];
                    for x in &mut b[..n] {
                        *x = tick(&sec.c, s, *x);
                    }
                }
            }
        }
    }

    fn reset_state(&mut self) {
        for sec in &mut self.secs {
            sec.s = [[0.0; 2]; 2];
        }
    }

    fn scale_state(&mut self, k: f64) {
        for sec in &mut self.secs {
            for ch in &mut sec.s {
                ch[0] *= k;
                ch[1] *= k;
            }
        }
    }

    fn flush_denormals(&mut self) {
        for sec in &mut self.secs[..self.len] {
            for s in sec.s.iter_mut().flatten() {
                if s.abs() < 1e-30 {
                    *s = 0.0;
                }
            }
        }
    }
}

/// Design context shared by all bands of a block.
#[derive(Clone, Copy, Debug)]
struct Ctx {
    fs: f64,
    disc: Discretisation,
}

/// One band: smoothed parameters, two chains (current + cross-fade source).
#[derive(Clone, Copy, Debug)]
struct Band {
    index: usize,
    /// Effective type the current chain implements (`None`: silent band = identity).
    eff: Option<BandType>,
    /// Exact target parameters (designs use them once the smoothers settle).
    tgt: BandParams,
    gain: OnePoleSmoother,
    log2f: OnePoleSmoother,
    log2q: OnePoleSmoother,
    chains: [Chain; 2],
    cur: usize,
    /// Cross-fade from `chains[1 - cur]` (identity when its `len` is 0) to `chains[cur]`.
    fade: LinearRamp,
    fading: bool,
    /// False while the band's output is exactly its input (nothing to process).
    active: bool,
}

impl Band {
    fn new(index: usize, p: BandParams) -> Self {
        Self {
            index,
            eff: None,
            tgt: p,
            gain: OnePoleSmoother::new(0.0, PARAM_TAU_S, 48_000.0),
            log2f: OnePoleSmoother::new(p.freq.log2(), PARAM_TAU_S, 48_000.0),
            log2q: OnePoleSmoother::new(p.q.log2(), PARAM_TAU_S, 48_000.0),
            chains: [Chain::default(); 2],
            cur: 0,
            fade: LinearRamp::new(1.0, 480),
            fading: false,
            active: false,
        }
    }

    fn set_fs(&mut self, fs: f64) {
        self.gain.set_time(PARAM_TAU_S, fs);
        self.log2f.set_time(PARAM_TAU_S, fs);
        self.log2q.set_time(PARAM_TAU_S, fs);
        self.fade
            .set_ramp_len((XFADE_S * fs).round().max(1.0) as u32);
    }

    /// The effective type is identity at its target (silent band, or gain type at 0 dB).
    fn identity_target(&self) -> bool {
        match self.eff {
            None => true,
            Some(t) => t.uses_gain() && self.gain.target() == 0.0,
        }
    }

    fn gliding(&self) -> bool {
        !(self.gain.is_settled(1e-5) && self.log2f.is_settled(1e-6) && self.log2q.is_settled(1e-6))
    }

    fn snap(&mut self) {
        self.gain.reset(self.gain.target());
        self.log2f.reset(self.log2f.target());
        self.log2q.reset(self.log2q.target());
    }

    fn design_now(&self, c: &Ctx) -> BandSections {
        let Some(t) = self.eff else {
            return BandSections::EMPTY;
        };
        if self.gliding() {
            band_sections(
                t,
                self.index,
                2f64.powf(self.log2f.value() as f64),
                self.gain.value() as f64,
                2f64.powf(self.log2q.value() as f64),
                c.fs,
                c.disc,
            )
        } else {
            target_sections(t, self.index, &self.tgt, c)
        }
    }

    fn start_fade(&mut self) {
        self.fade.reset(0.0);
        self.fade.set_target(1.0);
        self.fading = true;
    }

    /// New target parameters and effective type.
    fn set(&mut self, eff: Option<BandType>, p: BandParams, c: &Ctx) {
        self.tgt = p;
        self.gain.set_target(p.gain_db);
        self.log2f.set_target(p.freq.log2());
        self.log2q.set_target(p.q.log2());
        if eff != self.eff {
            if !self.active {
                // Output is identity now: start the new type from identity.
                self.eff = eff;
                self.log2f.reset(self.log2f.target());
                self.log2q.reset(self.log2q.target());
                match eff {
                    Some(t) if t.uses_gain() => {
                        // 0 dB = identity coefficients, then glide to the target gain: seamless.
                        jump(&mut self.gain, 0.0);
                        self.fading = false;
                        if !self.identity_target() {
                            self.active = true;
                            let d = self.design_now(c);
                            self.chains[self.cur].load(&d);
                        }
                    }
                    Some(_) => {
                        self.gain.reset(self.gain.target());
                        let d = self.design_now(c);
                        self.cur = 1 - self.cur;
                        self.chains[self.cur].load(&d);
                        self.chains[1 - self.cur].load(&BandSections::EMPTY);
                        self.start_fade();
                        self.active = true;
                    }
                    None => {}
                }
            } else {
                // Cross-fade old -> new (a fade in progress loses its source: two changes within 10 ms).
                self.eff = eff;
                self.snap();
                let d = self.design_now(c);
                self.cur = 1 - self.cur;
                self.chains[self.cur].load(&d);
                self.start_fade();
            }
        } else if !self.active && !self.identity_target() {
            // Gain type leaving 0 dB: frequency and q are inaudible at 0 dB, jump them; glide the gain.
            self.log2f.reset(self.log2f.target());
            self.log2q.reset(self.log2q.target());
            self.active = true;
            self.fading = false;
            let d = self.design_now(c);
            self.chains[self.cur].load(&d);
        } else if !self.active {
            // Still identity: keep the inactive invariant (gain smoother at 0 dB for gain types).
            self.snap();
            jump(&mut self.gain, 0.0);
        }
    }

    /// Snap smoothers to their targets, reload the design, clear state.
    fn reset(&mut self, c: &Ctx) {
        self.snap();
        self.fading = false;
        self.fade.reset(1.0);
        self.active = !self.identity_target();
        if self.active {
            let d = self.design_now(c);
            self.chains[self.cur].load(&d);
        } else {
            jump(&mut self.gain, 0.0);
            self.chains[self.cur].load(&BandSections::EMPTY);
        }
        self.chains[1 - self.cur].reset_state();
    }

    /// Process `n <= SUB_BLOCK` samples of `buf` in place.
    fn process(&mut self, buf: &mut Buf, nch: usize, n: usize, c: &Ctx) {
        if !self.active {
            return;
        }
        if self.eff.is_some() && self.gliding() {
            self.gain.advance(n);
            self.log2f.advance(n);
            self.log2q.advance(n);
            if !self.gliding() {
                self.snap();
            }
            let d = self.design_now(c);
            self.chains[self.cur].ramp_to(&d, n);
        }
        if self.fading {
            let mut src = *buf;
            self.chains[1 - self.cur].run(&mut src, nch, n);
            self.chains[self.cur].run(buf, nch, n);
            for i in 0..n {
                let m = self.fade.tick() as f64;
                for ch in 0..nch {
                    buf[ch][i] = src[ch][i] + m * (buf[ch][i] - src[ch][i]);
                }
            }
            if !self.fade.is_ramping() {
                self.fading = false;
            }
        } else {
            self.chains[self.cur].run(buf, nch, n);
        }
    }

    fn end_block(&mut self) {
        if !self.active {
            return;
        }
        self.chains[self.cur].flush_denormals();
        if !self.fading && self.identity_target() && !self.gliding() {
            self.active = false;
            jump(&mut self.gain, 0.0);
            self.chains[self.cur].reset_state();
        }
    }
}

/// Move a smoother's value to `v` without changing its target.
fn jump(s: &mut OnePoleSmoother, v: f32) {
    let t = s.target();
    s.reset(v);
    s.set_target(t);
}

fn target_sections(t: BandType, band: usize, p: &BandParams, c: &Ctx) -> BandSections {
    band_sections(
        t,
        band,
        p.freq as f64,
        p.gain_db as f64,
        p.q as f64,
        c.fs,
        c.disc,
    )
}

/// X32 strip EQ for one mono or stereo(-linked) strip.
#[derive(Clone, Debug)]
pub struct Eq {
    kind: EqKind,
    params: EqParams,
    bands: [Band; MAX_BANDS],
    ctx: Ctx,
    wet: OnePoleSmoother,
    running: bool,
}

impl Eq {
    /// A block at 48 kHz with the console defaults ([`EqParams::defaults`]).
    pub fn new(kind: EqKind) -> Self {
        let params = EqParams::defaults(kind);
        let mut bands = [Band::new(0, params.bands[0]); MAX_BANDS];
        for (i, b) in bands.iter_mut().enumerate() {
            *b = Band::new(i, params.bands[i]);
        }
        let mut s = Self {
            kind,
            params,
            bands,
            ctx: Ctx {
                fs: 48_000.0,
                disc: DEFAULT_DISCRETISATION,
            },
            wet: OnePoleSmoother::new(0.0, WET_TAU_S, 48_000.0),
            running: false,
        };
        s.prepare(48_000.0);
        s
    }

    pub fn kind(&self) -> EqKind {
        self.kind
    }

    pub fn sample_rate(&self) -> f64 {
        self.ctx.fs
    }

    /// Set the sample rate and reset (settles all smoothers).
    pub fn prepare(&mut self, sample_rate: f64) {
        self.ctx.fs = sample_rate;
        self.wet.set_time(WET_TAU_S, sample_rate);
        for b in &mut self.bands {
            b.set_fs(sample_rate);
        }
        let p = self.params;
        self.set_params(&p);
        self.reset();
    }

    pub fn discretisation(&self) -> Discretisation {
        self.ctx.disc
    }

    /// Switch the discretisation (see the module doc); redesigns and resets.
    pub fn set_discretisation(&mut self, d: Discretisation) {
        self.ctx.disc = d;
        self.reset();
    }

    /// Clear filter state and jump smoothers to their targets.
    pub fn reset(&mut self) {
        self.wet.reset(self.wet.target());
        self.running = self.wet.target() != 0.0;
        let c = self.ctx;
        for b in &mut self.bands[..self.kind.bands()] {
            b.reset(&c);
        }
    }

    pub fn params(&self) -> &EqParams {
        &self.params
    }

    /// Multiply every filter state by `k` (all bands, both cross-fade chains, both channels).
    /// The filters are linear, so after the input was scaled by `g` for a while, scaling the state
    /// by `1/g` is exactly the state for the unscaled input: the strip assembly (X035) calls this
    /// when the dynamics move across the EQ (`dyn/pos`), so the reorder is step-free. RT-safe.
    pub fn scale_state(&mut self, k: f64) {
        if !k.is_finite() || k == 1.0 {
            return;
        }
        for b in &mut self.bands {
            for c in &mut b.chains {
                c.scale_state(k);
            }
        }
    }

    /// Set every parameter (types a band does not accept are ignored, values clamped).
    pub fn set_params(&mut self, p: &EqParams) {
        for (i, b) in p.bands.iter().enumerate().take(self.kind.bands()) {
            self.store_band(i, *b);
        }
        for i in 0..self.kind.bands() {
            self.apply(i);
        }
        self.set_on(p.on);
    }

    /// `eq/on`.
    pub fn set_on(&mut self, on: bool) {
        self.params.on = on;
        let w = if on { 1.0 } else { 0.0 };
        self.wet.set_target(w);
        if on && !self.running {
            // Resume from bypass with fresh state at the target parameters.
            self.running = true;
            let c = self.ctx;
            for b in &mut self.bands[..self.kind.bands()] {
                b.reset(&c);
            }
        }
    }

    /// Set band `band` (0-based). Returns false (and changes nothing) for a band this EQ does not have; a type
    /// the band does not accept keeps the previous type.
    pub fn set_band(&mut self, band: usize, p: BandParams) -> bool {
        if band >= self.kind.bands() {
            return false;
        }
        let old = self.params.bands[band].ty;
        self.store_band(band, p);
        self.apply(band);
        if self.params.bands[band].ty != old {
            if let Some(dep) = self.dependent(band) {
                self.apply(dep);
            }
        }
        true
    }

    /// Set one parameter ([`param`]) to a decoded engineering value. Returns false for unknown parameters.
    pub fn set_param(&mut self, param: u16, value: f32) -> bool {
        if param == param::ON {
            self.set_on(value >= 0.5);
            return true;
        }
        let i = param - 1;
        let band = (i / param::FIELDS) as usize;
        if band >= self.kind.bands() {
            return false;
        }
        let mut p = self.params.bands[band];
        match i % param::FIELDS {
            param::TYPE => {
                if value.is_nan() || value < 0.0 {
                    return false;
                }
                match BandType::from_index(value.round() as usize) {
                    Some(t) => p.ty = t,
                    None => return false,
                }
            }
            param::FREQ => p.freq = value,
            param::GAIN => p.gain_db = value,
            _ => p.q = value,
        }
        self.set_band(band, p)
    }

    fn store_band(&mut self, band: usize, p: BandParams) {
        let mut p = p.clamped();
        if !self.kind.allows(band, p.ty) {
            p.ty = self.params.bands[band].ty;
        }
        self.params.bands[band] = p;
    }

    /// The band whose slot a crossover type on `band` takes over.
    fn dependent(&self, band: usize) -> Option<usize> {
        match (self.kind, band) {
            (EqKind::MainMatrix, 0) => Some(1),
            (EqKind::MainMatrix, 5) => Some(4),
            _ => None,
        }
    }

    /// Effective type of `band` (`None`: taken over by a crossover type on band 1 / 6).
    pub fn effective_type(&self, band: usize) -> Option<BandType> {
        if self.kind == EqKind::MainMatrix {
            let owner = match band {
                1 => Some(0),
                4 => Some(5),
                _ => None,
            };
            if let Some(o) = owner {
                if self.params.bands[o].ty.is_crossover() {
                    return None;
                }
            }
        }
        Some(self.params.bands[band].ty)
    }

    fn apply(&mut self, band: usize) {
        let eff = self.effective_type(band);
        let p = self.params.bands[band];
        let c = self.ctx;
        self.bands[band].set(eff, p, &c);
    }

    /// Process one block in place: mono (`right == None`) or stereo-linked.
    pub fn process(&mut self, left: &mut [f32], right: Option<&mut [f32]>) {
        if !self.running {
            return;
        }
        let nb = self.kind.bands();
        let c = self.ctx;
        let mut buf: Buf = [[0.0; SUB_BLOCK]; 2];
        let mut right = right;
        let nch = 1 + right.is_some() as usize;
        let len = left.len();
        let mut pos = 0;
        while pos < len {
            let n = (len - pos).min(SUB_BLOCK);
            let l = &mut left[pos..pos + n];
            for i in 0..n {
                buf[0][i] = l[i] as f64;
            }
            if let Some(r) = right.as_deref_mut() {
                for i in 0..n {
                    buf[1][i] = r[pos + i] as f64;
                }
            }
            for b in &mut self.bands[..nb] {
                b.process(&mut buf, nch, n, &c);
            }
            let full = self.wet.target() == 1.0 && self.wet.is_settled(1e-7);
            if full {
                for i in 0..n {
                    l[i] = buf[0][i] as f32;
                }
                if let Some(r) = right.as_deref_mut() {
                    for i in 0..n {
                        r[pos + i] = buf[1][i] as f32;
                    }
                }
            } else {
                for i in 0..n {
                    let m = self.wet.tick() as f64;
                    let d = l[i] as f64;
                    l[i] = (d + m * (buf[0][i] - d)) as f32;
                    if let Some(r) = right.as_deref_mut() {
                        let d = r[pos + i] as f64;
                        r[pos + i] = (d + m * (buf[1][i] - d)) as f32;
                    }
                }
            }
            pos += n;
        }
        for b in &mut self.bands[..nb] {
            b.end_block();
        }
        if self.wet.target() == 0.0 && self.wet.is_settled(1e-6) {
            self.wet.reset(0.0);
            self.running = false;
        }
    }

    /// Biquads of band `band` at its target parameters (empty when silent).
    pub fn band_target_sections(&self, band: usize) -> BandSections {
        match self.effective_type(band) {
            Some(t) if band < self.kind.bands() => {
                target_sections(t, band, &self.params.bands[band], &self.ctx)
            }
            _ => BandSections::EMPTY,
        }
    }

    /// Analytic response at `f` Hz of the target settings (identity when off). Not RT-relevant.
    pub fn response(&self, f: f64) -> Complex {
        if !self.params.on {
            return Complex::new(1.0, 0.0);
        }
        (0..self.kind.bands()).fold(Complex::new(1.0, 0.0), |acc, b| {
            acc * self.band_target_sections(b).response(self.ctx.fs, f)
        })
    }

    pub fn magnitude_db(&self, f: f64) -> f64 {
        self.response(f).db()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn impulse(eq: &mut Eq, n: usize, stereo: bool) -> (Vec<f64>, Vec<f64>) {
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        l[0] = 1.0;
        r[0] = 0.5;
        for (cl, cr) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
            eq.process(cl, if stereo { Some(cr) } else { None });
        }
        (
            l.iter().map(|&x| x as f64).collect(),
            r.iter().map(|&x| x as f64).collect(),
        )
    }

    fn dtft_db(h: &[f64], f: f64) -> f64 {
        x32_dsp::dtft(h, 2.0 * core::f64::consts::PI * f / FS).db()
    }

    fn eq_on(kind: EqKind, bands: &[(usize, BandParams)]) -> Eq {
        let mut eq = Eq::new(kind);
        let mut p = EqParams::defaults(kind);
        p.on = true;
        for &(i, b) in bands {
            p.bands[i] = b;
        }
        eq.set_params(&p);
        eq.reset();
        eq
    }

    #[test]
    fn kinds_and_types() {
        assert_eq!(EqKind::Input.bands(), 4);
        assert_eq!(EqKind::Bus.bands(), 6);
        assert!(EqKind::MainMatrix.allows(0, BandType::Bs24));
        assert!(EqKind::MainMatrix.allows(5, BandType::Lr24));
        assert!(!EqKind::MainMatrix.allows(2, BandType::Bu6));
        assert!(!EqKind::Bus.allows(0, BandType::Bu6));
        assert!(!EqKind::Input.allows(4, BandType::Peq));
        for (i, t) in BandType::ALL.iter().enumerate() {
            assert_eq!(BandType::from_index(i), Some(*t));
            assert_eq!(BandType::from_key(t.key()), Some(*t));
            assert_eq!(*t as usize, i);
        }
        assert_eq!(BandType::from_index(14), None);
    }

    #[test]
    fn default_is_identity_and_off() {
        let mut eq = Eq::new(EqKind::Bus);
        let (h, _) = impulse(&mut eq, 256, false);
        assert_eq!(h[0], 1.0);
        assert!(h[1..].iter().all(|&x| x == 0.0));
        // on, all gains 0 dB: still exact identity (bands inactive)
        eq.set_on(true);
        eq.reset();
        let (h, _) = impulse(&mut eq, 256, false);
        assert_eq!(h[0], 1.0);
        assert!(h[1..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn processed_matches_analytic_mono_and_stereo() {
        use BandType::*;
        let cases: [(EqKind, Vec<(usize, BandParams)>); 3] = [
            (
                EqKind::Input,
                vec![
                    (0, BandParams::new(LCut, 80.0, 0.0, 2.0)),
                    (1, BandParams::new(Veq, 400.0, 9.0, 1.5)),
                    (2, BandParams::new(Peq, 3000.0, -6.0, 4.0)),
                    (3, BandParams::new(HShv, 8000.0, 4.0, 2.0)),
                ],
            ),
            (
                EqKind::Bus,
                vec![
                    (0, BandParams::new(LShv, 100.0, -5.0, 2.0)),
                    (5, BandParams::new(HCut, 12_000.0, 0.0, 2.0)),
                    (3, BandParams::new(Veq, 2000.0, -12.0, 0.7)),
                ],
            ),
            (
                EqKind::MainMatrix,
                vec![
                    (0, BandParams::new(Bs24, 60.0, 0.0, 2.0)),
                    (1, BandParams::new(Peq, 500.0, 12.0, 1.0)), // taken over: silent
                    (2, BandParams::new(Peq, 1000.0, 6.0, 1.0)),
                    (5, BandParams::new(Lr24, 15_000.0, 0.0, 2.0)),
                ],
            ),
        ];
        for (kind, bands) in cases {
            for stereo in [false, true] {
                let mut eq = eq_on(kind, &bands);
                let (l, r) = impulse(&mut eq, 1 << 15, stereo);
                for f in [30.0, 100.0, 500.0, 1000.0, 3000.0, 10_000.0, 18_000.0] {
                    let want = eq.magnitude_db(f);
                    if want < -80.0 {
                        continue;
                    }
                    let got = dtft_db(&l, f);
                    assert!((got - want).abs() < 0.01, "{kind:?} {f}: {got} vs {want}");
                    if stereo {
                        let got_r = dtft_db(&r, f) - 20.0 * 0.5f64.log10();
                        assert!((got_r - want).abs() < 0.01, "{kind:?} R {f}");
                    }
                }
            }
        }
    }

    #[test]
    fn crossover_takes_over_neighbour_slot() {
        let mut eq = eq_on(
            EqKind::MainMatrix,
            &[
                (1, BandParams::new(BandType::Peq, 500.0, 12.0, 1.0)),
                (4, BandParams::new(BandType::Peq, 5000.0, -12.0, 1.0)),
            ],
        );
        assert!((eq.magnitude_db(500.0) - 12.0).abs() < 0.3);
        assert!(eq.set_param(param::band(0, param::TYPE), BandType::Bu12 as usize as f32));
        assert_eq!(eq.effective_type(1), None);
        assert!(eq.magnitude_db(500.0).abs() < 0.3);
        assert!(eq.set_param(param::band(5, param::TYPE), BandType::Bu6 as usize as f32));
        assert_eq!(eq.effective_type(4), None);
        // back to a band type: band 2 returns
        assert!(eq.set_param(param::band(0, param::TYPE), BandType::LShv as usize as f32));
        assert_eq!(eq.effective_type(1), Some(BandType::Peq));
        assert!((eq.magnitude_db(500.0) - 12.0).abs() < 0.3);
        // crossover types are refused on bus / input EQs and on bands 2..5
        let mut bus = Eq::new(EqKind::Bus);
        bus.set_param(param::band(0, param::TYPE), BandType::Bu24 as usize as f32);
        assert_eq!(bus.params().bands[0].ty, BandType::LShv);
        eq.set_param(param::band(2, param::TYPE), BandType::Bu24 as usize as f32);
        assert_eq!(eq.params().bands[2].ty, BandType::Peq);
        assert!(!eq.set_param(param::band(6, param::FREQ), 100.0));
        assert!(!Eq::new(EqKind::Input).set_param(param::band(4, param::GAIN), 3.0));
    }

    #[test]
    fn ignored_parameters() {
        // shelves ignore q; cuts and crossovers ignore g and q
        let f = 1000.0;
        for (t, band) in [
            (BandType::LShv, 0),
            (BandType::HShv, 0),
            (BandType::LCut, 0),
            (BandType::HCut, 0),
            (BandType::Bs24, 0),
            (BandType::Bu18, 5),
        ] {
            let g = if t.uses_gain() { 6.0 } else { 0.0 };
            let a = band_sections(t, band, f, g, 0.3, FS, Discretisation::Bilinear);
            let b = band_sections(t, band, f, g, 10.0, FS, Discretisation::Bilinear);
            assert_eq!(a, b, "{t:?} q");
            if !t.uses_gain() {
                let c = band_sections(t, band, f, -12.0, 10.0, FS, Discretisation::Bilinear);
                assert_eq!(a, c, "{t:?} g");
            }
        }
        // sanity values (X007): shelf +6 dB = +3.96 at f; BU = -3.01, LR = -6.02, BS12 = -4.77 at f
        let at = |t, band, g| {
            band_sections(t, band, f, g, 2.0, FS, Discretisation::Bilinear)
                .response(FS, f)
                .db()
        };
        assert!((at(BandType::LShv, 0, 6.0) - 3.96).abs() < 0.01);
        assert!((at(BandType::Bu24, 0, 0.0) + 3.01).abs() < 0.01);
        assert!((at(BandType::Lr24, 5, 0.0) + 6.02).abs() < 0.01);
        assert!((at(BandType::Bs12, 5, 0.0) + 4.77).abs() < 0.01);
    }

    /// Largest sample-to-sample jump of the output relative to a smooth sine input, while a parameter moves.
    fn max_step(mut f: impl FnMut(&mut Eq, usize), eq: &mut Eq) -> f64 {
        let n = 48_000;
        let w = 2.0 * core::f64::consts::PI * 100.0 / FS;
        let mut prev = 0.0f64;
        let mut worst = 0.0f64;
        let mut buf = [0.0f32; 64];
        for blk in 0..n / 64 {
            f(eq, blk);
            for (i, x) in buf.iter_mut().enumerate() {
                *x = (0.25 * ((blk * 64 + i) as f64 * w).sin()) as f32;
            }
            eq.process(&mut buf, None);
            for &y in &buf {
                if blk > 2 {
                    worst = worst.max((y as f64 - prev).abs());
                }
                prev = y as f64;
            }
        }
        worst
    }

    #[test]
    fn automation_is_click_free() {
        // a 100 Hz sine at 0.25 moves at most 0.0033 per sample; a gain/freq/type change must not add steps
        let base = 2.0 * core::f64::consts::PI * 100.0 / FS * 0.25;
        let mut eq = eq_on(
            EqKind::Bus,
            &[(0, BandParams::new(BandType::Peq, 100.0, 0.0, 1.0))],
        );
        let s = max_step(
            |eq, blk| {
                let g = if (blk / 50) % 2 == 0 { 15.0 } else { -15.0 };
                eq.set_param(param::band(0, param::GAIN), g);
                eq.set_param(
                    param::band(0, param::FREQ),
                    if (blk / 37) % 2 == 0 { 60.0 } else { 400.0 },
                );
            },
            &mut eq,
        );
        assert!(s < base * 6.0, "gain/freq automation step {s} vs {base}");
        let s = max_step(
            |eq, blk| {
                if blk % 40 == 0 {
                    let t = [BandType::Peq, BandType::LCut, BandType::LShv, BandType::Veq]
                        [(blk / 40) % 4];
                    eq.set_param(param::band(0, param::TYPE), t as usize as f32);
                    eq.set_param(param::band(0, param::GAIN), 12.0);
                }
                if blk % 70 == 0 {
                    eq.set_on((blk / 70) % 2 == 0);
                }
            },
            &mut eq,
        );
        assert!(s < base * 6.0, "type/on switching step {s} vs {base}");
    }

    #[test]
    fn glide_reaches_exact_target() {
        let mut eq = eq_on(
            EqKind::Input,
            &[(1, BandParams::new(BandType::Peq, 1000.0, 3.0, 2.0))],
        );
        eq.set_band(1, BandParams::new(BandType::Peq, 2500.0, -9.0, 0.7));
        let mut buf = [0.0f32; 64];
        for _ in 0..400 {
            eq.process(&mut buf, None);
        }
        // settled: the running chain equals the target design exactly
        let b = &eq.bands[1];
        assert!(!b.gliding() && !b.fading);
        let t = eq.band_target_sections(1);
        assert_eq!(b.chains[b.cur].secs[0].c, carr(&t.coeffs[0]));
        // back to 0 dB: band goes idle
        eq.set_param(param::band(1, param::GAIN), 0.0);
        for _ in 0..400 {
            eq.process(&mut buf, None);
        }
        assert!(!eq.bands[1].active);
    }

    #[test]
    fn matched_discretisation_switch() {
        let mut eq = eq_on(
            EqKind::Bus,
            &[(4, BandParams::new(BandType::Peq, 12_000.0, 12.0, 1.0))],
        );
        assert_eq!(eq.discretisation(), DEFAULT_DISCRETISATION);
        let analog = x32_dsp::design::proto::peak(1.0, 12.0)
            .response(16_000.0 / 12_000.0)
            .db();
        let bil = eq.magnitude_db(16_000.0);
        eq.set_discretisation(Discretisation::Matched);
        let mat = eq.magnitude_db(16_000.0);
        assert!(
            (mat - analog).abs() < (bil - analog).abs(),
            "{mat} {bil} {analog}"
        );
        let (h, _) = impulse(&mut eq, 1 << 14, false);
        assert!((dtft_db(&h, 16_000.0) - mat).abs() < 0.01);
    }

    #[test]
    fn param_numbering() {
        assert_eq!(param::band(0, param::TYPE), 1);
        assert_eq!(param::band(5, param::Q), 24);
        assert_eq!(param::COUNT, 25);
        let mut eq = Eq::new(EqKind::Input);
        assert!(eq.set_param(param::band(3, param::Q), 50.0));
        assert_eq!(eq.params().bands[3].q, Q_MAX);
        assert!(eq.set_param(param::band(3, param::FREQ), 5.0));
        assert_eq!(eq.params().bands[3].freq, FREQ_MIN_HZ);
        assert!(!eq.set_param(param::band(3, param::TYPE), 99.0));
        assert!(!eq.set_param(param::band(3, param::TYPE), f32::NAN));
        assert!(eq.set_param(param::ON, 1.0));
        assert!(eq.params().on);
    }
}
