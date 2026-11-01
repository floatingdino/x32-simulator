//! Filter designs beyond the RBJ cookbook: decramped peaking EQ, analog-matched low-passes, Bessel cuts,
//! first-order shelves / tilt, and Linkwitz-Riley band splitters with all-pass compensation.
//!
//! These are the candidate prototypes for the X32 EQ band types (models.md §5.2: PEQ, VEQ, LCut/HCut, BU/BS/LR
//! crossover types on main/matrix bands 1 and 6) until X007/X033 pin down the console's exact designs, and the
//! split networks of the multiband / enhancer FX (X041h CMB, X041k SON/ENH, X041f ROTA).
//!
//! - [`peak_orfanidis`]: Orfanidis (JAES 45(6), 1997) peaking EQ with the Nyquist gain prescribed to equal the
//!   analog prototype's, so a 10 kHz bell keeps its shape at 48 kHz (no bilinear cramping). Bandwidth
//!   `dw = w0 / q` at the dB-midpoint gain (same Q convention as [`Coeffs::peak`]; at low frequencies the two
//!   designs coincide). Boost and cut with the same `q` are exact inverses. General f64 implementation of the
//!   paper; wing-simulator's `wingcoef::peq` (WING-Edit's table-tweaked f32 port, @ 957b406) is the same family.
//! - [`lowpass_matched`] / [`lowpass1_matched`]: Massberg (AES 131, 2011) analog-matched 2nd/1st-order
//!   low-pass: magnitude equals the analog prototype at DC, Nyquist and the peak / matching frequency. Ported
//!   to f64 from wing-simulator `wingcoef::lp12`/`lp6` @ 957b406.
//! - [`bessel`]: Bessel low/high-pass of order 1..=8, poles from the reverse Bessel polynomial (Durand-Kerner,
//!   fixed arrays), normalised by [`BesselNorm`]: `Phase` (asymptotes of the equal-order Butterworth; Wing's
//!   BS12 = Q 0.577 at f, -4.77 dB), `Db3` (-3 dB at f) or `Delay` (unit group delay at DC = 1/(2 pi f)).
//! - [`shelf1`], [`tilt`]: first-order sections `g0 (1 + s/wz)/(1 + s/wp)` with per-corner pre-warping
//!   (wing-simulator `fx_amp.rs` `Fo` @ 957b406, as coefficients).
//! - [`allpass_of`]: all-pass with the poles of a section; [`LrCrossover`] and [`BandSplitter`]: LR2 / LR4 / LR8
//!   two-way and N-way splits whose bands sum to an all-pass (flat magnitude), f64 state (forked from
//!   wing-simulator `fx_eqdyn/combinator.rs` `Xover` @ 957b406).
//! - [`AnalogSection`] + [`Discretisation`]: a 1st/2nd-order analog prototype `N(s)/D(s)` (s normalised to the
//!   design frequency) discretised either by the bilinear transform pre-warped at the design frequency (exact
//!   analog response at the warped frequency; X32-Edit's `eqHelper` law, X007) or magnitude-matched
//!   (Vicanek 2016: impulse-invariant poles, numerator matched to the analog magnitude at DC, the design
//!   frequency and Nyquist; no bilinear cramping). [`proto`] holds the prototypes of the X32 EQ band types,
//!   including the X32 **VEQ** ("vintage" peak, X007: boost `(s^2 + s G/Q + 1)/(s^2 + s/Q + 1)`, cut the
//!   inverse), which is the RBJ peak with a gain-dependent Q `Q' = Q 10^(-|g|/40)` (proportional-Q).

use crate::biquad::{butterworth, BiquadF64, Coeffs, CutKind, Sections};
use crate::Complex;
use core::f64::consts::PI;

// ---------------------------------------------------------------------------------------------------------
// Orfanidis peaking EQ
// ---------------------------------------------------------------------------------------------------------

/// Peaking EQ with prescribed (analog-matched) Nyquist gain. `q` as in [`Coeffs::peak`] (bandwidth `f0/q`
/// between the dB-midpoint frequencies of the analog prototype). Exact gain at `f0` and exact boost/cut
/// inversion always; the Nyquist gain equals the analog prototype's while the upper band edge is below
/// Nyquist (wider bells are clamped to `dw < pi` and fall short of the analog skirt; WING-Edit pulls the edge
/// instead, see `wingcoef::peq`).
pub fn peak_orfanidis(fs: f64, f0: f64, q: f64, gain_db: f64) -> Coeffs {
    if gain_db.abs() < 1e-9 {
        return Coeffs::IDENTITY;
    }
    let f0 = f0.clamp(1e-3, fs * 0.499);
    let w0 = 2.0 * PI * f0 / fs;
    let dw = (w0 / q.max(1e-3)).min(PI * 0.999);
    let g = 10f64.powf(gain_db / 20.0);
    let g2 = g * g;
    let gb2 = g; // band-edge gain^2 = G (dB midpoint)
    let f = (g2 - gb2).abs();
    let g00 = (g2 - 1.0).abs();
    let f00 = (gb2 - 1.0).abs();
    let pi2 = PI * PI;
    let s = w0 * w0 - pi2;
    let g1 = ((s * s + g2 * f00 * pi2 * dw * dw / f) / (s * s + f00 * pi2 * dw * dw / f)).sqrt();
    let g01 = (g2 - g1).abs();
    let g11 = (g2 - g1 * g1).abs();
    let f01 = (gb2 - g1).abs();
    let f11 = (gb2 - g1 * g1).abs();
    let t = (w0 / 2.0).tan();
    let w2 = (g11 / g00).sqrt() * t * t;
    let big_dw = (1.0 + (f00 / f11).sqrt() * w2) * (dw / 2.0).tan();
    let c = f11 * big_dw * big_dw - 2.0 * w2 * (f01 - (f00 * f11).sqrt());
    let d = 2.0 * w2 * (g01 - (g00 * g11).sqrt());
    let a = ((c + d) / f).sqrt();
    let b = ((g2 * c + gb2 * d) / f).sqrt();
    Coeffs::from_raw(
        g1 + w2 + b,
        -2.0 * (g1 - w2),
        g1 - b + w2,
        1.0 + w2 + a,
        -2.0 * (1.0 - w2),
        1.0 + w2 - a,
    )
}

/// Analog RBJ-prototype peaking magnitude at `f` (Hz, unwarped): the reference [`peak_orfanidis`] matches.
pub fn peak_analog_db(f0: f64, q: f64, gain_db: f64, f: f64) -> f64 {
    let a = 10f64.powf(gain_db / 40.0);
    let x = f / f0;
    let s = Complex::new(0.0, x);
    let one = Complex::new(1.0, 0.0);
    let num = s * s + s * (a / q) + one;
    let den = s * s + s * (1.0 / (a * q)) + one;
    (num / den).db()
}

// ---------------------------------------------------------------------------------------------------------
// Massberg analog-matched low-passes
// ---------------------------------------------------------------------------------------------------------

/// Massberg analog-matched 2nd-order low-pass (`H(s) = w0^2 / (s^2 + s w0/q + w0^2)` matched at DC, Nyquist
/// and the resonance / matching frequency).
pub fn lowpass_matched(fs: f64, f0: f64, q: f64) -> Coeffs {
    let f0 = f0.clamp(1e-3, fs * 0.499);
    let q = q.max(0.05);
    let w0 = 2.0 * PI * f0 / fs;
    let mag = |w: f64| {
        let r = 1.0 - (w / w0) * (w / w0);
        let i = w / (w0 * q);
        1.0 / (r * r + i * i).sqrt()
    };
    let mut g1 = mag(PI);
    if (1.0 - g1).abs() < 1e-9 {
        g1 -= 1e-9;
    }
    let os = if q > core::f64::consts::FRAC_1_SQRT_2 {
        let gp = (2.0 * q * q / (4.0 * q * q - 1.0).sqrt()).max(1.0 + 1e-9);
        let op = ((1.0 - 1.0 / (2.0 * q * q)).sqrt() * w0 * 0.5)
            .tan()
            .abs()
            .clamp(1e-9, 1e9);
        ((gp * gp - g1 * g1) / (gp * gp - 1.0)).sqrt().sqrt() * op
    } else {
        let q2 = q * q;
        let ws = ((2.0 - 1.0 / q2 + ((1.0 - 4.0 * q2) / (q2 * q2) + 4.0 / g1).sqrt()) * 0.5).sqrt();
        let or = (w0 * ws * 0.5).tan();
        let s1 = w0 * (1.0 - g1 * g1).sqrt().sqrt() * 0.5;
        or.min(s1)
    };
    let gs = mag(2.0 * os.atan());
    let sg1 = g1.sqrt();
    let gm = mag(2.0 * (os / sg1).atan());
    let gm2 = gm * gm;
    let s2 = gs * gs - gm2;
    let s5 = g1 - 1.0;
    let x = ((g1 * s2) / (s5 * s5 * (gm2 + g1))).sqrt();
    let y = ((g1 * g1 * s2) / (s5 * s5 * (gs * gs + g1) * gm2)).sqrt();
    let o2 = os * os;
    Coeffs::from_raw(
        g1 + o2 + sg1 * os / y,
        2.0 * (o2 - g1),
        g1 + o2 - sg1 * os / y,
        o2 + os / x + 1.0,
        2.0 * (o2 - 1.0),
        o2 - os / x + 1.0,
    )
}

/// Massberg analog-matched 1st-order low-pass (`w0 / (s + w0)`).
pub fn lowpass1_matched(fs: f64, f0: f64) -> Coeffs {
    let f0 = f0.clamp(1e-3, fs * 0.499);
    let w0 = 2.0 * PI * f0 / fs;
    let g1 = 1.0 / (1.0 + (PI / w0) * (PI / w0)).sqrt();
    let g = if g1 > 0.5 {
        g1.sqrt()
    } else {
        core::f64::consts::FRAC_1_SQRT_2
    };
    let s11 = 1.0 - g * g;
    let om = (w0 * s11.sqrt() / (2.0 * g)).tan();
    let os = om * ((g * g - g1 * g1) / s11).sqrt();
    Coeffs::from_raw(os + g1, os - g1, 0.0, os + 1.0, os - 1.0, 0.0)
}

// ---------------------------------------------------------------------------------------------------------
// Bessel
// ---------------------------------------------------------------------------------------------------------

/// Bessel frequency normalisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BesselNorm {
    /// Asymptotes match the Butterworth of the same order (phase-normalised; Wing BS12/BS24).
    Phase,
    /// -3 dB at the design frequency.
    Db3,
    /// Group delay `1 / (2 pi f)` at DC.
    Delay,
}

fn fact(n: usize) -> f64 {
    (1..=n).map(|k| k as f64).product()
}

/// Analog low-pass Bessel poles (delay-normalised) for `order` 1..=8 in fixed storage.
fn bessel_poles(order: usize) -> ([Complex; 8], f64) {
    let n = order;
    // reverse Bessel polynomial coefficients a_k (s^k), monic after dividing by a_n
    let mut a = [0.0f64; 9];
    for (k, ak) in a.iter_mut().enumerate().take(n + 1) {
        *ak = fact(2 * n - k) / (2f64.powi((n - k) as i32) * fact(k) * fact(n - k));
    }
    let an = a[n];
    let a0 = a[0] / an;
    let eval = |z: Complex| {
        let mut acc = Complex::new(1.0, 0.0);
        for k in (0..n).rev() {
            acc = acc * z + Complex::new(a[k] / an, 0.0);
        }
        acc
    };
    // Durand-Kerner
    let mut r = [Complex::new(0.0, 0.0); 8];
    let seed = Complex::new(0.4, 0.9);
    let mut p = Complex::new(1.0, 0.0);
    for ri in r.iter_mut().take(n) {
        *ri = p;
        p = p * seed;
    }
    for _ in 0..500 {
        let mut delta = 0.0f64;
        for i in 0..n {
            let mut den = Complex::new(1.0, 0.0);
            for j in 0..n {
                if i != j {
                    den = den * (r[i] - r[j]);
                }
            }
            let step = eval(r[i]) / den;
            r[i] = r[i] - step;
            delta = delta.max(step.norm());
        }
        if delta < 1e-15 {
            break;
        }
    }
    (r, a0)
}

/// Bessel cut of `order` 1..=8 at `f0`: low-pass (`CutKind::Lowpass`) or its high-pass transform.
pub fn bessel(kind: CutKind, fs: f64, f0: f64, order: usize, norm: BesselNorm) -> Sections {
    assert!((1..=8).contains(&order), "Bessel order 1..=8");
    let (poles, a0) = bessel_poles(order);
    let n = order;
    // frequency scale applied to the delay-normalised poles
    let scale = match norm {
        BesselNorm::Delay => 1.0,
        BesselNorm::Phase => a0.powf(1.0 / n as f64),
        BesselNorm::Db3 => {
            // |H(jw)|^2 = prod |p|^2 / |jw - p|^2 ; find w with -3 dB by bisection
            let h2 = |w: f64| {
                let s = Complex::new(0.0, w);
                poles[..n]
                    .iter()
                    .map(|p| p.norm() * p.norm() / ((s - *p).norm() * (s - *p).norm()))
                    .product::<f64>()
            };
            let (mut lo, mut hi) = (1e-3f64, 100.0f64);
            for _ in 0..200 {
                let mid = (lo * hi).sqrt();
                if h2(mid) > 0.5 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            (lo * hi).sqrt()
        }
    };
    let mut s = Sections {
        coeffs: [Coeffs::IDENTITY; 4],
        len: 0,
    };
    let mut push = |c: Coeffs| {
        s.coeffs[s.len] = c;
        s.len += 1;
    };
    for p in &poles[..n] {
        if p.im.abs() < 1e-9 {
            // real pole: first-order section
            let w = p.norm() / scale;
            push(match kind {
                CutKind::Lowpass => Coeffs::lowpass1(fs, f0 * w),
                CutKind::Highpass => Coeffs::highpass1(fs, f0 / w),
            });
        } else if p.im > 0.0 {
            let w = p.norm() / scale;
            let q = p.norm() / (-2.0 * p.re);
            push(match kind {
                CutKind::Lowpass => Coeffs::lowpass(fs, f0 * w, q),
                CutKind::Highpass => Coeffs::highpass(fs, f0 / w, q),
            });
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------------------
// First-order sections
// ---------------------------------------------------------------------------------------------------------

/// First-order section `g0 (1 + s/wz) / (1 + s/wp)` (DC gain `g0`, HF gain `g0 fp/fz`), bilinear with each
/// corner pre-warped to its own frequency.
pub fn shelf1(fs: f64, fz: f64, fp: f64, g0: f64) -> Coeffs {
    let az = (PI * fz.clamp(1e-3, fs * 0.499) / fs).tan();
    let ap = (PI * fp.clamp(1e-3, fs * 0.499) / fs).tan();
    Coeffs::from_raw(
        g0 * ap * (az + 1.0),
        g0 * ap * (az - 1.0),
        0.0,
        az * (ap + 1.0),
        az * (ap - 1.0),
        0.0,
    )
}

/// First-order tilt around `pivot` Hz: `-tilt_db/2` at DC, `+tilt_db/2` at HF, 0 dB at the pivot.
pub fn tilt(fs: f64, pivot: f64, tilt_db: f64) -> Coeffs {
    let g = 10f64.powf(tilt_db / 20.0);
    let r = g.sqrt();
    shelf1(fs, pivot / r, pivot * r, 1.0 / r)
}

// ---------------------------------------------------------------------------------------------------------
// Linkwitz-Riley splits
// ---------------------------------------------------------------------------------------------------------

/// All-pass with the poles of `c`: `(a2 + a1 z^-1 + z^-2) / (1 + a1 z^-1 + a2 z^-2)`.
pub fn allpass_of(c: &Coeffs) -> Coeffs {
    Coeffs {
        b0: c.a2,
        b1: c.a1,
        b2: 1.0,
        a1: c.a1,
        a2: c.a2,
    }
}

/// Linkwitz-Riley two-way split (order 2, 4 or 8): `lo + hi` is an all-pass (flat magnitude). f64 state.
/// LR2 (12 dB/oct, X041h CMB `Slope 12`) is first-order Butterworth squared with the high side's polarity
/// inverted (`LP1^2 - HP1^2 = (1 - s)/(1 + s)`, the first-order all-pass); LR4/LR8 sum in phase.
#[derive(Clone, Copy, Debug)]
pub struct LrCrossover {
    lp: [BiquadF64; 4],
    hp: [BiquadF64; 4],
    ap: [Coeffs; 2],
    n: usize,
}

impl LrCrossover {
    /// `order` 2 (12 dB/oct), 4 (24 dB/oct) or 8 (48 dB/oct).
    pub fn new(fs: f64, f: f64, order: usize) -> Self {
        let mut x = Self {
            lp: [BiquadF64::default(); 4],
            hp: [BiquadF64::default(); 4],
            ap: [Coeffs::IDENTITY; 2],
            n: 0,
        };
        x.set(fs, f, order);
        x
    }

    /// Redesign (keeps state).
    pub fn set(&mut self, fs: f64, f: f64, order: usize) {
        assert!(matches!(order, 2 | 4 | 8), "LR order 2, 4 or 8");
        if order == 2 {
            let l = Coeffs::lowpass1(fs, f);
            let h = Coeffs::highpass1(fs, f);
            let neg = Coeffs {
                b0: -h.b0,
                b1: -h.b1,
                b2: -h.b2,
                ..h
            };
            self.lp[0].set_coeffs(l);
            self.lp[1].set_coeffs(l);
            self.hp[0].set_coeffs(neg);
            self.hp[1].set_coeffs(h);
            self.n = 2;
            // first-order all-pass with the pole of `l`: (a1 + z^-1) / (1 + a1 z^-1)
            self.ap[0] = Coeffs {
                b0: l.a1,
                b1: 1.0,
                b2: 0.0,
                a1: l.a1,
                a2: 0.0,
            };
            return;
        }
        let l = butterworth(CutKind::Lowpass, fs, f, order / 2);
        let h = butterworth(CutKind::Highpass, fs, f, order / 2);
        self.n = order / 2;
        for k in 0..l.len {
            self.lp[2 * k].set_coeffs(l.coeffs[k]);
            self.lp[2 * k + 1].set_coeffs(l.coeffs[k]);
            self.hp[2 * k].set_coeffs(h.coeffs[k]);
            self.hp[2 * k + 1].set_coeffs(h.coeffs[k]);
            self.ap[k] = allpass_of(&l.coeffs[k]);
        }
    }

    /// The all-pass `lo + hi` (sections; apply to signals that bypass this split).
    pub fn allpass(&self) -> &[Coeffs] {
        &self.ap[..(self.n / 2).max(1)]
    }

    pub fn reset(&mut self) {
        self.lp
            .iter_mut()
            .chain(self.hp.iter_mut())
            .for_each(|b| b.reset());
    }

    pub fn flush_denormals(&mut self) {
        self.lp
            .iter_mut()
            .chain(self.hp.iter_mut())
            .for_each(|b| b.flush_denormals());
    }

    /// Returns `(lo, hi)`.
    #[inline]
    pub fn split(&mut self, x: f64) -> (f64, f64) {
        let (mut l, mut h) = (x, x);
        for b in &mut self.lp[..self.n] {
            l = b.process_f64(l);
        }
        for b in &mut self.hp[..self.n] {
            h = b.process_f64(h);
        }
        (l, h)
    }
}

/// Maximum number of bands of a [`BandSplitter`].
pub const MAX_BANDS: usize = 6;

/// N-way Linkwitz-Riley band splitter (`bands` 2..=6, crossovers ascending). Tree: split at f1, the upper part
/// at f2, ...; each lower band passes through the all-pass of every later crossover, so the bands sum to an
/// all-pass (flat magnitude) and parallel processing recombines cleanly.
pub struct BandSplitter {
    xo: [LrCrossover; MAX_BANDS - 1],
    /// Per band, compensation all-passes (`[band][crossover][section]`).
    comp: [[[BiquadF64; 2]; MAX_BANDS - 1]; MAX_BANDS],
    bands: usize,
}

impl BandSplitter {
    pub fn new(fs: f64, crossovers: &[f64], order: usize) -> Self {
        let bands = crossovers.len() + 1;
        assert!((2..=MAX_BANDS).contains(&bands), "2..=6 bands");
        let mut s = Self {
            xo: [LrCrossover::new(fs, 1000.0, order); MAX_BANDS - 1],
            comp: [[[BiquadF64::default(); 2]; MAX_BANDS - 1]; MAX_BANDS],
            bands,
        };
        s.set(fs, crossovers, order);
        s
    }

    pub fn bands(&self) -> usize {
        self.bands
    }

    /// Redesign with the same band count (keeps state).
    pub fn set(&mut self, fs: f64, crossovers: &[f64], order: usize) {
        assert_eq!(crossovers.len() + 1, self.bands);
        for (i, &f) in crossovers.iter().enumerate() {
            self.xo[i].set(fs, f, order);
        }
        for b in 0..self.bands {
            for (j, xo) in self.xo.iter().enumerate().take(self.bands - 1) {
                for (k, sec) in self.comp[b][j].iter_mut().enumerate() {
                    let c = if j > b && k < xo.allpass().len() {
                        xo.allpass()[k]
                    } else {
                        Coeffs::IDENTITY
                    };
                    sec.set_coeffs(c);
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.xo.iter_mut().for_each(|x| x.reset());
        self.comp
            .iter_mut()
            .flatten()
            .flatten()
            .for_each(|b| b.reset());
    }

    /// Split one sample into `out[..bands]`.
    #[inline]
    #[allow(clippy::needless_range_loop)] // i indexes xo, comp and out together
    pub fn split(&mut self, x: f32, out: &mut [f32]) {
        let nb = self.bands;
        let mut rest = x as f64;
        for i in 0..nb - 1 {
            let (lo, hi) = self.xo[i].split(rest);
            let mut v = lo;
            for j in i + 1..nb - 1 {
                for k in 0..self.xo[j].allpass().len() {
                    v = self.comp[i][j][k].process_f64(v);
                }
            }
            out[i] = v as f32;
            rest = hi;
        }
        out[nb - 1] = rest as f32;
    }
}

// ---------------------------------------------------------------------------------------------------------
// Analog prototype sections: bilinear (pre-warped) or magnitude-matched discretisation
// ---------------------------------------------------------------------------------------------------------

/// How an [`AnalogSection`] is turned into a digital biquad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Discretisation {
    /// Bilinear transform pre-warped at the design frequency: the digital response at `f` is the analog
    /// prototype at `tan(pi f/fs) / tan(pi f0/fs)`. Exact at DC and `f0`, cramped towards Nyquist.
    #[default]
    Bilinear,
    /// Decramped: sections designed at `f0 >= fs/8` use the [`AnalogSection::matched`] design (Vicanek,
    /// "Matched Second Order Digital Filters", 2016: impulse-invariant poles, numerator chosen so `|H|` equals
    /// the analog prototype at DC, `f0` and Nyquist) when it is closer to the analog magnitude than
    /// [`AnalogSection::bilinear`] over all check frequencies ([`AnalogSection::max_dev_db`]) *and* not worse
    /// (+0.02 dB) below `fs/4`; otherwise (and below `fs/8`, where bilinear cramping is negligible) the bilinear
    /// design. The three-point match alone trades mid-band accuracy for the Nyquist region on very wide /
    /// overdamped sections (e.g. a -15 dB VEQ at q 0.5 and 2.5 kHz is off by up to 1 dB at 6 kHz).
    Matched,
}

/// Analog section `(n2 s^2 + n1 s + n0) / (d2 s^2 + d1 s + d0)`, `s` normalised to the design frequency
/// (`s = j f/f0`). A first-order section has `n2 == d2 == 0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogSection {
    /// `[n2, n1, n0]`.
    pub num: [f64; 3],
    /// `[d2, d1, d0]`.
    pub den: [f64; 3],
}

impl AnalogSection {
    /// Pass-through.
    pub const UNITY: Self = Self {
        num: [0.0, 0.0, 1.0],
        den: [0.0, 0.0, 1.0],
    };

    pub const fn new(num: [f64; 3], den: [f64; 3]) -> Self {
        Self { num, den }
    }

    /// Inverse section (`D/N`).
    pub const fn inverse(self) -> Self {
        Self {
            num: self.den,
            den: self.num,
        }
    }

    /// True for a first-order section.
    pub fn first_order(&self) -> bool {
        self.num[0] == 0.0 && self.den[0] == 0.0
    }

    /// Analog response at normalised frequency `x = f/f0`.
    pub fn response(&self, x: f64) -> Complex {
        let s = Complex::new(0.0, x);
        let p = |c: &[f64; 3]| s * s * c[0] + s * c[1] + Complex::new(c[2], 0.0);
        p(&self.num) / p(&self.den)
    }

    /// `|H|^2` at normalised frequency `x`.
    fn mag2(&self, x: f64) -> f64 {
        let x2 = x * x;
        let p = |c: &[f64; 3]| {
            let re = c[2] - c[0] * x2;
            let im = c[1] * x;
            re * re + im * im
        };
        p(&self.num) / p(&self.den)
    }

    /// Digital biquad at sample rate `fs` with the normalised frequency 1 at `f0` Hz.
    pub fn design(&self, fs: f64, f0: f64, d: Discretisation) -> Coeffs {
        match d {
            Discretisation::Bilinear => self.bilinear(fs, f0),
            Discretisation::Matched => {
                let b = self.bilinear(fs, f0);
                if f0 < fs / 8.0 {
                    return b;
                }
                match self.matched(fs, f0) {
                    Some(m) => {
                        let (ml, ma) = self.max_dev_db(&m, fs, f0);
                        let (bl, ba) = self.max_dev_db(&b, fs, f0);
                        if ma < ba && ml <= bl + 0.02 {
                            m
                        } else {
                            b
                        }
                    }
                    None => b,
                }
            }
        }
    }

    /// Max |dB| deviation of `c` from this prototype at the check frequencies `f0 * {1/4, 1/2, 0.71, 1.41, 2,
    /// 4}` and `fs * {1/16, 1/8, 0.25, 0.35, 0.45}` (below `0.47 fs`; points where the prototype is below
    /// -60 dB are skipped): `(below fs/4, all)`.
    pub fn max_dev_db(&self, c: &Coeffs, fs: f64, f0: f64) -> (f64, f64) {
        let pts = [
            f0 * 0.25,
            f0 * 0.5,
            f0 * core::f64::consts::FRAC_1_SQRT_2,
            f0 * core::f64::consts::SQRT_2,
            f0 * 2.0,
            f0 * 4.0,
            fs * 0.0625,
            fs * 0.125,
            fs * 0.25,
            fs * 0.35,
            fs * 0.45,
        ];
        let (mut low, mut all) = (0.0f64, 0.0f64);
        for f in pts {
            if f >= 0.47 * fs {
                continue;
            }
            let a = self.mag2(f / f0);
            if a < 1e-6 {
                continue;
            }
            let d = c.response(fs, f).norm();
            let e = (10.0 * (d * d / a).log10()).abs();
            all = all.max(e);
            if f < 0.25 * fs {
                low = low.max(e);
            }
        }
        (low, all)
    }

    /// Bilinear transform pre-warped at `f0` (`K = tan(pi f0/fs)`, `f0` clamped below Nyquist).
    pub fn bilinear(&self, fs: f64, f0: f64) -> Coeffs {
        let k = (PI * f0.clamp(1e-6, fs * 0.4999) / fs).tan();
        if self.first_order() {
            let p = |c: &[f64; 3]| (c[1] + c[2] * k, c[2] * k - c[1]);
            let (n0, n1) = p(&self.num);
            let (d0, d1) = p(&self.den);
            return Coeffs::from_raw(n0, n1, 0.0, d0, d1, 0.0);
        }
        let kk = k * k;
        let p = |c: &[f64; 3]| {
            (
                c[0] + c[1] * k + c[2] * kk,
                2.0 * (c[2] * kk - c[0]),
                c[0] - c[1] * k + c[2] * kk,
            )
        };
        let (n0, n1, n2) = p(&self.num);
        let (d0, d1, d2) = p(&self.den);
        Coeffs::from_raw(n0, n1, n2, d0, d1, d2)
    }

    /// Magnitude-matched design, `None` when it does not exist (see [`Discretisation::Matched`]).
    pub fn matched(&self, fs: f64, f0: f64) -> Option<Coeffs> {
        if !(f0 > 0.0 && f0 < 0.45 * fs) {
            return None;
        }
        let w0 = 2.0 * PI * f0 / fs;
        let x_ny = fs / (2.0 * f0);
        let s1 = (w0 / 2.0).sin();
        let p1 = s1 * s1; // sin^2(w/2) at f0
        let p0 = 1.0 - p1;
        let hm = self.mag2(1.0);
        if self.first_order() {
            let [_, d1, d0] = self.den;
            if d1 == 0.0 || d0 / d1 <= 0.0 {
                return None;
            }
            let a1 = -(-w0 * d0 / d1).exp();
            let (aa0, aa1) = ((1.0 + a1) * (1.0 + a1), (1.0 - a1) * (1.0 - a1));
            if self.num[2] == 0.0 {
                // zero at DC (high-pass): b = g (1, -1); |num|^2 = 4 g^2 sin^2(w/2)
                let g = (hm * (aa0 * p0 + aa1 * p1) / (4.0 * p1)).sqrt();
                return Some(Coeffs::from_raw(g, -g, 0.0, 1.0, a1, 0.0));
            }
            let sb0 = (aa0 * self.mag2(0.0)).sqrt();
            let sb1 = (aa1 * self.mag2(x_ny)).sqrt();
            return Some(Coeffs::from_raw(
                (sb0 + sb1) / 2.0,
                (sb0 - sb1) / 2.0,
                0.0,
                1.0,
                a1,
                0.0,
            ));
        }
        let [d2, d1, d0] = self.den;
        if d2 <= 0.0 || d0 <= 0.0 || d1 <= 0.0 {
            return None;
        }
        let wp = w0 * (d0 / d2).sqrt();
        let zeta = d1 / (2.0 * (d0 * d2).sqrt());
        let e = (-zeta * wp).exp();
        let a1 = if zeta <= 1.0 {
            -2.0 * e * ((1.0 - zeta * zeta).sqrt() * wp).cos()
        } else {
            -2.0 * e * ((zeta * zeta - 1.0).sqrt() * wp).cosh()
        };
        let a2 = e * e;
        let aa0 = (1.0 + a1 + a2) * (1.0 + a1 + a2);
        let aa1 = (1.0 - a1 + a2) * (1.0 - a1 + a2);
        let aa2 = -4.0 * a2;
        let p2 = 4.0 * p0 * p1;
        let den_m = aa0 * p0 + aa1 * p1 + aa2 * p2;
        if self.num[1] == 0.0 && self.num[2] == 0.0 {
            // double zero at DC (high-pass): b = g (1, -2, 1); |num|^2 = 16 g^2 sin^4(w/2)
            let g = (hm * den_m / (16.0 * p1 * p1)).sqrt();
            return Some(Coeffs::from_raw(g, -2.0 * g, g, 1.0, a1, a2));
        }
        let bb0 = aa0 * self.mag2(0.0);
        let bb1 = aa1 * self.mag2(x_ny);
        let bb2 = (hm * den_m - bb0 * p0 - bb1 * p1) / p2;
        let (sb0, sb1) = (bb0.sqrt(), bb1.sqrt());
        let w = (sb0 + sb1) / 2.0;
        let disc = w * w + bb2;
        if disc.is_nan() || disc < 0.0 || w <= 0.0 {
            return None;
        }
        let b0 = (w + disc.sqrt()) / 2.0;
        let b1 = (sb0 - sb1) / 2.0;
        let b2 = -bb2 / (4.0 * b0);
        Some(Coeffs::from_raw(b0, b1, b2, 1.0, a1, a2))
    }
}

/// Analog prototypes (s normalised to the band frequency) of the X32 EQ band types (X007,
/// `docs/research/reference-curves.md` section 1; X32-Edit `eqHelper` types 16..21) and the cut sections of its
/// crossover types. Gains in dB, `G = 10^(|g|/20)`.
pub mod proto {
    use super::AnalogSection;
    use core::f64::consts::SQRT_2;

    /// Constant-Q (RBJ) peak: `(s^2 + s A/Q + 1) / (s^2 + s/(A Q) + 1)`, `A = 10^(g/40)`. Boost and cut with the
    /// same `q` are exact inverses.
    pub fn peak(q: f64, gain_db: f64) -> AnalogSection {
        let a = 10f64.powf(gain_db / 40.0);
        AnalogSection::new([1.0, a / q, 1.0], [1.0, 1.0 / (a * q), 1.0])
    }

    /// X32 VEQ ("vintage" peak): boost `(s^2 + s G/Q + 1) / (s^2 + s/Q + 1)` (pole Q fixed, so the bell widens
    /// with gain), cut its exact inverse. Identical to [`peak`] with `Q' = Q 10^(-|g|/40)`.
    pub fn vintage_peak(q: f64, gain_db: f64) -> AnalogSection {
        let g = 10f64.powf(gain_db.abs() / 20.0);
        let s = AnalogSection::new([1.0, g / q, 1.0], [1.0, 1.0 / q, 1.0]);
        if gain_db >= 0.0 {
            s
        } else {
            s.inverse()
        }
    }

    /// 2nd-order shelf with Butterworth poles: low `(s^2 + sqrt(2G) s + G) / (s^2 + sqrt(2) s + 1)`, high
    /// `(G s^2 + sqrt(2G) s + 1) / (s^2 + sqrt(2) s + 1)`; cut = inverse. `f0` is the corner on the unity side
    /// (|H(f0)|^2 = (G^2 + 1)/2).
    pub fn shelf(high: bool, gain_db: f64) -> AnalogSection {
        let g = 10f64.powf(gain_db.abs() / 20.0);
        let r = (2.0 * g).sqrt();
        let num = if high { [g, r, 1.0] } else { [1.0, r, g] };
        let s = AnalogSection::new(num, [1.0, SQRT_2, 1.0]);
        if gain_db >= 0.0 {
            s
        } else {
            s.inverse()
        }
    }

    /// 2nd-order low-pass `1 / (s^2 + s/Q + 1)`.
    pub fn lowpass2(q: f64) -> AnalogSection {
        AnalogSection::new([0.0, 0.0, 1.0], [1.0, 1.0 / q, 1.0])
    }

    /// 2nd-order high-pass `s^2 / (s^2 + s/Q + 1)`.
    pub fn highpass2(q: f64) -> AnalogSection {
        AnalogSection::new([1.0, 0.0, 0.0], [1.0, 1.0 / q, 1.0])
    }

    /// 1st-order low-pass `1 / (s + 1)`.
    pub fn lowpass1() -> AnalogSection {
        AnalogSection::new([0.0, 0.0, 1.0], [0.0, 1.0, 1.0])
    }

    /// 1st-order high-pass `s / (s + 1)`.
    pub fn highpass1() -> AnalogSection {
        AnalogSection::new([0.0, 1.0, 0.0], [0.0, 1.0, 1.0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn bits(b: u64) -> f64 {
        f64::from_bits(b)
    }

    #[test]
    fn orfanidis_gain_inverse_and_nyquist() {
        for &f0 in &[100.0, 1000.0, 8000.0, 15_000.0] {
            for &q in &[0.3, 1.0, 4.0, 10.0] {
                for &g in &[-15.0, -6.0, 3.0, 15.0] {
                    let c = peak_orfanidis(FS, f0, q, g);
                    assert!((c.magnitude_db(FS, f0) - g).abs() < 0.01, "{f0} {q} {g}");
                    // Nyquist gain = analog prototype's (while the upper band edge is below Nyquist)
                    let w0 = 2.0 * PI * f0 / FS;
                    let upper = w0 * ((1.0 + 1.0 / (4.0 * q * q)).sqrt() + 1.0 / (2.0 * q));
                    if upper < PI {
                        let ny = c.response_w(PI).db();
                        let an = peak_analog_db(f0, q, g, FS / 2.0);
                        assert!((ny - an).abs() < 0.01, "{f0} {q} {g}: {ny} vs {an}");
                    }
                    // boost/cut inverse
                    let inv = peak_orfanidis(FS, f0, q, -g);
                    for f in [50.0, 500.0, 5000.0, 20_000.0] {
                        let s = c.magnitude_db(FS, f) + inv.magnitude_db(FS, f);
                        assert!(s.abs() < 0.01, "{f0} {q} {g} @ {f}: {s}");
                    }
                }
            }
        }
        // low frequencies: same as RBJ
        for f in [20.0, 60.0, 100.0, 200.0, 1000.0] {
            let a = peak_orfanidis(FS, 100.0, 1.4, 9.0).magnitude_db(FS, f);
            let b = Coeffs::peak(FS, 100.0, 1.4, 9.0).magnitude_db(FS, f);
            assert!((a - b).abs() < 0.05, "{f}: {a} {b}");
        }
        // decramping: 12 kHz bell at 16 kHz is closer to analog than RBJ
        let a = peak_orfanidis(FS, 12_000.0, 1.0, 12.0).magnitude_db(FS, 16_000.0);
        let b = Coeffs::peak(FS, 12_000.0, 1.0, 12.0).magnitude_db(FS, 16_000.0);
        let an = peak_analog_db(12_000.0, 1.0, 12.0, 16_000.0);
        assert!(
            (a - an).abs() < (b - an).abs() && (a - an).abs() < 0.6,
            "{a} {b} {an}"
        );
        assert_eq!(peak_orfanidis(FS, 1000.0, 1.0, 0.0), Coeffs::IDENTITY);
    }

    #[test]
    fn massberg_matches_analog_at_dc_f0_nyquist() {
        let analog = |f0: f64, q: f64, f: f64| {
            let x = f / f0;
            let r = 1.0 - x * x;
            let i = x / q;
            -10.0 * (r * r + i * i).log10()
        };
        for &f0 in &[100.0, 1000.0, 8000.0, 16_000.0, 20_000.0] {
            for &q in &[0.5, 0.707, 2.0, 5.0] {
                let c = lowpass_matched(FS, f0, q);
                assert!(c.magnitude_db(FS, 1.0).abs() < 0.01, "{f0} {q} dc");
                let ny = c.response_w(PI).db();
                assert!(
                    (ny - analog(f0, q, FS / 2.0)).abs() < 0.05,
                    "{f0} {q} nyq {ny}"
                );
                let at = c.magnitude_db(FS, f0);
                assert!((at - analog(f0, q, f0)).abs() < 0.5, "{f0} {q} f0 {at}");
            }
            let c = lowpass1_matched(FS, f0);
            assert!(c.magnitude_db(FS, 1.0).abs() < 0.01);
            let an = |f: f64| -10.0 * (1.0 + (f / f0) * (f / f0)).log10();
            assert!(
                (c.response_w(PI).db() - an(FS / 2.0)).abs() < 0.05,
                "{f0} lp1 nyq"
            );
            assert!((c.magnitude_db(FS, f0) - an(f0)).abs() < 0.5, "{f0} lp1 f0");
        }
        // well below Nyquist: same as bilinear Butterworth
        let a = lowpass_matched(FS, 200.0, 0.707).magnitude_db(FS, 400.0);
        let b = Coeffs::lowpass(FS, 200.0, 0.707).magnitude_db(FS, 400.0);
        assert!((a - b).abs() < 0.05);
    }

    #[test]
    fn bessel_tables_and_normalisations() {
        // order 2 phase-normalised = Q 1/sqrt(3) at f (WING BS12)
        let (p, a0) = bessel_poles(2);
        let sc = a0.sqrt();
        let w = p[0].norm() / sc;
        let q = p[0].norm() / (-2.0 * p[0].re);
        assert!((w - 1.0).abs() < 1e-9 && (q - 1.0 / 3f64.sqrt()).abs() < 1e-9);
        // order 4 phase-normalised = WING BS24 sections (f*1.0588 Q .806, f*0.9444 Q .522)
        let (p, a0) = bessel_poles(4);
        let sc = a0.powf(0.25);
        let mut got: Vec<(f64, f64)> = p[..4]
            .iter()
            .filter(|z| z.im > 0.0)
            .map(|z| (z.norm() / sc, z.norm() / (-2.0 * z.re)))
            .collect();
        got.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        assert!(
            (got[0].0 - bits(0x3fee38eecdc259f1)).abs() < 2e-3,
            "{got:?}"
        );
        assert!((got[0].1 - 0.5219).abs() < 2e-3);
        assert!((got[1].0 - bits(0x3ff0f0eaa2ba6e6a)).abs() < 2e-3);
        assert!((got[1].1 - 0.8055).abs() < 2e-3);
        // -3 dB normalisation, all orders, LP and HP
        for n in 1..=8 {
            let f0 = 1000.0;
            let lp = bessel(CutKind::Lowpass, FS, f0, n, BesselNorm::Db3);
            assert!((lp.response(FS, f0).db() + 3.0103).abs() < 0.05, "lp {n}");
            assert!(lp.response(FS, 10.0).db().abs() < 0.01);
            let hp = bessel(CutKind::Highpass, FS, f0, n, BesselNorm::Db3);
            assert!((hp.response(FS, f0).db() + 3.0103).abs() < 0.05, "hp {n}");
            assert!(hp.response(FS, 20_000.0).db().abs() < 0.2);
            assert_eq!(lp.len, n.div_ceil(2));
        }
        // phase-normalised BS12 is -4.77 dB at f (bilinear, f << fs)
        let bs12 = bessel(CutKind::Highpass, FS, 100.0, 2, BesselNorm::Phase);
        assert!((bs12.response(FS, 100.0).db() + 4.77).abs() < 0.02);
        // delay-normalised: group delay at DC = 1/(2 pi f)
        let f0 = 500.0;
        let d = bessel(CutKind::Lowpass, FS, f0, 4, BesselNorm::Delay);
        let df = 0.5;
        let ph = |f: f64| d.response(FS, f).arg();
        let gd = -(ph(10.0 + df) - ph(10.0)) / (2.0 * PI * df);
        assert!((gd * 2.0 * PI * f0 - 1.0).abs() < 0.01, "{gd}");
    }

    #[test]
    fn first_order_shelf_and_tilt() {
        let c = shelf1(FS, 1000.0, 4000.0, 0.5);
        assert!((c.magnitude_db(FS, 0.1) - 20.0 * 0.5f64.log10()).abs() < 1e-6);
        let t = tilt(FS, 1000.0, 6.0);
        assert!(t.magnitude_db(FS, 1000.0).abs() < 0.05);
        assert!((t.magnitude_db(FS, 10.0) + 3.0).abs() < 0.05);
        assert!((t.magnitude_db(FS, 20_000.0) - 3.0).abs() < 0.3);
        let t = tilt(FS, 650.0, -6.0);
        assert!((t.magnitude_db(FS, 10.0) - 3.0).abs() < 0.05);
    }

    #[test]
    fn lr_splits_sum_flat() {
        for order in [2, 4, 8] {
            let mut x = LrCrossover::new(FS, 1000.0, order);
            // impulse response of lo + hi has flat magnitude
            let mut h = vec![0.0; 8192];
            for (i, v) in h.iter_mut().enumerate() {
                let (l, hh) = x.split(if i == 0 { 1.0 } else { 0.0 });
                *v = l + hh;
            }
            for f in [20.0, 300.0, 1000.0, 3000.0, 15_000.0] {
                let m = crate::dtft(&h, 2.0 * PI * f / FS).db();
                assert!(m.abs() < 0.01, "LR{order} {f}: {m}");
            }
            assert_eq!(x.allpass().len(), (order / 4).max(1));
            x.reset();
            x.flush_denormals();
        }
        for order in [2, 4, 8] {
            let mut s = BandSplitter::new(FS, &[80.0, 320.0, 1260.0, 5000.0], order);
            assert_eq!(s.bands(), 5);
            let mut out = [0.0f32; MAX_BANDS];
            let mut h = vec![0.0; 16_384];
            let mut b0 = vec![0.0; 16_384];
            for (i, v) in h.iter_mut().enumerate() {
                s.split(if i == 0 { 1.0 } else { 0.0 }, &mut out);
                *v = out[..5].iter().map(|&x| x as f64).sum();
                b0[i] = out[0] as f64;
            }
            for f in [20.0, 80.0, 200.0, 1000.0, 4000.0, 12_000.0] {
                let m = crate::dtft(&h, 2.0 * PI * f / FS).db();
                assert!(m.abs() < 0.02, "split LR{order} {f}: {m}");
            }
            // lowest band: -6 dB at its crossover, strongly down two octaves above
            assert!((crate::dtft(&b0, 2.0 * PI * 80.0 / FS).db() + 6.02).abs() < 0.1);
            // two octaves above: LR2 -12.3 dB (1 / (1 + 4^2)), LR4/LR8 far below -20 dB
            let lim = if order == 2 { -12.0 } else { -20.0 };
            assert!(crate::dtft(&b0, 2.0 * PI * 320.0 / FS).db() < lim);
            s.reset();
        }
    }

    #[test]
    fn analog_section_bilinear_is_warped_analog() {
        let secs = [
            proto::peak(2.0, 9.0),
            proto::vintage_peak(0.7, -12.0),
            proto::shelf(false, 6.0),
            proto::shelf(true, -15.0),
            proto::lowpass2(0.5219),
            proto::highpass2(1.3066),
            proto::lowpass1(),
            proto::highpass1(),
        ];
        for s in &secs {
            for &f0 in &[30.0, 1000.0, 9000.0, 20_000.0] {
                let c = s.bilinear(FS, f0);
                let k0 = (PI * f0 / FS).tan();
                for f in [20.0, 200.0, 2000.0, 12_000.0, 23_000.0] {
                    let x = (PI * f / FS).tan() / k0;
                    let d = c.magnitude_db(FS, f) - s.response(x).db();
                    assert!(d.abs() < 1e-6, "{s:?} {f0} {f}: {d}");
                    let ph = (c.response(FS, f).arg() - s.response(x).arg()).sin();
                    assert!(ph.abs() < 1e-6, "{s:?} {f0} {f}: phase");
                }
            }
        }
        // 2nd-order cut equals the RBJ cookbook design
        let a = proto::highpass2(0.707).bilinear(FS, 120.0);
        let b = Coeffs::highpass(FS, 120.0, 0.707);
        for f in [30.0, 120.0, 1000.0] {
            assert!((a.magnitude_db(FS, f) - b.magnitude_db(FS, f)).abs() < 1e-9);
        }
    }

    #[test]
    fn veq_is_proportional_q_peak_and_inverts() {
        for &q in &[0.3, 1.0, 4.0, 10.0] {
            for &g in &[-15.0, -6.0, 3.0, 15.0] {
                let v = proto::vintage_peak(q, g);
                let p = proto::peak(q * 10f64.powf(-f64::abs(g) / 40.0), g);
                let inv = proto::vintage_peak(q, -g);
                for x in [0.05, 0.5, 0.9, 1.0, 1.3, 4.0, 30.0] {
                    assert!((v.response(x).db() - p.response(x).db()).abs() < 1e-9);
                    assert!((v.response(x).db() + inv.response(x).db()).abs() < 1e-9);
                }
                assert!((v.response(1.0).db() - g).abs() < 1e-9);
            }
        }
        // +12 dB, Q 3.72 one octave up (analog; X007 quotes +0.47 / +1.59 dB on the 96 kHz display at 632 Hz)
        assert!((proto::peak(3.72, 12.0).response(2.0).db() - 0.488).abs() < 0.001);
        assert!((proto::vintage_peak(3.72, 12.0).response(2.0).db() - 1.650).abs() < 0.001);
        // shelf: +6 dB reads +3.96 dB at the corner; DC / HF asymptotes
        let ls = proto::shelf(false, 6.0);
        assert!((ls.response(1.0).db() - 3.96).abs() < 0.01);
        assert!((ls.response(1e-4).db() - 6.0).abs() < 1e-6);
        assert!(proto::shelf(true, -9.0).response(1e-4).db().abs() < 1e-6);
        assert!((proto::shelf(true, -9.0).response(1e4).db() + 9.0).abs() < 1e-6);
    }

    #[test]
    fn matched_sections_track_analog() {
        let cases = [
            (proto::peak(1.0, 12.0), 12_000.0),
            (proto::peak(4.0, -12.0), 8000.0),
            (proto::vintage_peak(2.0, 9.0), 10_000.0),
            (proto::shelf(true, 12.0), 10_000.0),
            (proto::shelf(false, -9.0), 3000.0),
            (proto::lowpass2(core::f64::consts::FRAC_1_SQRT_2), 12_000.0),
            (proto::highpass2(core::f64::consts::FRAC_1_SQRT_2), 8000.0),
            (proto::lowpass1(), 10_000.0),
            (proto::highpass1(), 5000.0),
        ];
        for (s, f0) in cases {
            let m = s.matched(FS, f0).expect("matched design exists");
            let b = s.bilinear(FS, f0);
            let an = |f: f64| s.response(f / f0).db();
            // exact at the matching points
            if s.num[2] != 0.0 {
                assert!((m.magnitude_db(FS, 1.0) - an(1.0)).abs() < 1e-3, "{s:?} dc");
            }
            if s.num[2] != 0.0 {
                assert!(
                    (m.response_w(PI).db() - an(FS / 2.0)).abs() < 1e-3,
                    "{s:?} nyq"
                );
            }
            if !s.first_order() {
                assert!((m.magnitude_db(FS, f0) - an(f0)).abs() < 1e-6, "{s:?} f0");
            }
            // closer to the analog prototype than the bilinear design above f0
            let err = |c: &Coeffs| {
                [1.2, 1.5, 1.8]
                    .iter()
                    .map(|r| (c.magnitude_db(FS, f0 * r) - an(f0 * r)).abs())
                    .fold(0.0, f64::max)
            };
            assert!(err(&m) < err(&b), "{s:?}: {} vs {}", err(&m), err(&b));
            assert!(err(&m) < 1.0, "{s:?}: {}", err(&m));
            // and the same as bilinear far below Nyquist
            let lo = proto::peak(1.0, 6.0);
            let d = lo
                .design(FS, 100.0, Discretisation::Matched)
                .magnitude_db(FS, 150.0)
                - lo.design(FS, 100.0, Discretisation::Bilinear)
                    .magnitude_db(FS, 150.0);
            assert!(d.abs() < 1e-3);
        }
        // no solution -> bilinear fallback
        assert!(proto::peak(1.0, 6.0).matched(FS, 23_000.0).is_none());
        assert_eq!(
            proto::peak(1.0, 6.0).design(FS, 23_000.0, Discretisation::Matched),
            proto::peak(1.0, 6.0).bilinear(FS, 23_000.0)
        );
    }
}
