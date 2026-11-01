//! `DRV` / `DRV2` half: tube stage with independent even / odd harmonic controls (models.md 8.12:
//! "input band-limit -> waveshaper with independent even (asymmetric) and odd (symmetric)
//! harmonic amounts -> output shelves; oversampled"). No WING counterpart: new, built from the WING
//! amp / enhancer blocks forked into `x32_dsp::shaper` (`ln_cosh`, ADAA) \[I].
//!
//! ## Signal flow (per channel)
//!
//! ```text
//! base rate: sanitise -> Lo Cut (2-pole Butterworth HP) -> Hi Cut (2-pole Butterworth LP)
//! 4x       : Drive gain g -> u = g x -> y = u + ADAA1[r](u) -> 2-sample alignment
//! base rate: Lo shelf (LoFreq, LoGain) -> Hi shelf (HiFreq, HiGain) -> Gain -> DC blocker 5 Hz
//! ```
//!
//! The waveshaper `f(u) = u + r(u)` with the nonlinear remainder
//!
//! ```text
//! r(u) = (1 - o) (L(u) - u) + o (T(u) - u) + e K T(u)^2,   L(u) = u / sqrt(1 + (u/H)^2),   T(u) = S tanh(u/S)
//! ```
//!
//! * `o` = Odd / 50 (0..1) blends the symmetric (odd-only) saturation from the soft high-headroom
//!   limiter `L` (`H` = [`HEADROOM`], +12 dBFS) to the tube-like `T` (`S` = [`SAT`], +6 dBFS); both
//!   are odd functions, so Odd never creates even harmonics. `e` = Even / 50 (0..1) adds `K T(u)^2`
//!   ([`EVEN_K`]), an *even*
//!   function: only even harmonics (and DC, removed by the DC blocker). With Even = 0 the output has
//!   no even harmonics at all; with the default mix the stage is a classic asymmetric tube curve.
//! * Small-signal slope is 1 for every Odd / Even setting (`L'(0) = T'(0) = 1`, `T^2` has 0
//!   slope): Drive is gain into the stage, 0..+26 dB ([`DRIVE_DB_MAX`]). Inferred from the X32
//!   defaults (Drive 25 % with Gain -6.5 dB = unity: 0.25 x 26 dB = 6.5 dB) \[I]; the defaults are
//!   therefore unity gain for small signals, with saturation growing with level and Drive.
//! * Anti-aliasing: 4x oversampling (`Oversampler4x`) + first-order ADAA of `r` with closed-form
//!   antiderivatives (`H^2 sqrt(1 + (u/H)^2) - u^2/2`, `S^2 ln cosh(u/S) - u^2/2`,
//!   `K S^3 (u/S - tanh(u/S))`; short series near 0). All three curves are analytic (no knee), so
//!   their harmonics decay exponentially (the faster the farther their complex singularities:
//!   `S` = 2 puts `T`'s at `+-i pi`, which is what keeps the 36th/37th harmonics of 5 kHz that fold
//!   back from the 4x rate below -80 dBc at full drive); the linear part `u` bypasses the ADAA (no HF droop). The weights ramp freely
//!   because each component's antiderivative difference is formed separately.
//! * Latency: 45.5 (oversampler) + 2 / 4 (alignment) = **[`DRV_LATENCY`] = 46** base-rate samples.
//! * Lo / Hi Cut = 12 dB/oct Butterworth corners \[I]; Lo / Hi shelves = RBJ shelves (Q 0.707) with
//!   the corner at LoFreq / HiFreq \[I]. Gain = output gain in dB. Knob changes glide (20 ms, filters
//!   redesigned per 64-sample chunk, gains and shaper weights ramped per sample).

use x32_dsp::biquad::{Biquad, Coeffs};
use x32_dsp::oversample::Oversampler4x;
use x32_dsp::smooth::OnePoleSmoother;

use super::{db, sanitize, Align, Fo, Onset, CHUNK, OS, SMOOTH_S};
use crate::fx::{FxModel, ParamBank};

/// Parameter positions (one half / the stereo type).
pub mod pos {
    pub const DRIVE: u16 = 0;
    pub const EVEN: u16 = 1;
    pub const ODD: u16 = 2;
    pub const GAIN: u16 = 3;
    pub const LO_CUT: u16 = 4;
    pub const HI_CUT: u16 = 5;
    pub const LO_GAIN: u16 = 6;
    pub const LO_FREQ: u16 = 7;
    pub const HI_GAIN: u16 = 8;
    pub const HI_FREQ: u16 = 9;
}

/// Positions per half.
pub const NP: usize = 10;
/// Drive at 100 % (dB of gain into the shaper) \[I].
pub const DRIVE_DB_MAX: f64 = 26.0;
/// Headroom of the clean limiter `L` (linear FS) \[I].
pub const HEADROOM: f64 = 4.0;
/// Saturation level of the tube curve `T(u) = S tanh(u / S)` (linear FS) \[I].
pub const SAT: f64 = 2.0;
/// Scale of the even generator `K T(u)^2` at Even = 50 % \[I].
pub const EVEN_K: f64 = 0.25;
/// Alignment delay (4x samples) making the latency an integer.
const ALIGN: usize = 2;
/// Latency (base-rate samples): 45.5 + 2 / 4.
pub const DRV_LATENCY: usize = 46;
/// Output DC blocker corner (Hz).
const DC_HZ: f64 = 5.0;
/// Butterworth Q of the cuts; Q of the shelves.
const Q: f64 = core::f64::consts::FRAC_1_SQRT_2;
/// |u| below which the antiderivatives use their series.
const SERIES: f64 = 0.01;
/// ADAA ill-conditioning threshold (relative).
const ADAA_EPS: f64 = 1e-7;

/// Ranges of every position (clamped on commit).
const RANGE: [(f32, f32); NP] = [
    (0.0, 100.0),
    (0.0, 50.0),
    (0.0, 50.0),
    (-12.0, 12.0),
    (20.0, 200.0),
    (4_000.0, 20_000.0),
    (-12.0, 12.0),
    (50.0, 400.0),
    (-12.0, 12.0),
    (1_000.0, 10_000.0),
];

// ---- the waveshaper -----------------------------------------------------------------------------

/// `ln cosh u - u^2/2` and `tanh u`.
#[inline(always)]
fn lncosh_rem_tanh(u: f64) -> (f64, f64) {
    let a = u.abs();
    if a < SERIES {
        let u2 = u * u;
        (
            u2 * u2 * (-1.0 / 12.0 + u2 * (1.0 / 45.0 - u2 * (17.0 / 2520.0))),
            u * (1.0 - u2 * (1.0 / 3.0 - u2 * (2.0 / 15.0 - u2 * (17.0 / 315.0)))),
        )
    } else {
        let em = (-2.0 * a).exp_m1();
        let t = (-em / (2.0 + em)).copysign(u);
        (a + (0.5 * em).ln_1p() - 0.5 * u * u, t)
    }
}

/// Antiderivative of `L(u) - u`: `H^2 (sqrt(1 + v^2) - 1) - u^2/2 = -u^2 v^2 / (2 (1 + s)^2)` with
/// `v = u / H`, `s = sqrt(1 + v^2)` (the second form has no cancellation).
#[inline(always)]
fn lim_rem(u: f64) -> f64 {
    let v = u * (1.0 / HEADROOM);
    let s1 = 1.0 + (1.0 + v * v).sqrt();
    -0.5 * (u * v) * (u * v) / (s1 * s1)
}

/// `u - tanh u` (the even generator's antiderivative in `v = u / S`, `K S^3` applied by the caller).
#[inline(always)]
fn even_int(u: f64, t: f64) -> f64 {
    if u.abs() < SERIES {
        let u2 = u * u;
        u * u2 * (1.0 / 3.0 - u2 * (2.0 / 15.0 - u2 * (17.0 / 315.0)))
    } else {
        u - t
    }
}

/// Antiderivatives of `T(u) - u` and of `T(u)^2`.
#[inline(always)]
fn sat_parts(u: f64) -> (f64, f64) {
    let v = u * (1.0 / SAT);
    let (tr, t) = lncosh_rem_tanh(v);
    (SAT * SAT * tr, SAT * SAT * SAT * even_int(v, t))
}

/// Shaper weights: limiter, tanh, even.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Weights {
    lim: f64,
    tanh: f64,
    even: f64,
}

/// The nonlinear remainder `r(u)` (fallback of the ADAA, tests).
pub fn remainder(u: f64, odd: f64, even: f64) -> f64 {
    let (lim, tan, ev) = (1.0 - odd, odd, even * EVEN_K);
    let l = u / (1.0 + (u / HEADROOM).powi(2)).sqrt();
    let t = SAT * (u / SAT).tanh();
    lim * (l - u) + tan * (t - u) + ev * t * t
}

/// The full static curve `f(u) = u + r(u)` for Odd / Even as fractions 0..1 (tests / docs).
pub fn curve(u: f64, odd: f64, even: f64) -> f64 {
    u + remainder(u, odd, even)
}

/// First-order ADAA state of the shaper.
#[derive(Clone, Copy, Debug, Default)]
struct Shaper {
    x1: f64,
    l1: f64,
    t1: f64,
    e1: f64,
}

impl Shaper {
    #[inline(always)]
    fn tick(&mut self, u: f64, w: Weights) -> f64 {
        let (tr, er) = sat_parts(u);
        let lr = lim_rem(u);
        let dx = u - self.x1;
        let r = if dx.abs() > ADAA_EPS * (1.0 + u.abs()) {
            (w.lim * (lr - self.l1) + w.tanh * (tr - self.t1) + w.even * (er - self.e1)) / dx
        } else {
            let m = 0.5 * (u + self.x1);
            remainder(m, w.tanh, w.even / EVEN_K)
        };
        self.x1 = u;
        self.l1 = lr;
        self.t1 = tr;
        self.e1 = er;
        u + r
    }
}

// ---- the stage ----------------------------------------------------------------------------------

/// Gains / weights derived from the smoothed parameters (ramped per sample across a chunk).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gains {
    drive: f64,
    w: Weights,
    out: f64,
}

fn gains(k: &[f32; NP]) -> Gains {
    let g = |p: u16| k[p as usize] as f64;
    let odd = g(pos::ODD) / 50.0;
    Gains {
        drive: db(DRIVE_DB_MAX * g(pos::DRIVE) / 100.0),
        w: Weights {
            lim: 1.0 - odd,
            tanh: odd,
            even: EVEN_K * g(pos::EVEN) / 50.0,
        },
        out: db(g(pos::GAIN)),
    }
}

/// Base-rate filters: `[lo cut, hi cut]` before, `[lo shelf, hi shelf]` after the shaper.
pub fn filters(fs: f64, k: &[f32; NP]) -> ([Coeffs; 2], [Coeffs; 2]) {
    let g = |p: u16| k[p as usize] as f64;
    (
        [
            Coeffs::highpass(fs, g(pos::LO_CUT), Q),
            Coeffs::lowpass(fs, g(pos::HI_CUT), Q),
        ],
        [
            Coeffs::low_shelf(fs, g(pos::LO_FREQ), Q, g(pos::LO_GAIN)),
            Coeffs::high_shelf(fs, g(pos::HI_FREQ), Q, g(pos::HI_GAIN)),
        ],
    )
}

#[derive(Clone, Copy, Debug, Default)]
struct Chan {
    pre: [Biquad; 2],
    post: [Biquad; 2],
    shaper: Shaper,
    align: Align<ALIGN>,
    dc: Fo,
}

impl Chan {
    fn reset(&mut self) {
        for b in self.pre.iter_mut().chain(self.post.iter_mut()) {
            b.reset();
        }
        self.shaper = Shaper::default();
        self.align.reset();
        self.dc.reset();
    }

    fn flush(&mut self) {
        for b in self.pre.iter_mut().chain(self.post.iter_mut()) {
            b.flush_denormals();
        }
        self.dc.flush();
    }
}

/// `DRV` (stereo) or one `DRV2` half, see the module docs.
pub struct TubeStage {
    bank: ParamBank,
    fs: f64,
    chunk: usize,
    sm: [OnePoleSmoother; NP],
    designed: [f32; NP],
    gains: Gains,
    ch: [Chan; 2],
    os: [Oversampler4x; 2],
    hi: [Vec<f32>; 2],
    onset: Onset,
}

impl TubeStage {
    /// A stage over `bank` (`ParamBank::new(DRV)` or `ParamBank::half(DRV2)`). Allocates.
    pub fn new(bank: ParamBank, fs: f64, max_block: usize) -> Self {
        let chunk = max_block.clamp(1, CHUNK);
        let mut m = Self {
            bank,
            fs,
            chunk,
            sm: [OnePoleSmoother::new(0.0, SMOOTH_S, fs); NP],
            designed: [f32::NAN; NP],
            gains: Gains::default(),
            ch: [Chan::default(); 2],
            os: [Oversampler4x::new(chunk), Oversampler4x::new(chunk)],
            hi: [vec![0.0; OS * chunk], vec![0.0; OS * chunk]],
            onset: Onset::new(fs, DRV_LATENCY),
        };
        for c in &mut m.ch {
            c.dc.set(Fo::highpass(fs, DC_HZ));
        }
        m.commit();
        m.reset();
        m
    }

    fn design(&mut self, k: &[f32; NP]) {
        let (pre, post) = filters(self.fs, k);
        for c in &mut self.ch {
            for (b, &co) in c.pre.iter_mut().zip(&pre) {
                b.set_coeffs(co);
            }
            for (b, &co) in c.post.iter_mut().zip(&post) {
                b.set_coeffs(co);
            }
        }
        self.designed = *k;
    }

    fn chunk<const N: usize>(&mut self, bufs: [&mut [f32]; N]) {
        let n = bufs[0].len();
        let mut cur = [0.0f32; NP];
        for (c, s) in cur.iter_mut().zip(&mut self.sm) {
            *c = s.advance(n);
        }
        if cur
            .iter()
            .zip(&self.designed)
            .any(|(a, b)| b.is_nan() || (a - b).abs() >= 1e-4)
        {
            self.design(&cur);
        }
        let g0 = self.gains;
        let g1 = gains(&cur);
        self.gains = g1;
        let nh = OS * n;
        let inv = 1.0 / nh as f64;
        let invn = 1.0 / n as f64;
        let onset = self.onset;
        let onset_on = onset.active();
        for (c, buf) in bufs.into_iter().enumerate() {
            let ch = &mut self.ch[c];
            for x in buf.iter_mut() {
                let mut y = sanitize(*x);
                for b in &mut ch.pre {
                    y = b.tick(y);
                }
                *x = y;
            }
            let hi = &mut self.hi[c][..nh];
            self.os[c].upsample(buf, hi);
            for (i, h) in hi.iter_mut().enumerate() {
                let t = (i + 1) as f64 * inv;
                let lerp = |a: f64, b: f64| a + (b - a) * t;
                let w = Weights {
                    lim: lerp(g0.w.lim, g1.w.lim),
                    tanh: lerp(g0.w.tanh, g1.w.tanh),
                    even: lerp(g0.w.even, g1.w.even),
                };
                let u = *h as f64 * lerp(g0.drive, g1.drive);
                let y = ch.shaper.tick(u, w);
                *h = ch.align.tick(y, ALIGN) as f32;
            }
            self.os[c].downsample(hi, buf);
            for (i, x) in buf.iter_mut().enumerate() {
                let mut y = *x;
                for b in &mut ch.post {
                    y = b.tick(y);
                }
                let mut out = g0.out + (g1.out - g0.out) * ((i + 1) as f64 * invn);
                if onset_on {
                    out *= onset.gain(i);
                }
                *x = (ch.dc.tick(y as f64 * out)) as f32;
            }
            ch.flush();
        }
        self.onset.advance(n);
    }
}

impl FxModel for TubeStage {
    fn load_defaults(&mut self) {
        self.bank.load_defaults();
    }

    fn set_param(&mut self, pos: u16, value: f32) {
        self.bank.set(pos, value);
    }

    fn param(&self, pos: u16) -> Option<f32> {
        self.bank.param(pos)
    }

    fn commit(&mut self) {
        if self.bank.take_dirty() == 0 {
            return;
        }
        for (p, &(lo, hi)) in RANGE.iter().enumerate() {
            let v = self.bank.get(p as u16).clamp(lo, hi);
            self.sm[p].set_target(v);
        }
    }

    fn reset(&mut self) {
        let mut cur = [0.0f32; NP];
        for (c, s) in cur.iter_mut().zip(&mut self.sm) {
            s.reset(s.target());
            *c = s.value();
        }
        for c in &mut self.ch {
            c.reset();
        }
        for o in &mut self.os {
            o.reset();
        }
        self.onset.reset();
        self.design(&cur);
        self.gains = gains(&cur);
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let mut i = 0;
        while i < n {
            let e = (i + self.chunk).min(n);
            self.chunk::<2>([&mut l[i..e], &mut r[i..e]]);
            i = e;
        }
    }

    fn process_mono(&mut self, x: &mut [f32]) {
        let mb = self.chunk;
        for c in x.chunks_mut(mb) {
            self.chunk::<1>([c]);
        }
    }

    fn latency(&self) -> usize {
        DRV_LATENCY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::TypeSpec;

    #[test]
    fn positions_and_ranges_match_the_schema() {
        let s = TypeSpec::by_token("DRV").unwrap();
        assert_eq!(s.len(), NP);
        for (p, name) in [
            (pos::DRIVE, "Drive"),
            (pos::EVEN, "Even"),
            (pos::ODD, "Odd"),
            (pos::GAIN, "Gain"),
            (pos::LO_CUT, "LoCut"),
            (pos::HI_CUT, "HiCut"),
            (pos::LO_GAIN, "LoGain"),
            (pos::LO_FREQ, "LoFreq"),
            (pos::HI_GAIN, "HiGain"),
            (pos::HI_FREQ, "HiFreq"),
        ] {
            assert_eq!(s.params[p as usize].name, name);
        }
        for (p, &(lo, hi)) in RANGE.iter().enumerate() {
            let vals: Vec<f32> = s.params[p].values(2).collect();
            assert!(
                (vals[0] - lo).abs() < 1e-3 * hi.abs().max(1.0),
                "{p}: {vals:?}"
            );
            assert!(
                (vals[1] - hi).abs() < 1e-3 * hi.abs().max(1.0),
                "{p}: {vals:?}"
            );
        }
        assert_eq!(TypeSpec::by_token("DRV2").unwrap().len(), 2 * NP);
    }

    #[test]
    fn antiderivatives_match_the_remainder() {
        // d/du of the weighted antiderivative == remainder, across the series switch and beyond
        for &(odd, even) in &[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.4, 0.7)] {
            let w = Weights {
                lim: 1.0 - odd,
                tanh: odd,
                even: even * EVEN_K,
            };
            let big = |u: f64| {
                let (tr, er) = sat_parts(u);
                w.lim * lim_rem(u) + w.tanh * tr + w.even * er
            };
            for i in -400..=400 {
                let u = i as f64 * 0.031 + 0.0007;
                let h = 1e-5;
                let d = (big(u + h) - big(u - h)) / (2.0 * h);
                let r = remainder(u, odd, even);
                assert!((d - r).abs() < 1e-6 * (1.0 + r.abs()), "u {u}: {d} vs {r}");
            }
        }
        // the series branches are continuous with the closed forms
        for u in [SERIES * 0.999_999, SERIES * 1.000_001] {
            let (a, t) = lncosh_rem_tanh(u);
            assert!((a - (u.cosh().ln() - 0.5 * u * u)).abs() < 1e-15);
            assert!((t - u.tanh()).abs() < 1e-15);
            assert!((even_int(u, t) - (u - u.tanh())).abs() < 1e-15);
            let h2 = HEADROOM * HEADROOM;
            let v = 3.0 * u;
            let exact = h2 * ((1.0 + (v / HEADROOM).powi(2)).sqrt() - 1.0) - 0.5 * v * v;
            assert!((lim_rem(v) - exact).abs() < 1e-13);
        }
    }

    #[test]
    fn curve_parity_follows_the_controls() {
        for u in [0.1, 0.5, 1.0, 3.0, 12.0] {
            // odd only: f(-u) = -f(u)
            for odd in [0.0, 0.5, 1.0] {
                assert!((curve(-u, odd, 0.0) + curve(u, odd, 0.0)).abs() < 1e-12);
            }
            // even part is exactly the even generator
            let e = 0.5 * (curve(u, 0.3, 1.0) + curve(-u, 0.3, 1.0));
            assert!((e - EVEN_K * (SAT * (u / SAT).tanh()).powi(2)).abs() < 1e-12);
        }
        // unity small-signal slope, bounded output
        for odd in [0.0, 1.0] {
            assert!((curve(1e-4, odd, 1.0) / 1e-4 - 1.0).abs() < 1e-3);
            assert!(curve(1e6, odd, 1.0) < HEADROOM + EVEN_K * SAT * SAT + 1e-9);
        }
    }
}
