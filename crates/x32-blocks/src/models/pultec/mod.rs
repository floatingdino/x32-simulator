//! FX family F9 (X041i): the Pultec family, `P1A` / `P1A2` (Stereo / Dual Xtec EQ1, Pultec
//! EQP-1A program equalizer) and `PQ5` / `PQ5S` (Stereo / Dual Xtec EQ5, Pultec MEQ-5 midrange
//! equalizer).
//!
//! Forked from wing-simulator wing-blocks @ 957b406: `models/eq_alt/pulsar.rs` (PULSAR = EQP-1A +
//! MEQ-5, a port of WING-Edit's passive-network coefficient code) split into the two X32 units
//! ([`network`]), and the runtime of `models/eq_alt/mod.rs` (float64 TDF-II sections, 20 ms knob
//! glides redesigned every [`SUB_BLOCK`] samples with per-sample coefficient ramps, 10 ms
//! crossfades for selector changes).
//!
//! | type | positions (schema) | built as |
//! |---|---|---|
//! | `P1A` | On, Gain -12..+12 dB, LoBoost 0..10, LoFreq 20/30/60/100, LoAtten 0..10, HiWidth 0..10, HiBoost 0..10, HiFreq 3k..16k, HiAtten 0..10, HiAttenF 5k/10k/20k, Transf | stereo [`Xtec`] (EQ1) in a [`Shell`] |
//! | `P1A2` | the 11 for A, then for B | dual, `HalfMap::Split(11)` |
//! | `PQ5` | On, Gain, LoFreq 200..1000, LoBoost 0..10, MidFreq 200..7k, MidCut 0..10, HiFreq 1k5..5k, HiBoost 0..10, Transf | stereo [`Xtec`] (EQ5) in a [`Shell`] |
//! | `PQ5S` | the 9 for A, then for B | dual, `HalfMap::Split(9)` |
//!
//! Signal path per channel: passive network (3 sections, [`network`]) -> make-up `Gain`
//! (smoothed, 20 ms) -> output transformer (`Transf`). `On = OFF` is the vcomp [`Shell`]'s
//! true bypass (10 ms fade, then bit-exact dry, the core not run).
//!
//! **Colour.** WING's PULSAR is purely linear (wing-blocks `eq_alt` module docs: no tube or
//! transformer stage in WING-Edit's coefficient code), so the X32's `Transf` switch has no WING
//! counterpart. Modelled here \[H] after the hardware's output transformer + tube make-up stage
//! (models.md 8.9: "LF saturation, HF roll-off"): the flux-carrying low band (one-pole low-pass at
//! [`XF_FLUX_HZ`]) goes through a slightly biased tanh with unity small-signal slope (odd + a
//! little even distortion that grows towards low frequencies, as core flux does), then a gentle
//! first-order HF shelf ([`XF_HF_DB`] above ~[`XF_HF_HZ`]) and a [`XF_DC_HZ`] DC blocker. It is
//! gain-staged to unity: at 1 kHz small-signal the transformer is within 0.01 dB of 0 dB, so
//! switching `Transf` at neutral knobs changes only the LF distortion and the top-octave tilt.
//! THD at -10 dBFS, 50 Hz: ~0.4 % (acceptance: < 1 %). Harmonics stay far below Nyquist (the
//! shaper sees only the low band), so no oversampling is needed. `Transf` changes crossfade over
//! 10 ms (the transformer always runs).
//!
//! Latency 0. No gain reduction / meter words (the rack's default GR words read 1.0).

pub mod network;

use x32_dsp::design::shelf1;
use x32_dsp::smooth::one_pole_coeff;
use x32_dsp::Complex;

use crate::fx::{Build, HalfMap, ModelEntry, ParamBank, TypeSpec};
use crate::models::vcomp::{Core, Shell};
use network::{Bq, Ctx, Eq1Knobs, Eq5Knobs, SECTIONS, UNITY};

/// Coefficient redesign interval while a knob glides (samples).
pub const SUB_BLOCK: usize = 16;
/// Knob glide time constant (s).
pub const PARAM_TAU_S: f64 = 0.02;
/// Selector (frequency switch) crossfade (s).
pub const XFADE_S: f64 = 0.01;
/// Make-up gain smoothing time constant (s).
pub const GAIN_TAU_S: f64 = 0.02;
/// `Transf` on/off crossfade (s).
pub const XF_FADE_S: f64 = 0.01;
/// Transformer: corner of the flux (low) band that saturates (Hz) \[H].
pub const XF_FLUX_HZ: f64 = 150.0;
/// Transformer: tanh drive of the flux band \[H].
pub const XF_DRIVE: f64 = 0.63;
/// Transformer: bias of the tanh (even harmonics, tube make-up asymmetry) \[H].
pub const XF_BIAS: f64 = 0.05;
/// Transformer: HF roll-off shelf corner (Hz) and asymptotic gain (dB) \[H].
pub const XF_HF_HZ: f64 = 20_000.0;
pub const XF_HF_DB: f64 = -0.35;
/// Transformer: DC blocker corner (Hz).
pub const XF_DC_HZ: f64 = 3.0;

/// Knob slots per unit (internal order, see [`Unit`]).
const NK: usize = 8;

/// The two Pultec units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// Xtec EQ1 (EQP-1A). Knob slots: LoBoost, LoAtten, LoFreq*, HiWidth, HiBoost, HiFreq*,
    /// HiAtten, HiAttenF* (* = selector index).
    Eq1,
    /// Xtec EQ5 (MEQ-5). Knob slots: LoFreq*, LoBoost, MidFreq*, MidCut, HiFreq*, HiBoost.
    Eq5,
}

/// Low frequency selector values of the EQ1 (Hz; every selector arrives as its number in Hz).
pub const EQ1_LO_FREQS: [f32; 4] = [20.0, 30.0, 60.0, 100.0];
/// High boost selector values of the EQ1 (Hz).
pub const EQ1_HI_FREQS: [f32; 7] = [3e3, 4e3, 5e3, 8e3, 10e3, 12e3, 16e3];
/// High attenuation selector values of the EQ1 (Hz).
pub const EQ1_HATT_FREQS: [f32; 3] = [5e3, 10e3, 20e3];
/// Low peak selector values of the EQ5 (Hz; the pipeline delivers the number).
pub const EQ5_LO_FREQS: [f32; 5] = [200.0, 300.0, 500.0, 700.0, 1000.0];
/// Dip selector values of the EQ5 (Hz).
pub const EQ5_MID_FREQS: [f32; 11] = [
    200.0, 300.0, 500.0, 700.0, 1e3, 1.5e3, 2e3, 3e3, 4e3, 5e3, 7e3,
];
/// High peak selector values of the EQ5 (Hz).
pub const EQ5_HI_FREQS: [f32; 5] = [1.5e3, 2e3, 3e3, 4e3, 5e3];

impl Unit {
    fn discrete(self, i: usize) -> bool {
        match self {
            Unit::Eq1 => matches!(i, 2 | 5 | 7),
            Unit::Eq5 => matches!(i, 0 | 2 | 4),
        }
    }

    /// Position of `Gain` and `Transf` in the type (half) layout.
    fn gain_transf(self) -> (u16, u16) {
        match self {
            Unit::Eq1 => (1, 10),
            Unit::Eq5 => (1, 8),
        }
    }

    /// Knob slots from the parameter bank (schema positions -> internal order; every selector's
    /// tokens are numbers, so the pipeline delivers Hz and [`nearest`] finds the switch step).
    fn knobs(self, p: &ParamBank) -> [f32; NK] {
        let sel = |pos: u16, tab: &[f32]| nearest(tab, p.get(pos)) as f32;
        match self {
            Unit::Eq1 => [
                p.get(2),
                p.get(4),
                sel(3, &EQ1_LO_FREQS),
                p.get(5),
                p.get(6),
                sel(7, &EQ1_HI_FREQS),
                p.get(8),
                sel(9, &EQ1_HATT_FREQS),
            ],
            Unit::Eq5 => [
                sel(2, &EQ5_LO_FREQS),
                p.get(3),
                sel(4, &EQ5_MID_FREQS),
                p.get(5),
                sel(6, &EQ5_HI_FREQS),
                p.get(7),
                0.0,
                0.0,
            ],
        }
    }

    fn design(self, ctx: &Ctx, k: &[f32; NK], out: &mut [Bq; SECTIONS]) {
        match self {
            Unit::Eq1 => network::design_eq1(
                ctx,
                &Eq1Knobs {
                    lo_boost: k[0],
                    lo_atten: k[1],
                    lo_freq: k[2] as usize,
                    hi_width: k[3],
                    hi_boost: k[4],
                    hi_freq: k[5] as usize,
                    hi_atten: k[6],
                    hi_atten_freq: k[7] as usize,
                },
                out,
            ),
            Unit::Eq5 => network::design_eq5(
                ctx,
                &Eq5Knobs {
                    lo_freq: k[0] as usize,
                    lo_boost: k[1],
                    mid_freq: k[2] as usize,
                    mid_cut: k[3],
                    hi_freq: k[4] as usize,
                    hi_boost: k[5],
                },
                out,
            ),
        }
    }
}

/// Index of the table entry nearest to `v`.
fn nearest(tab: &[f32], v: f32) -> usize {
    let mut best = 0;
    for (i, &t) in tab.iter().enumerate() {
        if (t - v).abs() < (tab[best] - v).abs() {
            best = i;
        }
    }
    best
}

// ---- section runtime (forked from wing-blocks eq_alt/mod.rs) ----------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Sec {
    c: [f64; 5],
    d: [f64; 5],
    t: [f64; 5],
    s: [[f64; 2]; 2],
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
    secs: [Sec; SECTIONS],
    ramping: bool,
}

impl Chain {
    fn load(&mut self, q: &[Bq; SECTIONS]) {
        self.ramping = false;
        for (sec, c) in self.secs.iter_mut().zip(q) {
            sec.c = c.map(f64::from);
            sec.t = sec.c;
        }
    }

    fn ramp_to(&mut self, q: &[Bq; SECTIONS], n: usize) {
        let inv = 1.0 / n as f64;
        for (sec, c) in self.secs.iter_mut().zip(q) {
            sec.t = c.map(f64::from);
            for k in 0..5 {
                sec.d[k] = (sec.t[k] - sec.c[k]) * inv;
            }
        }
        self.ramping = true;
    }

    fn clear(&mut self) {
        for sec in &mut self.secs {
            sec.s = [[0.0; 2]; 2];
        }
    }

    /// One sample of lane 0 and, when `two`, lane 1.
    #[inline(always)]
    fn sample(&mut self, l: f64, r: f64, two: bool) -> (f64, f64) {
        let (mut l, mut r) = (l, r);
        let ramp = self.ramping;
        for sec in &mut self.secs {
            if ramp {
                for k in 0..5 {
                    sec.c[k] += sec.d[k];
                }
            }
            let [s0, s1] = &mut sec.s;
            l = tick(&sec.c, s0, l);
            if two {
                r = tick(&sec.c, s1, r);
            }
        }
        (l, r)
    }

    fn end_ramp(&mut self) {
        if self.ramping {
            for sec in &mut self.secs {
                sec.c = sec.t;
            }
            self.ramping = false;
        }
    }

    fn flush_denormals(&mut self) {
        for sec in &mut self.secs {
            for s in sec.s.iter_mut().flatten() {
                if s.abs() < 1e-25 {
                    *s = 0.0;
                }
            }
        }
    }

    fn response(&self, fs: f64, f: f64) -> Complex {
        let w = 2.0 * core::f64::consts::PI * f / fs;
        let z1 = Complex::new(w.cos(), -w.sin());
        let z2 = z1 * z1;
        let one = Complex::new(1.0, 0.0);
        let mut h = one;
        for sec in &self.secs {
            let c = &sec.t;
            h = h
                * ((Complex::new(c[0], 0.0) + z1 * c[1] + z2 * c[2])
                    / (one + z1 * c[3] + z2 * c[4]));
        }
        h
    }
}

// ---- output transformer -----------------------------------------------------------------------

/// Output transformer + tube make-up colour of one channel (module docs) \[H].
#[derive(Clone, Copy, Debug, Default)]
struct Xfmr {
    flux: f64,
    shelf_s: f64,
    dc_x1: f64,
    dc_y1: f64,
}

/// Fixed transformer coefficients (per sample rate).
#[derive(Clone, Copy, Debug)]
struct XfCoefs {
    flux_a: f64,
    sh: [f64; 3],
    dc_r: f64,
    t0: f64,
    inv_slope: f64,
}

impl XfCoefs {
    fn new(fs: f64) -> Self {
        let sh = shelf1(fs, XF_HF_HZ, XF_HF_HZ * 10f64.powf(XF_HF_DB / 20.0), 1.0);
        let t0 = (XF_DRIVE * XF_BIAS).tanh();
        Self {
            flux_a: 1.0 - (-2.0 * core::f64::consts::PI * XF_FLUX_HZ / fs).exp(),
            // shelf1 HF gain is fp/fz: fz = XF_HF_HZ, fp lower -> HF loss of XF_HF_DB
            sh: [sh.b0, sh.b1, sh.a1],
            dc_r: (-2.0 * core::f64::consts::PI * XF_DC_HZ / fs).exp(),
            t0,
            inv_slope: 1.0 / (XF_DRIVE * (1.0 - t0 * t0)),
        }
    }

    /// The saturating curve: unity slope at 0, `f(0) = 0`.
    #[inline(always)]
    fn sat(&self, u: f64) -> f64 {
        ((XF_DRIVE * (u + XF_BIAS)).tanh() - self.t0) * self.inv_slope
    }

    /// Small-signal (linear) response.
    fn response(&self, fs: f64, f: f64) -> Complex {
        let w = 2.0 * core::f64::consts::PI * f / fs;
        let z1 = Complex::new(w.cos(), -w.sin());
        let one = Complex::new(1.0, 0.0);
        let sh = (Complex::new(self.sh[0], 0.0) + z1 * self.sh[1]) / (one + z1 * self.sh[2]);
        let dc = (one - z1) / (one - z1 * self.dc_r);
        sh * dc
    }
}

impl Xfmr {
    #[inline(always)]
    fn tick(&mut self, c: &XfCoefs, x: f64) -> f64 {
        self.flux += c.flux_a * (x - self.flux);
        let u = x + (c.sat(self.flux) - self.flux);
        // first-order shelf, TDF-II
        let y = c.sh[0] * u + self.shelf_s;
        self.shelf_s = c.sh[1] * u - c.sh[2] * y;
        // DC blocker
        let o = y - self.dc_x1 + c.dc_r * self.dc_y1;
        self.dc_x1 = y;
        self.dc_y1 = o;
        o
    }

    fn flush(&mut self) {
        for s in [
            &mut self.flux,
            &mut self.shelf_s,
            &mut self.dc_x1,
            &mut self.dc_y1,
        ] {
            if s.abs() < 1e-25 {
                *s = 0.0;
            }
        }
    }
}

// ---- the unit ---------------------------------------------------------------------------------

/// One Xtec EQ1 / EQ5 (one or two channels): passive network, make-up gain, transformer. The
/// [`Shell`] around it handles `On`.
pub struct Xtec {
    unit: Unit,
    ctx: Ctx,
    fs: f64,
    target: [f32; NK],
    cur: [f32; NK],
    dirty: bool,
    smooth_a: f32,
    chains: [Chain; 2],
    active: usize,
    fade_pos: usize,
    fade_len: usize,
    fading: bool,
    scratch: [Bq; SECTIONS],
    gain: f64,
    gain_target: f64,
    gain_a: f64,
    xf_on: bool,
    xf_mix: f64,
    xf_step: f64,
    xc: XfCoefs,
    xf: [Xfmr; 2],
}

impl Xtec {
    /// A unit at `fs` (flat knobs until the first `apply`).
    pub fn new(unit: Unit, fs: f64) -> Self {
        let mut s = Self {
            unit,
            ctx: Ctx::new(fs),
            fs,
            target: [0.0; NK],
            cur: [0.0; NK],
            dirty: false,
            smooth_a: (1.0 - one_pole_coeff(PARAM_TAU_S, fs / SUB_BLOCK as f64)) as f32,
            chains: [Chain::default(); 2],
            active: 0,
            fade_pos: 0,
            fade_len: ((XFADE_S * fs) as usize).max(1),
            fading: false,
            scratch: [UNITY; SECTIONS],
            gain: 1.0,
            gain_target: 1.0,
            gain_a: 1.0 - one_pole_coeff(GAIN_TAU_S, fs),
            xf_on: true,
            xf_mix: 1.0,
            xf_step: 1.0 / (XF_FADE_S * fs).max(1.0),
            xc: XfCoefs::new(fs),
            xf: [Xfmr::default(); 2],
        };
        s.snap();
        s
    }

    /// Which unit.
    pub fn unit(&self) -> Unit {
        self.unit
    }

    /// The network's sections for the staged knobs (no smoothing).
    pub fn design_now(&self) -> [Bq; SECTIONS] {
        let mut q = [UNITY; SECTIONS];
        self.unit.design(&self.ctx, &self.target, &mut q);
        q
    }

    /// Small-signal response at `f` Hz of the targeted settings: network x gain x (transformer's
    /// linear part when `Transf` is on).
    pub fn response(&self, f: f64) -> Complex {
        let h = self.chains[self.active].response(self.fs, f) * self.gain_target;
        if self.xf_on {
            h * self.xc.response(self.fs, f)
        } else {
            h
        }
    }

    /// `20 log10 |response(f)|`.
    pub fn magnitude_db(&self, f: f64) -> f64 {
        self.response(f).db()
    }

    fn redesign(&mut self) {
        self.unit.design(&self.ctx, &self.cur, &mut self.scratch);
    }

    fn snap(&mut self) {
        self.cur = self.target;
        self.redesign();
        let s = self.scratch;
        self.chains[self.active].load(&s);
        self.fading = false;
        self.dirty = false;
    }

    fn control(&mut self, n: usize) {
        if !self.dirty {
            return;
        }
        let mut discrete = false;
        let mut gliding = false;
        for i in 0..NK {
            if self.cur[i] == self.target[i] {
                continue;
            }
            if self.unit.discrete(i) {
                self.cur[i] = self.target[i];
                discrete = true;
            } else {
                let d = self.target[i] - self.cur[i];
                if d.abs() < 1e-3 {
                    self.cur[i] = self.target[i];
                } else {
                    self.cur[i] += d * self.smooth_a;
                    gliding = true;
                }
            }
        }
        self.redesign();
        let s = self.scratch;
        if discrete {
            // the new chain continues from the old chain's state; crossfade old -> new
            let old = self.active;
            let new = 1 - old;
            self.chains[old].end_ramp();
            self.chains[new] = self.chains[old];
            self.chains[new].load(&s);
            self.active = new;
            self.fading = true;
            self.fade_pos = 0;
        } else {
            self.chains[self.active].ramp_to(&s, n);
        }
        self.dirty = gliding || self.cur != self.target;
    }

    fn run(&mut self, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let two = r.is_some();
        let n = l.len();
        let mut pos = 0;
        while pos < n {
            let len = SUB_BLOCK.min(n - pos);
            self.control(len);
            let inv = 1.0 / self.fade_len as f64;
            for i in pos..pos + len {
                let xl = l[i] as f64;
                let xr = r.as_deref().map_or(0.0, |r| r[i] as f64);
                let (a, b) = (self.active, 1 - self.active);
                let (mut yl, mut yr) = self.chains[a].sample(xl, xr, two);
                if self.fading {
                    let (ol, or) = self.chains[b].sample(xl, xr, two);
                    let g = (self.fade_pos as f64 * inv).min(1.0);
                    self.fade_pos += 1;
                    yl = ol + (yl - ol) * g;
                    yr = or + (yr - or) * g;
                }
                if self.gain != self.gain_target {
                    self.gain += (self.gain_target - self.gain) * self.gain_a;
                    if (self.gain - self.gain_target).abs() < 1e-7 {
                        self.gain = self.gain_target;
                    }
                }
                yl *= self.gain;
                yr *= self.gain;
                let target = if self.xf_on { 1.0 } else { 0.0 };
                if self.xf_mix != target {
                    self.xf_mix = if self.xf_mix < target {
                        (self.xf_mix + self.xf_step).min(1.0)
                    } else {
                        (self.xf_mix - self.xf_step).max(0.0)
                    };
                }
                let tl = self.xf[0].tick(&self.xc, yl);
                yl += (tl - yl) * self.xf_mix;
                l[i] = yl as f32;
                if let Some(r) = r.as_deref_mut() {
                    let tr = self.xf[1].tick(&self.xc, yr);
                    yr += (tr - yr) * self.xf_mix;
                    r[i] = yr as f32;
                }
            }
            if self.fading && self.fade_pos >= self.fade_len {
                self.fading = false;
            }
            for c in &mut self.chains {
                c.end_ramp();
            }
            pos += len;
        }
        self.chains[self.active].flush_denormals();
        for x in &mut self.xf {
            x.flush();
        }
    }
}

impl Core for Xtec {
    fn apply(&mut self, p: &ParamBank) {
        let k = self.unit.knobs(p);
        if k != self.target {
            self.target = k;
            self.dirty = true;
        }
        let (g, t) = self.unit.gain_transf();
        let db = p.get(g).clamp(-12.0, 12.0) as f64;
        self.gain_target = 10f64.powf(db / 20.0);
        self.xf_on = p.on(t);
    }

    fn reset(&mut self) {
        for c in &mut self.chains {
            c.clear();
        }
        self.snap();
        self.gain = self.gain_target;
        self.xf_mix = if self.xf_on { 1.0 } else { 0.0 };
        self.xf = [Xfmr::default(); 2];
    }

    fn process(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        self.run(l, r);
    }

    fn gr_db(&self) -> f32 {
        0.0
    }
}

/// A stereo unit of type `token` (`P1A` / `PQ5`). Allocates.
pub fn stereo(unit: Unit, token: &str, fs: f64, max_block: usize) -> Shell<Xtec> {
    let spec = TypeSpec::by_token(token).expect("Pultec token");
    Shell::new(
        ParamBank::new(spec),
        Xtec::new(unit, fs),
        true,
        fs,
        max_block,
    )
}

/// One half of dual type `token` (`P1A2` / `PQ5S`). Allocates.
pub fn half(unit: Unit, token: &str, fs: f64, max_block: usize) -> Shell<Xtec> {
    let spec = TypeSpec::by_token(token).expect("Pultec token");
    Shell::new(
        ParamBank::half(spec),
        Xtec::new(unit, fs),
        false,
        fs,
        max_block,
    )
}

/// Registry entry of `P1A` (Stereo Xtec EQ1).
pub const P1A: ModelEntry = ModelEntry {
    token: "P1A",
    build: Build::Stereo(|fs, mb| Box::new(stereo(Unit::Eq1, "P1A", fs, mb))),
};

/// Registry entry of `P1A2` (Dual Xtec EQ1).
pub const P1A2: ModelEntry = ModelEntry {
    token: "P1A2",
    build: Build::Dual {
        half: |fs, mb| Box::new(half(Unit::Eq1, "P1A2", fs, mb)),
        map: HalfMap::Split(11),
    },
};

/// Registry entry of `PQ5` (Stereo Xtec EQ5).
pub const PQ5: ModelEntry = ModelEntry {
    token: "PQ5",
    build: Build::Stereo(|fs, mb| Box::new(stereo(Unit::Eq5, "PQ5", fs, mb))),
};

/// Registry entry of `PQ5S` (Dual Xtec EQ5).
pub const PQ5S: ModelEntry = ModelEntry {
    token: "PQ5S",
    build: Build::Dual {
        half: |fs, mb| Box::new(half(Unit::Eq5, "PQ5S", fs, mb)),
        map: HalfMap::Split(9),
    },
};

#[cfg(test)]
mod tests;
