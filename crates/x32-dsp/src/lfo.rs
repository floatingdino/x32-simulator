//! Modulation sources: phase-accumulator LFO, waveform shapes, deterministic noise, smoothed random drift and
//! sample-and-hold.
//!
//! Forked from wing-simulator wing-blocks `models/fx_mod.rs` (`Lfo`, `wave`) and `models/fx_delay.rs` (`Rng`,
//! `Drift`) @ 957b406, generalised (unipolar shapes, square/saw/ramp, sample-and-hold) so every FX family uses
//! one implementation.
//!
//! - [`Lfo`]: f64 phase in cycles (`[0, 1)`), so the long-term rate is exact (an f32 accumulator drifts by
//!   ~1e-4 relative after minutes). Rate-modulated LFOs use [`Lfo::tick_with`].
//! - [`wave`]: bipolar shapes of a phase `u` in `[0, 1)` (range -1..1); [`wave::unipolar`] maps to 0..1.
//! - [`Rng`]: xorshift32, deterministic per seed (tests and A/B renders are reproducible).
//! - [`Drift`]: smooth random wander in about `[-1, 1]` (new random target every `1/rate` s, approached by a
//!   one-pole): tape/BBD transport irregularities, chorus/doubler wander.
//! - [`SampleHold`]: random value per LFO cycle (MOOD/FILT "RND" wave).

use crate::smooth::one_pole_coeff;

/// Bipolar LFO shapes of a phase `u` in `[0, 1)`, range -1..1.
pub mod wave {
    use core::f32::consts::TAU;

    /// Sine, 0 at `u = 0`.
    #[inline]
    pub fn sine(u: f32) -> f32 {
        (TAU * u).sin()
    }

    /// Triangle aligned with [`sine`] (0 at `u = 0`, +1 at `u = 1/4`, -1 at `u = 3/4`).
    #[inline]
    pub fn tri(u: f32) -> f32 {
        let t = u + 0.25;
        let t = t - t.floor();
        1.0 - 4.0 * (t - 0.5).abs()
    }

    /// Skewed triangle: rises -1 -> 1 over `[0, duty)`, falls over `[duty, 1)`. `duty` 0.5 = triangle
    /// (starting at -1), near 0 = falling saw, near 1 = rising saw.
    #[inline]
    pub fn skew(u: f32, duty: f32) -> f32 {
        let d = duty.clamp(1e-3, 1.0 - 1e-3);
        let u = u.clamp(0.0, 1.0);
        if u < d {
            -1.0 + 2.0 * u / d
        } else {
            1.0 - 2.0 * (u - d) / (1.0 - d)
        }
    }

    /// Rising saw, -1 at `u = 0` to +1 at `u -> 1`.
    #[inline]
    pub fn saw_up(u: f32) -> f32 {
        2.0 * u - 1.0
    }

    /// Falling saw, +1 at `u = 0` to -1 at `u -> 1`.
    #[inline]
    pub fn saw_down(u: f32) -> f32 {
        1.0 - 2.0 * u
    }

    /// Square, +1 on `[0, 1/2)`, -1 on `[1/2, 1)`.
    #[inline]
    pub fn square(u: f32) -> f32 {
        if u < 0.5 {
            1.0
        } else {
            -1.0
        }
    }

    /// Exponential-ish ramp `2 u^2 - 1` (MOOD/FILT "RMP").
    #[inline]
    pub fn ramp(u: f32) -> f32 {
        2.0 * u * u - 1.0
    }

    /// Morph triangle (0) -> sine (1).
    #[inline]
    pub fn tri_sine(u: f32, morph: f32) -> f32 {
        let m = morph.clamp(0.0, 1.0);
        tri(u) + (sine(u) - tri(u)) * m
    }

    /// Map a bipolar value to 0..1.
    #[inline]
    pub fn unipolar(v: f32) -> f32 {
        0.5 * (v + 1.0)
    }
}

/// Free-running phase accumulator (phase in cycles, `[0, 1)`), f64 so the long-term rate is exact.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lfo {
    phase: f64,
    inc: f64,
}

impl Lfo {
    pub fn new(hz: f64, fs: f64) -> Self {
        let mut l = Self::default();
        l.set_rate(hz, fs);
        l
    }

    pub fn set_rate(&mut self, hz: f64, fs: f64) {
        self.inc = (hz / fs).max(0.0);
    }

    /// Rate in cycles per sample.
    pub fn increment(&self) -> f64 {
        self.inc
    }

    pub fn phase(&self) -> f64 {
        self.phase
    }

    /// Set the phase (cycles, wrapped to `[0, 1)`), e.g. for a stereo offset or a tempo resync.
    pub fn set_phase(&mut self, p: f64) {
        self.phase = p - p.floor();
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Return the current phase and advance by one sample.
    #[inline]
    pub fn tick(&mut self) -> f64 {
        let p = self.phase;
        self.phase += self.inc;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
        p
    }

    /// As [`Lfo::tick`] with a per-sample increment (cycles/sample), for rate-modulated LFOs.
    #[inline]
    pub fn tick_with(&mut self, inc: f64) -> f64 {
        self.inc = inc.max(0.0);
        self.tick()
    }

    /// Advance `n` samples at once (control-rate LFOs); returns the phase before advancing.
    #[inline]
    pub fn advance(&mut self, n: usize) -> f64 {
        let p = self.phase;
        let x = self.phase + self.inc * n as f64;
        self.phase = x - x.floor();
        p
    }

    /// Phase offset by `offset` cycles (wrapped), without changing the LFO (stereo LFO pairs).
    #[inline]
    pub fn offset(phase: f64, offset: f64) -> f32 {
        let x = phase + offset;
        (x - x.floor()) as f32
    }
}

/// Deterministic xorshift32 noise.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u32);

impl Rng {
    /// Seed (0 is replaced by a fixed non-zero seed; xorshift has a zero fixed point).
    pub const fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `[-1, 1)`.
    #[inline(always)]
    pub fn bipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }

    /// Uniform in `[0, 1)`.
    #[inline(always)]
    pub fn unipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new(1)
    }
}

/// Smooth random drift in about `[-1, 1]`: a new random target every `fs / rate` samples, approached by a
/// one-pole with time constant `0.5 / rate`.
#[derive(Clone, Copy, Debug)]
pub struct Drift {
    rng: Rng,
    seed: u32,
    target: f32,
    value: f32,
    coeff: f32,
    count: u32,
    period: u32,
}

impl Drift {
    pub fn new(seed: u32, rate_hz: f64, fs: f64) -> Self {
        let mut d = Self {
            rng: Rng::new(seed),
            seed,
            target: 0.0,
            value: 0.0,
            coeff: 0.0,
            count: 0,
            period: 1,
        };
        d.set_rate(rate_hz, fs);
        d
    }

    pub fn set_rate(&mut self, rate_hz: f64, fs: f64) {
        let r = rate_hz.max(1e-3);
        self.period = (fs / r).max(1.0) as u32;
        self.coeff = (1.0 - one_pole_coeff(0.5 / r, fs)) as f32;
    }

    pub fn reset(&mut self) {
        self.rng = Rng::new(self.seed);
        self.target = 0.0;
        self.value = 0.0;
        self.count = 0;
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        if self.count == 0 {
            self.count = self.period;
            self.target = self.rng.bipolar();
        }
        self.count -= 1;
        self.value += self.coeff * (self.target - self.value);
        self.value
    }
}

/// Sample-and-hold of a random value, re-drawn whenever the driving phase wraps.
#[derive(Clone, Copy, Debug, Default)]
pub struct SampleHold {
    rng: Rng,
    last: f64,
    value: f32,
}

impl SampleHold {
    pub fn new(seed: u32) -> Self {
        Self {
            rng: Rng::new(seed),
            last: 0.0,
            value: 0.0,
        }
    }

    /// Feed the LFO phase; returns the held bipolar value (new draw on each wrap).
    #[inline]
    pub fn tick(&mut self, phase: f64) -> f32 {
        if phase < self.last {
            self.value = self.rng.bipolar();
        }
        self.last = phase;
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfo_rate_is_exact_long_term() {
        let fs = 48_000.0;
        let mut l = Lfo::new(0.37, fs);
        let mut wraps = 0;
        let mut last = 0.0;
        let n = 48_000 * 601; // ~10 minutes, 222.37 cycles
        for _ in 0..n {
            let p = l.tick();
            if p < last {
                wraps += 1;
            }
            last = p;
        }
        assert_eq!(wraps, (0.37f64 * 601.0) as i32);
        let expect = 0.37 * 601.0 - (0.37f64 * 601.0).floor();
        assert!((l.phase() - expect).abs() < 1e-6, "{}", l.phase());
    }

    #[test]
    fn advance_matches_ticks() {
        let mut a = Lfo::new(3.3, 48_000.0);
        let mut b = a;
        for _ in 0..64 {
            a.tick();
        }
        b.advance(64);
        assert!((a.phase() - b.phase()).abs() < 1e-12);
        assert!((Lfo::offset(0.9, 0.25) - 0.15).abs() < 1e-6);
    }

    #[test]
    fn shapes() {
        use wave::*;
        for (u, s, t) in [
            (0.0, 0.0, 0.0),
            (0.25, 1.0, 1.0),
            (0.5, 0.0, 0.0),
            (0.75, -1.0, -1.0),
        ] {
            assert!(
                (sine(u) - s).abs() < 1e-6 && (tri(u) - t).abs() < 1e-6,
                "{u}"
            );
        }
        assert!((skew(0.0, 0.5) + 1.0).abs() < 1e-6 && (skew(0.5, 0.5) - 1.0).abs() < 1e-6);
        assert!((skew(0.89, 0.9) - 0.9778).abs() < 1e-3);
        assert_eq!((saw_up(0.0), saw_down(0.0)), (-1.0, 1.0));
        assert_eq!((square(0.1), square(0.6)), (1.0, -1.0));
        assert_eq!((ramp(0.0), ramp(1.0)), (-1.0, 1.0));
        assert!((tri_sine(0.1, 1.0) - sine(0.1)).abs() < 1e-6);
        assert!((tri_sine(0.1, 0.0) - tri(0.1)).abs() < 1e-6);
        assert_eq!(unipolar(-1.0), 0.0);
        // every shape stays in range
        for i in 0..1000 {
            let u = i as f32 / 1000.0;
            for v in [
                sine(u),
                tri(u),
                skew(u, 0.2),
                saw_up(u),
                saw_down(u),
                ramp(u),
            ] {
                assert!((-1.0..=1.0).contains(&v));
            }
        }
    }

    #[test]
    fn rng_uniform_and_deterministic() {
        let mut r = Rng::new(7);
        let mut r2 = Rng::new(7);
        let (mut sum, mut sq) = (0.0f64, 0.0f64);
        let n = 100_000;
        for _ in 0..n {
            let x = r.bipolar();
            assert_eq!(x, r2.bipolar());
            assert!((-1.0..1.0).contains(&x));
            sum += x as f64;
            sq += (x * x) as f64;
        }
        assert!((sum / n as f64).abs() < 0.01);
        assert!((sq / n as f64 - 1.0 / 3.0).abs() < 0.01);
        assert_ne!(Rng::new(0).next_u32(), 0);
        let u = Rng::new(3).unipolar();
        assert!((0.0..1.0).contains(&u));
    }

    #[test]
    fn drift_is_smooth_and_bounded() {
        let fs = 48_000.0;
        let mut d = Drift::new(11, 2.0, fs);
        let mut prev = 0.0;
        let mut max_step = 0.0f32;
        let mut peak = 0.0f32;
        for _ in 0..(fs as usize * 5) {
            let v = d.tick();
            max_step = max_step.max((v - prev).abs());
            peak = peak.max(v.abs());
            prev = v;
        }
        assert!(peak <= 1.0 && peak > 0.2, "{peak}");
        assert!(max_step < 2.0 * 2.0 * 2.0 / fs as f32 * 4.0, "{max_step}");
        let a = d.value();
        d.reset();
        assert_eq!(d.value(), 0.0);
        assert_ne!(a, 0.0);
    }

    #[test]
    fn sample_hold_redraws_per_cycle() {
        let mut l = Lfo::new(100.0, 48_000.0);
        let mut sh = SampleHold::new(5);
        let mut changes = 0;
        let mut last = sh.tick(l.tick());
        for _ in 0..48_000 {
            let v = sh.tick(l.tick());
            if v != last {
                changes += 1;
            }
            last = v;
        }
        assert!((99..=100).contains(&changes), "{changes}");
    }
}
