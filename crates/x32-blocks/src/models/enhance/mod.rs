//! FX family F11 (X041k): enhancers and stereo tools `ENH` (Stereo Enhancer), `ENH2` (Dual
//! Enhancer), `EXC` (Stereo Exciter), `EXC2` (Dual Exciter), `IMG` (Stereo Imager), `EDI` (Edison
//! EX1) and `SON` (Sound Maxer, dual).
//!
//! Forked from wing-simulator wing-blocks @ 957b406 with the same hardware references
//! (docs/research/wing-reuse.md 5): `models/fx_enhance.rs` (`ENHANCE` -> [`enhancer`], `EXCITER`
//! -> [`exciter`], `V-IMG` M/S parts -> [`imager`], [`edison`]) and `models/filter_tool.rs` (`MAX`,
//! the BBE Sonic Maximizer section -> [`maxer`]). Parameter lists, ranges and order:
//! `data/schema/x32.json` through [`crate::fx::TypeSpec`] (positions 0-based); behaviour:
//! docs/research/models.md 8.11.
//!
//! | type | topology | module | positions | latency (on / bypassed) |
//! |---|---|---|---|---|
//! | `ENH` | stereo | [`enhancer`] | OutGain Spread BassGain BassFreq MidGain MidQ HiGain HiFreq Solo | [`OS_LATENCY`] / 0 |
//! | `ENH2` | dual (`Split(8)`) | [`enhancer`] half | OutGain BassGain BassFreq MidGain MidQ HiGain HiFreq Solo (A, then B; no Spread) | [`OS_LATENCY`] / 0 |
//! | `EXC` | stereo | [`exciter`] | Tune Peak ZeroFill Timbre Harmonics Mix Solo | [`OS_LATENCY`] / 0 |
//! | `EXC2` | dual (`Split(7)`) | [`exciter`] half | the 7 for A, then for B | [`OS_LATENCY`] / 0 |
//! | `IMG` | stereo | [`imager`] | Balance MonoPan StereoPan ShvGain ShvFreq ShvQ OutGain | 0 |
//! | `EDI` | stereo | [`edison`] | On InMode OutMode StSpread LMFSpread Balance CntrDist Gain | 0 |
//! | `SON` | dual (`Split(4)`) | [`maxer`] half | On LoCont Process Gain (A, then B) | 0 |
//!
//! **Aliasing.** The harmonic generators (`ENH`, `EXC`) run at 4x ([`x32_dsp::Oversampler4x`]) with
//! first-order antiderivative anti-aliasing ([`x32_dsp::shaper::Adaa1`]); their dry path is
//! delayed by [`OS_LATENCY`] = 46 samples, the oversampler's 45.5-sample round trip plus a
//! 2-sample (0.5 base sample) delay at 4x so the processed path lands on exactly 46 samples and
//! the linear band contributions sum with the dry signal phase-exactly. `latency()` reports 46
//! while the processor runs and 0 once its neutral setting has faded to the bit-exact bypass;
//! `max_latency()` (registry bound) is 46. `IMG`, `EDI`, `SON` are linear (no latency).
//!
//! **Bypass.** No type has a global mix; each is bit-exact dry at its neutral setting (harness
//! check (c)): `ENH` / `ENH2` all band gains 0 and Solo off, `EXC` / `EXC2` Mix 0 and Solo off,
//! `IMG` defaults (Balance, pans, shelf gain, OutGain 0), `EDI` On OFF (or the neutral defaults),
//! `SON` On OFF. Entering / leaving the bypass cross-fades over [`BYPASS_FADE_S`].
//!
//! Every \[I]/\[H] constant is listed in the module docs and in the X041k Log (hardware items).

pub mod edison;
pub mod enhancer;
pub mod exciter;
pub mod imager;
pub mod maxer;

use crate::fx::{Build, HalfMap, ModelEntry};

/// Dry-path delay (and reported latency) of the oversampled harmonic generators: the 4x
/// oversampler's 45.5-sample round trip plus [`OS_PRE_DELAY`] samples at 4x.
pub const OS_LATENCY: usize = 46;
/// Extra delay (in 4x samples) at the oversampled input so the processed path is exactly
/// [`OS_LATENCY`] base samples.
pub const OS_PRE_DELAY: usize = 2;
/// Internal processing chunk (the oversamplers' block size; any host block is split into these).
pub const CHUNK: usize = 64;
/// Parameter glide time constant (gains, levels).
pub const GLIDE_S: f64 = 0.02;
/// Bypass / On cross-fade time.
pub const BYPASS_FADE_S: f64 = 0.010;
/// Butterworth Q.
pub const Q_BW: f64 = core::f64::consts::FRAC_1_SQRT_2;

/// Per-sample one-pole glide towards a target that lands exactly on it (exact bypass, no
/// denormal tails).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lag {
    pub v: f32,
    pub t: f32,
    a: f32,
}

impl Lag {
    pub const fn new(v: f32) -> Self {
        Self { v, t: v, a: 1.0 }
    }

    pub fn set_tau(&mut self, tau_s: f64, fs: f64) {
        self.a = (1.0 - x32_dsp::smooth::one_pole_coeff(tau_s, fs)) as f32;
    }

    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        self.v += self.a * (self.t - self.v);
        self.v
    }

    /// Advance `n` samples at once (block-rate glides).
    pub fn advance(&mut self, n: usize) -> f32 {
        let k = (1.0 - self.a).powi(n as i32);
        self.v = self.t + k * (self.v - self.t);
        self.settle();
        self.v
    }

    pub fn snap(&mut self) {
        self.v = self.t;
    }

    pub fn settled(&self) -> bool {
        self.v == self.t
    }

    /// Land exactly on the target once within float noise.
    pub fn settle(&mut self) {
        if (self.t - self.v).abs() < 1e-6 * self.t.abs().max(1e-1) {
            self.v = self.t;
        }
    }
}

/// Linear cross-fade between a bypass path (0) and the processor (1).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fade {
    pub w: f32,
    pub on: bool,
    step: f32,
}

impl Fade {
    pub fn new(fs: f64) -> Self {
        Self {
            w: 1.0,
            on: true,
            step: (1.0 / (BYPASS_FADE_S * fs)).min(1.0) as f32,
        }
    }

    /// Fully bypassed (target off and faded out).
    #[inline]
    pub fn bypassed(&self) -> bool {
        !self.on && self.w == 0.0
    }

    /// Fully on (no cross-fade needed).
    #[inline]
    pub fn steady_on(&self) -> bool {
        self.on && self.w == 1.0
    }

    /// Snap to the target.
    pub fn snap(&mut self) {
        self.w = if self.on { 1.0 } else { 0.0 };
    }

    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        self.w = if self.on {
            (self.w + self.step).min(1.0)
        } else {
            (self.w - self.step).max(0.0)
        };
        self.w
    }
}

/// Start-up ramps after a state reset (`LEN` samples, starting [`OS_LATENCY`] samples after the
/// reset). The dry delay line starts empty, so its output would start with a step; the side-chain
/// filters see the running signal start abruptly (a high-pass turns that into a transient). Both
/// ramp in instead, under the rack's own fade-in after a type switch.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Warm<const LEN: u32>(u32);

/// Dry-path start-up ramp length (samples).
pub const WARM_DRY: u32 = 96;
/// Processed-path start-up ramp length (samples).
pub const WARM_WET: u32 = 480;

impl<const LEN: u32> Warm<LEN> {
    pub fn reset(&mut self) {
        self.0 = 0;
    }

    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        let end = OS_LATENCY as u32 + LEN;
        if self.0 >= end {
            return 1.0;
        }
        self.0 += 1;
        (self.0.saturating_sub(OS_LATENCY as u32) as f32 / LEN as f32).min(1.0)
    }
}

/// Linear-balance law: `p` -1..1 -> (left, right) gains, unity at 0 (`1 - max(p, 0)`,
/// `1 - max(-p, 0)`).
#[inline]
pub(crate) fn balance(p: f32) -> (f32, f32) {
    let p = p.clamp(-1.0, 1.0);
    (1.0 - p.max(0.0), 1.0 - (-p).max(0.0))
}

/// Zero values below 1e-25 (oversampler / filter tails that would turn subnormal downstream).
#[inline]
pub(crate) fn flush_tiny(x: &mut [f32]) {
    for v in x {
        if v.abs() < 1e-25 {
            *v = 0.0;
        }
    }
}

/// Log map of `v in lo..hi` to `a..b`.
#[inline]
pub(crate) fn logmap(v: f32, lo: f32, hi: f32, a: f64, b: f64) -> f64 {
    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f64;
    a * (b / a).powf(t)
}

/// Registry entry of `ENH` (Stereo Enhancer).
pub const ENH: ModelEntry = ModelEntry {
    token: "ENH",
    build: Build::Stereo(|fs, _| Box::new(enhancer::Enhancer::stereo(fs))),
};

/// Registry entry of `ENH2` (Dual Enhancer: two one-channel halves, positions A then B).
pub const ENH2: ModelEntry = ModelEntry {
    token: "ENH2",
    build: Build::Dual {
        half: |fs, _| Box::new(enhancer::Enhancer::half(fs)),
        map: HalfMap::Split(enhancer::HALF_NPAR),
    },
};

/// Registry entry of `EXC` (Stereo Exciter).
pub const EXC: ModelEntry = ModelEntry {
    token: "EXC",
    build: Build::Stereo(|fs, _| Box::new(exciter::Exciter::stereo(fs))),
};

/// Registry entry of `EXC2` (Dual Exciter).
pub const EXC2: ModelEntry = ModelEntry {
    token: "EXC2",
    build: Build::Dual {
        half: |fs, _| Box::new(exciter::Exciter::half(fs)),
        map: HalfMap::Split(exciter::NPAR),
    },
};

/// Registry entry of `IMG` (Stereo Imager).
pub const IMG: ModelEntry = ModelEntry {
    token: "IMG",
    build: Build::Stereo(|fs, _| Box::new(imager::Imager::new(fs))),
};

/// Registry entry of `EDI` (Edison EX1).
pub const EDI: ModelEntry = ModelEntry {
    token: "EDI",
    build: Build::Stereo(|fs, _| Box::new(edison::Edison::new(fs))),
};

/// Registry entry of `SON` (Sound Maxer: two one-channel halves, positions A then B).
pub const SON: ModelEntry = ModelEntry {
    token: "SON",
    build: Build::Dual {
        half: |fs, _| Box::new(maxer::SoundMaxer::new(fs)),
        map: HalfMap::Split(maxer::NPAR),
    },
};

/// The seven types of this family, by token.
pub const TOKENS: [&str; 7] = ["ENH", "ENH2", "EXC", "EXC2", "IMG", "EDI", "SON"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lag_lands_exactly_and_advances_like_ticks() {
        let mut a = Lag::new(0.0);
        a.set_tau(GLIDE_S, 48_000.0);
        a.t = 1.0;
        let mut b = a;
        for _ in 0..64 {
            a.tick();
        }
        b.advance(64);
        assert!((a.v - b.v).abs() < 1e-5);
        for _ in 0..400 {
            b.advance(64);
        }
        assert_eq!(b.v, 1.0);
    }

    #[test]
    fn balance_law_is_unity_at_centre() {
        assert_eq!(balance(0.0), (1.0, 1.0));
        assert_eq!(balance(1.0), (0.0, 1.0));
        assert_eq!(balance(-1.0), (1.0, 0.0));
    }

    #[test]
    fn fade_reaches_both_ends() {
        let mut f = Fade::new(48_000.0);
        f.on = false;
        for _ in 0..1000 {
            f.tick();
        }
        assert!(f.bypassed());
        f.on = true;
        for _ in 0..1000 {
            f.tick();
        }
        assert!(f.steady_on());
    }
}
