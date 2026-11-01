//! Family F8 (X041h): the dynamics effects `DES` / `DES2` (de-esser), `WAVD` (Wave Designer),
//! `LIM` (Precision Limiter) and `CMB` / `CMB2` (Combinator). Forked from wing-simulator wing-blocks
//! @ 957b406 with the same hardware references (wing-reuse.md 5): `fx_eqdyn/deesser.rs` (DE-S2),
//! `dyn_special.rs` (WAVE), `fx_eqdyn/limiter.rs` (LIMITER), `fx_eqdyn/combinator.rs` (C5-CMB,
//! "X32 Combinator" in the WING docs). Parameter lists, ranges and order: `data/schema/x32.json`
//! through [`crate::fx::TypeSpec`]; behaviour: docs/research/models.md 8.8.
//!
//! | type | topology | module | latency |
//! |---|---|---|---|
//! | `DES` | stereo (ST linked or M/S) | [`deesser`] | 0 |
//! | `DES2` | dual, interleaved positions ([`DES2_MAP`]) | [`deesser`] half | 0 |
//! | `WAVD` | dual (`Split(3)`) | [`wave`] half | 0 |
//! | `LIM` | stereo (link switch) | [`limiter`] | look-ahead, constant ([`limiter::Limiter::latency`]) |
//! | `CMB` | stereo (linked detection) | [`combinator`] | 0 |
//! | `CMB2` | dual (`Split(29)`) | [`combinator`] half | 0 |
//!
//! # Meter words (`/meters/10`, `/meters/14`) [L: per-type layouts unknown, protocol.md 12.6]
//!
//! Every model writes a per-channel *half layout* ([`HalfWords`]: 2 words of `/meters/10`, 5 of
//! `/meters/14`), and the slot words are the generic dual layout (`/10` words 0-1 = A, 2-3 = B;
//! `/14` 0-4 = A, 5-9 = B; [`crate::fx::wrap::dual_meter_words`]). Stereo models put the left (or
//! mid) channel in A and the right (or side) in B, so a reader decodes both topologies the same
//! way. Gains are linear (1.0 = no reduction), levels linear (1.0 = 0 dBFS):
//!
//! | type | `/10` per half | `/14` per half |
//! |---|---|---|
//! | DES / DES2 | LOW band gain, HIGH band gain | - |
//! | WAVD | transient gain (attack/sustain, before OUT GAIN), output peak | - |
//! | LIM | gain (GR), output peak | input peak (after IN GAIN) |
//! | CMB / CMB2 | gain of the most-reduced band, output peak | per band 1-5: gain (`MeterSel` GR), band output peak (PEAK) or SBC correction gain (SBC) |

pub mod combinator;
pub mod deesser;
pub mod limiter;
pub mod wave;

use crate::fx::{Build, HalfMap, ModelEntry, Route, METER_WORDS};
use x32_engine::meters::FX10_WORDS;

/// Registry entry of `DES` (Stereo DeEsser).
pub const DES: ModelEntry = ModelEntry {
    token: "DES",
    build: Build::Stereo(|fs, _| Box::new(deesser::DeEsser::stereo(fs))),
};

/// `DES2` position routing: `LowA HighA LowB HighB MaleA MaleB` onto the halves' `DES` positions
/// (`Low`, `High`, `Male`).
pub const DES2_MAP: [Route; 6] = [
    Route::A(0),
    Route::A(1),
    Route::B(0),
    Route::B(1),
    Route::A(4),
    Route::B(4),
];

/// Registry entry of `DES2` (Dual DeEsser).
pub const DES2: ModelEntry = ModelEntry {
    token: "DES2",
    build: Build::Dual {
        half: |fs, _| Box::new(deesser::DeEsser::half(fs)),
        map: HalfMap::Table(&DES2_MAP),
    },
};

/// Registry entry of `WAVD` (Wave Designer, dual).
pub const WAVD: ModelEntry = ModelEntry {
    token: "WAVD",
    build: Build::Dual {
        half: |fs, _| Box::new(wave::Wave::new(fs)),
        map: HalfMap::Split(3),
    },
};

/// Registry entry of `LIM` (Precision Limiter).
pub const LIM: ModelEntry = ModelEntry {
    token: "LIM",
    build: Build::Stereo(|fs, _| Box::new(limiter::Limiter::new(fs))),
};

/// Registry entry of `CMB` (Stereo Combinator).
pub const CMB: ModelEntry = ModelEntry {
    token: "CMB",
    build: Build::Stereo(|fs, _| Box::new(combinator::Combinator::new(fs, 2))),
};

/// Registry entry of `CMB2` (Dual Combinator: two one-channel halves, positions A then B).
pub const CMB2: ModelEntry = ModelEntry {
    token: "CMB2",
    build: Build::Dual {
        half: |fs, _| Box::new(combinator::Combinator::new(fs, 1)),
        map: HalfMap::Split(combinator::NPAR as u16),
    },
};

/// One half's meter words (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HalfWords {
    /// `/meters/10` words of this half.
    pub m10: [f32; 2],
    /// `/meters/14` words of this half.
    pub m14: [f32; 5],
}

impl HalfWords {
    /// No reduction, no level.
    pub const NONE: Self = Self {
        m10: [0.0; 2],
        m14: [0.0; 5],
    };

    /// Write this half as `A` (`b = None`: a dual half, the dual wrapper places it) or both
    /// halves of a stereo model. Returns the words written. RT-safe.
    pub fn write(&self, b: Option<&HalfWords>, out: &mut [f32]) -> usize {
        let mut w = [0.0f32; METER_WORDS];
        w[..2].copy_from_slice(&self.m10);
        w[FX10_WORDS..FX10_WORDS + 5].copy_from_slice(&self.m14);
        if let Some(b) = b {
            w[2..4].copy_from_slice(&b.m10);
            w[FX10_WORDS + 5..FX10_WORDS + 10].copy_from_slice(&b.m14);
        }
        let n = out.len().min(METER_WORDS);
        out[..n].copy_from_slice(&w[..n]);
        n
    }
}

/// Decaying peak level for meter words: per block `v = max(peak, v * decay^n)` (release
/// [`PEAK_RELEASE_S`]), so a telemetry poll every few cycles still sees recent peaks.
#[derive(Debug, Clone, Copy)]
pub struct PeakHold {
    v: f32,
    c: f32,
}

/// Release time constant of [`PeakHold`] (s).
pub const PEAK_RELEASE_S: f64 = 0.3;

impl PeakHold {
    /// For sample rate `fs`.
    pub fn new(fs: f64) -> Self {
        Self {
            v: 0.0,
            c: x32_dsp::smooth::one_pole_coeff(PEAK_RELEASE_S, fs) as f32,
        }
    }

    /// Account a block of `n` samples whose peak was `peak`.
    #[inline]
    pub fn block(&mut self, peak: f32, n: usize) {
        let d = self.v * self.c.powi(n as i32);
        self.v = if peak > d { peak } else { d };
        if self.v < 1e-9 {
            self.v = 0.0;
        }
    }

    /// Current value.
    pub fn value(&self) -> f32 {
        self.v
    }

    /// Back to 0.
    pub fn reset(&mut self) {
        self.v = 0.0;
    }
}

/// Peak of `|x|`.
#[inline]
pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Coefficients `[b0, b1, b2, a1, a2]` of the identity.
pub const IDENT: [f64; 5] = [1.0, 0.0, 0.0, 0.0, 0.0];

/// `Coeffs` as an array.
#[inline]
pub fn arr(c: x32_dsp::biquad::Coeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

/// TDF-II biquad (f64) with `C` channel states whose coefficients ramp linearly per sample to a
/// target (dynamic EQ sections: stable, as the stability triangle is convex). Call
/// [`RampSection::tick`] once per sample, then [`RampSection::run`] per channel.
#[derive(Debug, Clone, Copy)]
pub struct RampSection<const C: usize> {
    cur: [f64; 5],
    target: [f64; 5],
    step: [f64; 5],
    left: u32,
    s: [[f64; 2]; C],
}

impl<const C: usize> Default for RampSection<C> {
    fn default() -> Self {
        Self {
            cur: IDENT,
            target: IDENT,
            step: [0.0; 5],
            left: 0,
            s: [[0.0; 2]; C],
        }
    }
}

impl<const C: usize> RampSection<C> {
    /// Ramp to `t` over `n` samples (`n == 0`: jump).
    pub fn ramp_to(&mut self, t: [f64; 5], n: u32) {
        if t == self.target && (self.left > 0 || self.cur == t) {
            return;
        }
        self.target = t;
        if n == 0 {
            self.cur = t;
            self.left = 0;
        } else {
            for ((st, &tk), &ck) in self.step.iter_mut().zip(&t).zip(&self.cur) {
                *st = (tk - ck) / n as f64;
            }
            self.left = n;
        }
    }

    /// Identity and not ramping (the section can be skipped).
    #[inline]
    pub fn is_identity(&self) -> bool {
        self.left == 0 && self.cur == IDENT
    }

    /// Advance the coefficient ramp by one sample.
    #[inline]
    pub fn tick(&mut self) {
        if self.left > 0 {
            self.left -= 1;
            if self.left == 0 {
                self.cur = self.target;
            } else {
                for k in 0..5 {
                    self.cur[k] += self.step[k];
                }
            }
        }
    }

    /// Filter one sample of channel `ch`.
    #[inline]
    pub fn run(&mut self, ch: usize, x: f64) -> f64 {
        let c = &self.cur;
        let [s1, s2] = &mut self.s[ch];
        let y = c[0] * x + *s1;
        *s1 = c[1] * x - c[3] * y + *s2;
        *s2 = c[2] * x - c[4] * y;
        y
    }

    /// Zero states that decayed below audibility (once per block).
    pub fn flush(&mut self) {
        for s in self.s.iter_mut().flatten() {
            if s.abs() < 1e-15 {
                *s = 0.0;
            }
        }
    }

    /// Clear the states and jump to the target.
    pub fn clear(&mut self) {
        self.s = [[0.0; 2]; C];
        self.cur = self.target;
        self.left = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_words_layout() {
        let a = HalfWords {
            m10: [0.5, 0.25],
            m14: [1.0, 2.0, 3.0, 4.0, 5.0],
        };
        let b = HalfWords {
            m10: [0.1, 0.2],
            m14: [6.0, 7.0, 8.0, 9.0, 10.0],
        };
        let mut out = [0.0f32; METER_WORDS];
        assert_eq!(a.write(Some(&b), &mut out), METER_WORDS);
        assert_eq!(&out[..4], &[0.5, 0.25, 0.1, 0.2]);
        assert_eq!(
            &out[4..],
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]
        );
        a.write(None, &mut out);
        assert_eq!(&out[2..4], &[0.0, 0.0]);
    }

    #[test]
    fn ramp_section_reaches_target_and_skips_identity() {
        let mut s = RampSection::<1>::default();
        assert!(s.is_identity());
        let c = arr(x32_dsp::design::peak_orfanidis(48_000.0, 5000.0, 1.4, -6.0));
        s.ramp_to(c, 8);
        for _ in 0..8 {
            s.tick();
            s.run(0, 0.1);
        }
        assert_eq!(s.cur, c);
        assert!(!s.is_identity());
        s.ramp_to(IDENT, 8);
        for _ in 0..8 {
            s.tick();
        }
        assert!(s.is_identity());
    }

    #[test]
    fn peak_hold_decays() {
        let mut p = PeakHold::new(48_000.0);
        p.block(0.5, 64);
        assert_eq!(p.value(), 0.5);
        p.block(0.0, 48_000);
        assert!(p.value() < 0.5 * 0.05);
    }
}
