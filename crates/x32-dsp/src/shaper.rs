//! Static nonlinearities and antiderivative anti-aliasing (ADAA) for saturation, tube, tape and BBD stages.
//!
//! Forked from wing-simulator wing-blocks `models/fx_enhance.rs` (`Adaa`, `Sat`, `ln_cosh`), `models/fx_amp.rs`
//! (`Curve`, `Adaa2`, `RectAdaa`, `audio_taper`) and `models/fx_mod.rs`/`fx_delay.rs` (`soft_clip`/`sat`) @
//! 957b406. Model-specific voicings (amp stages, tone stacks, cabinets) stay in X041l/X041k.
//!
//! - [`soft_clip`]: Pade 3/2 tanh approximation, clamped at +-3 where it reaches +-1 with zero slope (cheap,
//!   no ADAA; use inside feedback loops at modest drive).
//! - [`ln_cosh`]: overflow-free `ln cosh x` (antiderivative of `tanh`).
//! - [`Adaa1`]: first-order ADAA of any shaper `f` with antiderivative `F`: `y = (F(x) - F(x1)) / (x - x1)`
//!   (half a sample of delay; falls back to `f` at the midpoint when `x ~ x1`).
//! - [`BiasedTanh`]: `tanh(u + b) - tanh(b)` with antiderivative and linear-part split (even harmonics from
//!   the bias: tube/exciter "Timbre"/"Even" controls).
//! - [`Curve`] + [`Adaa2`]: asymmetric cubic soft clipper with polynomial first/second antiderivatives and
//!   second-order ADAA (Bilbao, Esqueda, Parker, Valimaki 2017) with the linear part passed untouched; exactly
//!   one sample of delay.
//! - [`RectAdaa`]: first-order ADAA of the clipped rectifier `min(|x|, 1)` (sag / envelope detectors driven by
//!   distorted audio without folding harmonics to DC).
//! - [`audio_taper`]: log-pot taper `(e^(k p) - 1) / (e^k - 1)`.

/// Tolerance below which ADAA differences are treated as ill-conditioned.
pub const ADAA_EPS: f64 = 1e-6;

/// Cheap tanh-like soft clipper (Pade 3/2, clamped at +-3 where it reaches +-1).
#[inline(always)]
pub fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// `ln cosh x`, overflow-free.
#[inline]
pub fn ln_cosh(x: f64) -> f64 {
    let a = x.abs();
    a + (-2.0 * a).exp().ln_1p() - core::f64::consts::LN_2
}

/// Audio (log) pot taper: 0 -> 0, 1 -> 1, `(e^(k p) - 1) / (e^k - 1)`.
#[inline]
pub fn audio_taper(p: f64, k: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    (k * p).exp_m1() / k.exp_m1()
}

/// First-order antiderivative anti-aliasing state.
#[derive(Clone, Copy, Debug, Default)]
pub struct Adaa1 {
    px: f64,
    pf: f64,
}

impl Adaa1 {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `y = (F(x) - F(x_prev)) / (x - x_prev)`, with `f` the shaper and `big_f` its antiderivative.
    #[inline(always)]
    pub fn tick(&mut self, x: f64, f: impl Fn(f64) -> f64, big_f: impl Fn(f64) -> f64) -> f64 {
        let big = big_f(x);
        let dx = x - self.px;
        let y = if dx.abs() < ADAA_EPS {
            f(0.5 * (x + self.px))
        } else {
            (big - self.pf) / dx
        };
        self.px = x;
        self.pf = big;
        y
    }

    /// ADAA1 of `tanh`.
    #[inline(always)]
    pub fn tanh(&mut self, x: f64) -> f64 {
        self.tick(x, f64::tanh, ln_cosh)
    }
}

/// Biased tanh shaper `f(u) = tanh(u + b) - tanh(b)` (0 at 0) with its antiderivative and linear-part split.
#[derive(Clone, Copy, Debug)]
pub struct BiasedTanh {
    b: f64,
    tb: f64,
    c1: f64,
}

impl BiasedTanh {
    pub fn new(b: f64) -> Self {
        let tb = b.tanh();
        Self {
            b,
            tb,
            c1: 1.0 - tb * tb,
        }
    }

    /// Small-signal slope `f'(0)`.
    pub fn slope(&self) -> f64 {
        self.c1
    }

    #[inline(always)]
    pub fn f(&self, u: f64) -> f64 {
        (u + self.b).tanh() - self.tb
    }

    /// Antiderivative (`F(0) = ln cosh b`, constant irrelevant for ADAA).
    #[inline(always)]
    pub fn big_f(&self, u: f64) -> f64 {
        ln_cosh(u + self.b) - self.tb * u
    }

    /// Nonlinear remainder `f(u) - f'(0) u` (the generated harmonics only).
    #[inline(always)]
    pub fn r(&self, u: f64) -> f64 {
        self.f(u) - self.c1 * u
    }

    #[inline(always)]
    pub fn big_r(&self, u: f64) -> f64 {
        self.big_f(u) - 0.5 * self.c1 * u * u
    }
}

/// Knee end of the normalised cubic clipper `c(v) = v - (4/27) v^3` (`c(3/2) = 1`, `c'(3/2) = 0`).
const KNEE: f64 = 1.5;

/// Asymmetric cubic soft clipper `f(u) = L c(u / L)` with `c(v) = v - (4/27) v^3` for `|v| <= 3/2` and `+-1`
/// beyond; `L = lp` for `u >= 0` (output limit `+lp`), `L = ln` for `u < 0` (limit `-ln`). Unity slope at 0,
/// C1-continuous, polynomial first/second antiderivatives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub lp: f64,
    pub ln: f64,
    ip: f64,
    ineg: f64,
}

impl Curve {
    pub const fn new(lp: f64, ln: f64) -> Self {
        Self {
            lp,
            ln,
            ip: 1.0 / lp,
            ineg: 1.0 / ln,
        }
    }

    pub const fn sym(l: f64) -> Self {
        Self::new(l, l)
    }

    #[inline(always)]
    fn side(self, u: f64) -> (f64, f64) {
        if u >= 0.0 {
            (self.lp, self.ip)
        } else {
            (self.ln, self.ineg)
        }
    }

    #[inline(always)]
    pub fn f(self, u: f64) -> f64 {
        let (l, il) = self.side(u);
        let v = (u * il).clamp(-KNEE, KNEE);
        l * (v - (4.0 / 27.0) * v * v * v)
    }

    /// First antiderivative (`F1(0) = 0`).
    #[inline(always)]
    pub fn f1(self, u: f64) -> f64 {
        let (l, il) = self.side(u);
        let v = u * il;
        let a = v.abs();
        let c = if a <= KNEE {
            let v2 = v * v;
            v2 * (0.5 - v2 * (1.0 / 27.0))
        } else {
            a - 9.0 / 16.0
        };
        l * l * c
    }

    /// Second antiderivative (`F2(0) = 0`).
    #[inline(always)]
    pub fn f2(self, u: f64) -> f64 {
        let (l, il) = self.side(u);
        let v = u * il;
        let a = v.abs();
        let c = if a <= KNEE {
            let v2 = v * v;
            v * v2 * (1.0 / 6.0 - v2 * (1.0 / 135.0))
        } else {
            (0.5 * v * v - (9.0 / 16.0) * a + 0.225).copysign(v)
        };
        l * l * l * c
    }
}

/// Second-order ADAA of one [`Curve`], linear part passed untouched: `y_n = u_(n-1) + ADAA2[f - id]`.
/// Delay: exactly one sample for every signal. The linear-part correction removes ADAA2's low-pass droop, so
/// with a heavily driven input close to Nyquist it adds back HF energy of the *input*: run it oversampled
/// (2x/4x, [`crate::oversample`]) as the amp/tube models do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Adaa2 {
    x1: f64,
    x2: f64,
    f2_1: f64,
    d1: f64,
}

impl Adaa2 {
    /// Ill-conditioning threshold factor.
    const EPS: f64 = 2e-5;

    #[inline(always)]
    pub fn tick(&mut self, c: Curve, x0: f64) -> f64 {
        let tol = Self::EPS * x0.abs() + 1e-12;
        let f2_0 = c.f2(x0);
        let dx = x0 - self.x1;
        let dx2 = x0 - self.x2;
        let df = f2_0 - self.f2_1;
        let (d0, y) = if dx.abs() > tol && dx2.abs() > tol {
            let r = 1.0 / (dx * dx2);
            (df * dx2 * r, 2.0 * (df - self.d1 * dx) * r)
        } else {
            self.slow(c, x0, dx, dx2, df, tol)
        };
        let lin = (2.0 * self.x1 - x0 - self.x2) * (1.0 / 3.0);
        self.x2 = self.x1;
        self.x1 = x0;
        self.f2_1 = f2_0;
        self.d1 = d0;
        y + lin
    }

    #[cold]
    #[inline(never)]
    fn slow(&self, c: Curve, x0: f64, dx: f64, dx2: f64, df: f64, tol: f64) -> (f64, f64) {
        let d0 = if dx.abs() > tol {
            df / dx
        } else {
            c.f1(0.5 * (x0 + self.x1))
        };
        let y = if dx2.abs() > tol {
            2.0 * (d0 - self.d1) / dx2
        } else {
            let xb = 0.5 * (x0 + self.x2);
            let delta = xb - self.x1;
            if delta.abs() > tol {
                2.0 / delta * (c.f1(xb) + (c.f2(self.x1) - c.f2(xb)) / delta)
            } else {
                c.f(0.5 * (xb + self.x1))
            }
        };
        (d0, y)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// First-order ADAA of the clipped rectifier `h(x) = min(|x|, 1)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RectAdaa {
    x1: f64,
    h1: f64,
}

impl RectAdaa {
    #[inline(always)]
    fn h(x: f64) -> f64 {
        let a = x.abs();
        if a <= 1.0 {
            0.5 * x * a
        } else {
            (a - 0.5).copysign(x)
        }
    }

    #[inline(always)]
    pub fn tick(&mut self, x: f64) -> f64 {
        let h = Self::h(x);
        let dx = x - self.x1;
        let y = if dx.abs() > 1e-9 {
            (h - self.h1) / dx
        } else {
            (0.5 * (x + self.x1)).abs().min(1.0)
        };
        self.x1 = x;
        self.h1 = h;
        y
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f64::consts::PI;

    /// Power (dB re full-scale sine) of `x` at frequency `f` (Goertzel over the whole buffer, Hann window).
    fn power_db(x: &[f64], f: f64, fs: f64) -> f64 {
        let n = x.len();
        let w = 2.0 * PI * f / fs;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let win = 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos();
            re += v * win * (w * i as f64).cos();
            im -= v * win * (w * i as f64).sin();
        }
        20.0 * ((re * re + im * im).sqrt() / (0.25 * n as f64)).log10()
    }

    /// Worst alias level (dB) among folded harmonics 2..40 of `f0` that land away from true harmonics.
    fn worst_alias(y: &[f64], f0: f64, fs: f64) -> f64 {
        let mut worst = f64::NEG_INFINITY;
        for k in 2..40 {
            let fk = k as f64 * f0;
            if fk < fs / 2.0 {
                continue;
            }
            let mut a = fk % fs;
            if a > fs / 2.0 {
                a = fs - a;
            }
            if a < 50.0 {
                continue;
            }
            worst = worst.max(power_db(y, a, fs));
        }
        worst
    }

    #[test]
    fn soft_clip_and_ln_cosh() {
        assert_eq!(soft_clip(10.0), 1.0);
        assert_eq!(soft_clip(-10.0), -1.0);
        assert!((soft_clip(0.01) - 0.01).abs() < 1e-6);
        assert!((soft_clip(0.5) - 0.5f32.tanh()).abs() < 0.01);
        for x in [-800.0f64, -3.0, 0.0, 0.7, 5.0, 900.0] {
            let want = if x.abs() < 20.0 {
                f64::cosh(x).ln()
            } else {
                x.abs() - core::f64::consts::LN_2
            };
            assert!((ln_cosh(x) - want).abs() < 1e-9, "{x}");
        }
        assert_eq!(audio_taper(0.0, 3.0), 0.0);
        assert!((audio_taper(1.0, 3.0) - 1.0).abs() < 1e-12);
        assert!(audio_taper(0.5, 3.0) < 0.5);
    }

    #[test]
    fn antiderivatives_are_consistent() {
        // numeric derivative of F1 = f, of F2 = F1
        let c = Curve::new(0.8, 1.3);
        let bt = BiasedTanh::new(0.3);
        let h = 1e-5;
        for i in -40..=40 {
            let u = i as f64 * 0.07;
            let d1 = (c.f1(u + h) - c.f1(u - h)) / (2.0 * h);
            let d2 = (c.f2(u + h) - c.f2(u - h)) / (2.0 * h);
            assert!((d1 - c.f(u)).abs() < 1e-6, "{u}");
            assert!((d2 - c.f1(u)).abs() < 1e-6, "{u}");
            let db = (bt.big_f(u + h) - bt.big_f(u - h)) / (2.0 * h);
            assert!((db - bt.f(u)).abs() < 1e-6);
            let dr = (bt.big_r(u + h) - bt.big_r(u - h)) / (2.0 * h);
            assert!((dr - bt.r(u)).abs() < 1e-6);
        }
        assert!((c.f(10.0) - 0.8).abs() < 1e-12 && (c.f(-10.0) + 1.3).abs() < 1e-12);
        assert!((bt.f(0.0)).abs() < 1e-15);
        assert!((bt.slope() - (1.0 - 0.3f64.tanh().powi(2))).abs() < 1e-15);
        assert_eq!(Curve::sym(1.0), Curve::new(1.0, 1.0));
    }

    #[test]
    fn adaa_reduces_aliasing() {
        let fs = 48_000.0;
        let f0 = 4_567.0;
        let n = 16_384;
        let drive = 6.0;
        let x: Vec<f64> = (0..n)
            .map(|i| drive * (2.0 * PI * f0 * i as f64 / fs).sin())
            .collect();
        // tanh: naive vs ADAA1
        let naive: Vec<f64> = x.iter().map(|v| v.tanh()).collect();
        let mut a1 = Adaa1::default();
        let ad1: Vec<f64> = x.iter().map(|&v| a1.tanh(v)).collect();
        let (wn, wa) = (worst_alias(&naive, f0, fs), worst_alias(&ad1, f0, fs));
        assert!(
            wa < wn - 6.0,
            "ADAA1 tanh: naive {wn:.1} dB, adaa {wa:.1} dB"
        );
        // cubic clipper: naive vs ADAA2
        let c = Curve::sym(1.0);
        let naive: Vec<f64> = x.iter().map(|&v| c.f(v)).collect();
        let mut a2 = Adaa2::default();
        let ad2: Vec<f64> = x.iter().map(|&v| a2.tick(c, v)).collect();
        let (wn, wa) = (worst_alias(&naive, f0, fs), worst_alias(&ad2, f0, fs));
        assert!(
            wa < wn - 10.0,
            "ADAA2 curve: naive {wn:.1} dB, adaa {wa:.1} dB"
        );
        // fundamental preserved at low frequency (relative to fs, i.e. at oversampled rates)
        let f1 = 501.0;
        let x: Vec<f64> = (0..n)
            .map(|i| drive * (2.0 * PI * f1 * i as f64 / fs).sin())
            .collect();
        let naive: Vec<f64> = x.iter().map(|&v| c.f(v)).collect();
        a2.reset();
        let ad2: Vec<f64> = x.iter().map(|&v| a2.tick(c, v)).collect();
        let (fund_n, fund_a) = (power_db(&naive, f1, fs), power_db(&ad2, f1, fs));
        assert!((fund_n - fund_a).abs() < 0.1, "{fund_n} {fund_a}");
    }

    #[test]
    fn adaa2_small_signal_is_one_sample_delay() {
        let c = Curve::sym(1.0);
        let mut a = Adaa2::default();
        let mut prev = 0.0;
        for i in 0..200 {
            let x = 0.01 * (i as f64 * 0.05).sin();
            let y = a.tick(c, x);
            assert!((y - prev).abs() < 1e-4, "{i}: {y} vs {prev}");
            prev = x;
        }
        // constant input converges to f(x) (slow path)
        a.reset();
        let mut y = 0.0;
        for _ in 0..4 {
            y = a.tick(c, 2.0);
        }
        assert!((y - 1.0).abs() < 1e-9);
    }

    #[test]
    fn rect_adaa_tracks_rectifier() {
        let mut r = RectAdaa::default();
        let mut y = 0.0;
        for _ in 0..3 {
            y = r.tick(-0.4);
        }
        assert!((y - 0.4).abs() < 1e-12);
        for _ in 0..3 {
            y = r.tick(3.0);
        }
        assert!((y - 1.0).abs() < 1e-12);
        r.reset();
        let b = BiasedTanh::new(0.0);
        let mut a = Adaa1::default();
        let v = a.tick(0.5, |u| b.f(u), |u| b.big_f(u));
        assert!(v > 0.0 && v < 0.5);
        a.reset();
    }
}
