//! Channel low cut (`/ch/xx/preamp/{hpon, hpslope, hpf}`, models.md §2).
//!
//! Adapted from wing-simulator wing-blocks `filter.rs` (low-cut half) @ 957b406.
//!
//! Response: Butterworth high-pass of order 2 / 3 / 4 for `hpslope` 12 / 18 / 24 dB/oct, -3.01 dB
//! at `hpf` (20..400 Hz), bilinear prewarped at `hpf`, sections in f64
//! ([`x32_dsp::Cascade`], 20 Hz cuts stay exact). X007: X32-Edit always *draws* the 4th-order
//! Butterworth (Q 0.5412 / 1.3066, `CeqCurve::setHpfCoeffs`) whatever the slope, a display
//! shortcut; 24 dB/oct matches `data/reference-curves/lowcut.json` exactly at 96 kHz. 12/18 dB/oct
//! as Butterworth of that order is \[I] (natural generalisation; hardware check proposed).
//!
//! Smoothing (RT side): the cutoff follows a 20 ms one-pole in log2(Hz) and coefficients are
//! recomputed every [`SUB_BLOCK`] samples while it glides; `hpon` cross-fades dry/filtered with a
//! 5 ms one-pole (an off and faded-out cut costs nothing); a slope change switches immediately
//! (added sections start from zero state).

use x32_dsp::biquad::{butterworth, CutKind};
use x32_dsp::{Cascade, OnePoleSmoother};

/// Coefficient update interval while the cutoff glides (samples).
pub const SUB_BLOCK: usize = 16;
const FREQ_TAU_S: f64 = 0.02;
const MIX_TAU_S: f64 = 0.005;
/// `hpf` range (Hz).
pub const FREQ_RANGE: (f32, f32) = (20.0, 400.0);

/// `hpslope` (schema enum `12 18 24`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Slope {
    Db12,
    Db18,
    /// Most common scene value (`/ch/01/preamp -16.8 ON ON 24 27`); X32-Edit draws only this.
    #[default]
    Db24,
}

impl Slope {
    /// From the schema enum index.
    pub fn from_index(i: u32) -> Option<Self> {
        [Self::Db12, Self::Db18, Self::Db24]
            .get(i as usize)
            .copied()
    }

    /// Butterworth order.
    pub fn order(self) -> usize {
        match self {
            Slope::Db12 => 2,
            Slope::Db18 => 3,
            Slope::Db24 => 4,
        }
    }
}

/// Up to two channels of low cut.
pub struct LowCut {
    fs: f64,
    on: bool,
    slope: Slope,
    target_hz: f32,
    /// log2(Hz).
    freq: OnePoleSmoother,
    /// Applied log2(Hz) of the current coefficients.
    applied: f32,
    mix: OnePoleSmoother,
    ch: [Cascade; 2],
}

impl LowCut {
    /// Off, 24 dB/oct at 100 Hz, for `fs`.
    pub fn new(fs: f64) -> Self {
        let f = 100f32.log2();
        let mut s = Self {
            fs,
            on: false,
            slope: Slope::default(),
            target_hz: 100.0,
            freq: OnePoleSmoother::new(f, FREQ_TAU_S, fs),
            applied: f,
            mix: OnePoleSmoother::new(0.0, MIX_TAU_S, fs),
            ch: [Cascade::default(); 2],
        };
        s.design(f);
        s
    }

    fn design(&mut self, log2f: f32) {
        let s = butterworth(
            CutKind::Highpass,
            self.fs,
            (log2f as f64).exp2(),
            self.slope.order(),
        );
        for c in &mut self.ch {
            c.set_sections(&s);
        }
        self.applied = log2f;
    }

    /// `hpon`.
    pub fn set_on(&mut self, on: bool) {
        self.on = on;
        self.mix.set_target(if on { 1.0 } else { 0.0 });
    }

    /// `hpslope`.
    pub fn set_slope(&mut self, s: Slope) {
        if s != self.slope {
            self.slope = s;
            let f = self.applied;
            self.design(f);
        }
    }

    /// `hpf` (clamped to 20..400 Hz).
    pub fn set_freq(&mut self, hz: f32) {
        if hz.is_finite() {
            self.target_hz = hz.clamp(FREQ_RANGE.0, FREQ_RANGE.1);
            self.freq.set_target(self.target_hz.log2());
        }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn slope(&self) -> Slope {
        self.slope
    }

    /// Target cutoff (Hz).
    pub fn freq(&self) -> f32 {
        self.target_hz
    }

    /// Settle every smoother on its target and clear the filter state.
    pub fn reset(&mut self) {
        self.freq.reset(self.freq.target());
        self.mix.reset(self.mix.target());
        let f = self.freq.value();
        self.design(f);
        for c in &mut self.ch {
            c.reset();
        }
    }

    /// Process channel buffers in place (all of equal length; at most two).
    pub fn process(&mut self, bufs: &mut [&mut [f32]]) {
        let n = bufs.first().map_or(0, |b| b.len());
        let idle = !self.on && self.mix.is_settled(1e-6);
        if idle {
            // Fully off: skip the filters (state restarts from zero when switched on).
            if self.mix.value() != 0.0 {
                self.mix.reset(0.0);
            }
            if self.freq.value() != self.freq.target() {
                self.freq.reset(self.freq.target());
            }
            return;
        }
        let mut i = 0;
        while i < n {
            let end = (i + SUB_BLOCK).min(n);
            let f = self.freq.advance(end - i);
            if (f - self.applied).abs() > 1e-6 {
                self.design(f);
            }
            let fully_on = self.on && self.mix.is_settled(1e-6);
            if fully_on {
                self.mix.reset(1.0);
                for (c, b) in self.ch.iter_mut().zip(bufs.iter_mut()) {
                    c.process_block(&mut b[i..end]);
                }
            } else {
                // Every channel follows the same mix trajectory.
                let mut last = self.mix;
                for (c, b) in self.ch.iter_mut().zip(bufs.iter_mut()) {
                    let mut m = self.mix;
                    for x in &mut b[i..end] {
                        let w = m.tick();
                        let y = c.process(*x);
                        *x += w * (y - *x);
                    }
                    last = m;
                }
                self.mix = last;
            }
            i = end;
        }
        for c in &mut self.ch {
            c.flush_denormals();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn sine_gain_db(lc: &mut LowCut, f: f64) -> f64 {
        let n = 48_000;
        let mut x: Vec<f32> = (0..n)
            .map(|i| (2.0 * core::f64::consts::PI * f * i as f64 / FS).sin() as f32)
            .collect();
        lc.process(&mut [&mut x[..]]);
        let p = x[n / 2..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        20.0 * (p as f64).log10()
    }

    #[test]
    fn slopes_and_corner() {
        for (s, idx, db_oct) in [
            (Slope::Db12, 0, 12.0),
            (Slope::Db18, 1, 18.0),
            (Slope::Db24, 2, 24.0),
        ] {
            assert_eq!(Slope::from_index(idx), Some(s));
            let sec = butterworth(CutKind::Highpass, FS, 100.0, s.order());
            let db = |f: f64| 20.0 * sec.response(FS, f).norm().log10();
            assert!((db(100.0) + 3.0103).abs() < 1e-3, "{s:?} -3 dB at f");
            // asymptotic slope two octaves down
            let slope = db(25.0) - db(12.5);
            assert!((slope - db_oct).abs() < 0.3, "{s:?} slope {slope}");
            assert!(db(2000.0).abs() < 0.01);
        }
        assert_eq!(Slope::from_index(3), None);
    }

    #[test]
    fn processes_at_corner_and_bypasses_when_off() {
        let mut lc = LowCut::new(FS);
        lc.set_freq(200.0);
        lc.set_on(true);
        lc.reset();
        assert!((sine_gain_db(&mut lc, 200.0) + 3.01).abs() < 0.02);
        lc.set_on(false);
        lc.reset();
        assert!(sine_gain_db(&mut lc, 50.0).abs() < 1e-4);
        lc.set_freq(1000.0);
        assert_eq!(lc.freq(), 400.0);
    }

    #[test]
    fn frequency_glides() {
        let mut lc = LowCut::new(FS);
        lc.set_freq(20.0);
        lc.set_on(true);
        lc.reset();
        lc.set_freq(400.0);
        let mut x = vec![0.0f32; 480]; // 10 ms: half way-ish in log
        lc.process(&mut [&mut x[..]]);
        let hz = (lc.applied as f64).exp2();
        assert!(hz > 40.0 && hz < 300.0, "{hz}");
        let mut x = vec![0.0f32; 48_000];
        lc.process(&mut [&mut x[..]]);
        assert!(((lc.applied as f64).exp2() - 400.0).abs() < 0.5);
    }
}
