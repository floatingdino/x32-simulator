//! Reverb / diffusion building blocks: Schroeder allpass, damped feedback comb, nested-free FDN helpers
//! (fast Walsh-Hadamard and Householder mixing, deterministic sign vectors, T60 loop gains).
//!
//! Forked from wing-simulator wing-blocks `models/fx_reverb/core.rs` (`hadamard`, `sign`, `flush`) and
//! `models/fx_delay.rs` (`Allpass`) @ 957b406. The Wing reverb *engine* (`ReverbCore`, presets) stays in the
//! FX family tasks (X041b/X041c/X041g); this module is only the generic pieces those engines share.
//!
//! - [`SchroederAllpass`]: `y = -g v + w`, `v = x + g w` (`w` = line output delayed `d`): flat magnitude,
//!   used for input diffusion and in-loop density.
//! - [`DampedComb`]: feedback comb with a one-pole low-pass in the loop (Schroeder-Moorer / "Freeverb" comb):
//!   decay set by [`t60_gain`], HF damping by the one-pole.
//! - [`hadamard`]: in-place normalised fast Walsh-Hadamard transform (`N` power of two, orthogonal, `H H = I`).
//! - [`householder`]: in-place `x - (2/N) sum(x)` reflection (orthogonal, O(N), any `N`).
//! - [`sign`]: deterministic +-1 hash pattern for FDN injection / output vectors (decorrelated L/R).
//! - [`t60_gain`]: per-pass gain of a loop of `delay` samples for a decay of `t60` seconds.

use crate::delay::DelayLine;

/// Magnitude below which loop state is flushed to zero (prevents denormal tails without FTZ).
pub const FLUSH: f32 = 1e-15;

#[inline(always)]
pub fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH {
        0.0
    } else {
        x
    }
}

/// Loop gain for a recirculating delay of `delay_samples` so that the level falls by 60 dB in `t60_s`:
/// `10^(-3 d / (t60 fs))`.
#[inline]
pub fn t60_gain(delay_samples: f64, t60_s: f64, fs: f64) -> f64 {
    if t60_s <= 0.0 {
        return 0.0;
    }
    10f64.powf(-3.0 * delay_samples / (t60_s * fs))
}

/// Deterministic +-1 pattern (hash of `seed` and `i`).
pub const fn sign(seed: u32, i: usize) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ (i as u32).wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    if x & 1 == 0 {
        1.0
    } else {
        -1.0
    }
}

/// In-place normalised fast Walsh-Hadamard transform (orthogonal, self-inverse). `N` must be a power of two.
#[inline(always)]
pub fn hadamard<const N: usize>(x: &mut [f32; N]) {
    debug_assert!(N.is_power_of_two());
    let mut h = 1;
    while h < N {
        let mut i = 0;
        while i < N {
            for j in i..i + h {
                let (a, b) = (x[j], x[j + h]);
                x[j] = a + b;
                x[j + h] = a - b;
            }
            i += 2 * h;
        }
        h *= 2;
    }
    let k = 1.0 / (N as f32).sqrt();
    for v in x.iter_mut() {
        *v *= k;
    }
}

/// In-place Householder reflection `x - (2/N) (sum x) 1` (orthogonal, self-inverse, O(N)).
#[inline(always)]
pub fn householder<const N: usize>(x: &mut [f32; N]) {
    let s: f32 = x.iter().sum::<f32>() * (2.0 / N as f32);
    for v in x.iter_mut() {
        *v -= s;
    }
}

/// Schroeder allpass on its own delay line (`d >= 1` samples, fixed at construction; read position may be
/// modulated with [`SchroederAllpass::tick_frac`]).
pub struct SchroederAllpass {
    line: DelayLine,
    d: usize,
}

impl SchroederAllpass {
    /// Allocates a line for up to `max_delay` samples and sets the delay to `d`.
    pub fn new(max_delay: usize, d: usize) -> Self {
        let max_delay = max_delay.max(1);
        Self {
            line: DelayLine::new(max_delay),
            d: d.clamp(1, max_delay),
        }
    }

    pub fn set_delay(&mut self, d: usize) {
        self.d = d.clamp(1, self.line.max_delay());
    }

    pub fn delay(&self) -> usize {
        self.d
    }

    pub fn reset(&mut self) {
        self.line.reset();
    }

    #[inline(always)]
    pub fn tick(&mut self, x: f32, g: f32) -> f32 {
        let w = self.line.read_int(self.d - 1);
        let v = flush(x + g * w);
        self.line.push(v);
        w - g * v
    }

    /// As [`SchroederAllpass::tick`] at a fractional (modulated) delay `d >= 2` (linear interpolation).
    #[inline(always)]
    pub fn tick_frac(&mut self, x: f32, g: f32, d: f32) -> f32 {
        let w = self.line.read_linear(d - 1.0);
        let v = flush(x + g * w);
        self.line.push(v);
        w - g * v
    }
}

/// Feedback comb with a one-pole low-pass in the loop: `y = line(d)`, `lp = (1-damp) y + damp lp`,
/// `line <- x + fb lp`. Output is `y`.
pub struct DampedComb {
    line: DelayLine,
    d: usize,
    lp: f32,
}

impl DampedComb {
    pub fn new(max_delay: usize, d: usize) -> Self {
        let max_delay = max_delay.max(1);
        Self {
            line: DelayLine::new(max_delay),
            d: d.clamp(1, max_delay),
            lp: 0.0,
        }
    }

    pub fn set_delay(&mut self, d: usize) {
        self.d = d.clamp(1, self.line.max_delay());
    }

    pub fn delay(&self) -> usize {
        self.d
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.lp = 0.0;
    }

    /// `fb` loop gain (use [`t60_gain`]), `damp` 0 (bright) .. <1 (dark).
    #[inline(always)]
    pub fn tick(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let y = self.line.read_int(self.d - 1);
        self.lp = flush(y + damp * (self.lp - y));
        self.line.push(x + fb * self.lp);
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hadamard_and_householder_are_orthogonal_involutions() {
        let x0: [f32; 8] = [1.0, -2.0, 0.5, 3.0, 0.0, -1.0, 2.0, 0.25];
        let e0: f32 = x0.iter().map(|v| v * v).sum();
        let mut x = x0;
        hadamard(&mut x);
        let e1: f32 = x.iter().map(|v| v * v).sum();
        assert!((e0 - e1).abs() < 1e-4);
        hadamard(&mut x);
        for (a, b) in x.iter().zip(&x0) {
            assert!((a - b).abs() < 1e-5);
        }
        let mut y = x0;
        householder(&mut y);
        let e2: f32 = y.iter().map(|v| v * v).sum();
        assert!((e0 - e2).abs() < 1e-4);
        householder(&mut y);
        for (a, b) in y.iter().zip(&x0) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn sign_vectors_are_balanced_and_distinct() {
        let a: Vec<f32> = (0..16).map(|i| sign(1, i)).collect();
        let b: Vec<f32> = (0..16).map(|i| sign(2, i)).collect();
        assert!(a.iter().all(|v| v.abs() == 1.0));
        assert_ne!(a, b);
        let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        assert!(dot.abs() < 16.0);
    }

    #[test]
    fn allpass_preserves_energy() {
        let mut ap = SchroederAllpass::new(200, 113);
        let n = 48_000;
        let mut e_out = 0.0f64;
        for i in 0..n {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = ap.tick(x, 0.7) as f64;
            e_out += y * y;
        }
        assert!((e_out - 1.0).abs() < 1e-4, "{e_out}");
        // impulse response: -g at 0, then (1-g^2) at d
        let mut ap = SchroederAllpass::new(10, 4);
        let h: Vec<f32> = (0..6)
            .map(|i| ap.tick(if i == 0 { 1.0 } else { 0.0 }, 0.5))
            .collect();
        assert!((h[0] + 0.5).abs() < 1e-7 && (h[4] - 0.75).abs() < 1e-7 && h[1] == 0.0);
        // fractional read equals integer read on integer delays
        let mut a = SchroederAllpass::new(64, 20);
        let mut b = SchroederAllpass::new(64, 20);
        for i in 0..200 {
            let x = (i as f32 * 0.1).sin();
            assert!((a.tick(x, 0.6) - b.tick_frac(x, 0.6, 20.0)).abs() < 1e-6);
        }
        assert_eq!(a.delay(), 20);
        a.set_delay(1000);
        assert_eq!(a.delay(), 64);
    }

    #[test]
    fn comb_decays_at_t60() {
        let fs = 48_000.0;
        let d = 1_557;
        let t60 = 1.5;
        let g = t60_gain(d as f64, t60, fs) as f32;
        let mut c = DampedComb::new(2000, d);
        // impulse, then measure echo peaks: after t60 the echo is -60 dB
        let mut peaks = vec![];
        for i in 0..(fs * 2.0) as usize {
            let y = c.tick(if i == 0 { 1.0 } else { 0.0 }, g, 0.0);
            if y != 0.0 {
                peaks.push((i, y));
            }
        }
        let k = (t60 * fs / d as f64).round() as usize; // echo index near t60
        let (i, y) = peaks[k - 1];
        let want_db = -60.0 * (i - d) as f64 / (t60 * fs); // first echo at d has gain 1
        assert!((20.0 * (y as f64).log10() - want_db).abs() < 0.05);
        // damping lowers HF loop gain: a dark comb loses energy faster
        let mut bright = DampedComb::new(2000, 100);
        let mut dark = DampedComb::new(2000, 100);
        let (mut eb, mut ed) = (0.0f32, 0.0f32);
        for i in 0..20_000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            eb += bright.tick(x, 0.9, 0.0).powi(2);
            ed += dark.tick(x, 0.9, 0.6).powi(2);
        }
        assert!(ed < eb);
        assert_eq!(t60_gain(10.0, 0.0, fs), 0.0);
        dark.reset();
        assert_eq!(dark.tick(0.0, 0.9, 0.5), 0.0);
    }
}
