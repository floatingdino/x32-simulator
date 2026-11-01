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
//! - [`allpass_of`]: all-pass with the poles of a section; [`LrCrossover`] and [`BandSplitter`]: LR4 / LR8
//!   two-way and N-way splits whose bands sum to an all-pass (flat magnitude), f64 state (forked from
//!   wing-simulator `fx_eqdyn/combinator.rs` `Xover` @ 957b406).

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

/// Linkwitz-Riley two-way split (order 4 or 8): `lo + hi` is an all-pass (flat magnitude). f64 state.
#[derive(Clone, Copy, Debug)]
pub struct LrCrossover {
    lp: [BiquadF64; 4],
    hp: [BiquadF64; 4],
    ap: [Coeffs; 2],
    n: usize,
}

impl LrCrossover {
    /// `order` 4 (24 dB/oct) or 8 (48 dB/oct).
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
        assert!(matches!(order, 4 | 8), "LR order 4 or 8");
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
        &self.ap[..self.n / 2]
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
        for order in [4, 8] {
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
            assert_eq!(x.allpass().len(), order / 4);
            x.reset();
            x.flush_denormals();
        }
        for order in [4, 8] {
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
            assert!(crate::dtft(&b0, 2.0 * PI * 320.0 / FS).db() < -20.0);
            s.reset();
        }
    }
}
