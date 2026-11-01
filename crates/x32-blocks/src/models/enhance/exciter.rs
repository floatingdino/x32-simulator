//! `EXC` (Stereo Exciter) and `EXC2` (Dual Exciter) halves: Aphex Aural Exciter-style side-chain
//! harmonic generator. Forked from wing-simulator wing-blocks `models/fx_enhance.rs` `EXCITER` @
//! 957b406 (same parameter set; models.md 8.11).
//!
//! Positions (`EXC`; an `EXC2` half has the same 7, `HalfMap::Split(7)`): 0 `Tune` 1..10 kHz,
//! 1 `Peak` 0..100 %, 2 `ZeroFill` 0..100 %, 3 `Timbre` -50..+50, 4 `Harmonics` 0..100 %, 5 `Mix`
//! 0..100 %, 6 `Solo` OFF/ON.
//!
//! Side chain (at 4x, per channel): HP2 at TUNE (Q 0.71 .. 2.5 with PEAK, the resonance) -> drive
//! `k = 1 + 5 HARMONICS` -> shaper (ADAA1) -> `/sqrt(k)` -> HP2 at 0.7 TUNE (removes the even
//! shaper's DC and any intermodulation below the tune frequency, so the added signal lives above
//! TUNE). Output `Dry + MIX * added` with the dry signal delayed by [`super::OS_LATENCY`]; `Solo`
//! removes the dry signal (added signal only).
//!
//! Shaper \[I] (TIMBRE = odd <-> even, models.md 8.11): with `w = (TIMBRE + 50) / 100`,
//! `f(u) = (1 - w) tanh u + w (u + E tanh^2 u) + z tanh(5 u)`, `E` = [`EVEN_GAIN`], `z = 0.3
//! ZEROFILL` (WING's zero-crossing filler: a steep odd edge). TIMBRE -50 is WING's symmetric tanh
//! (odd harmonics only), +50 a linear part plus the even generator `tanh^2` (even harmonics only;
//! the fundamental passes unsaturated), in between a blend. WING biases its tanh by
//! `0.6 TIMBRE/50`, which makes both ends even-rich; WING's +-6 dB tilt shelf is dropped (TIMBRE
//! acts on the harmonic structure). Small-signal gain of the added path is `sqrt(k)` HP(TUNE) at
//! every TIMBRE, as WING.
//!
//! Mix and the dry level glide over [`super::GLIDE_S`]; filters apply at the next commit. MIX 0
//! with `Solo` off fades to a bit-exact, zero-latency bypass.

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::delay::FixedDelay;
use x32_dsp::oversample::Oversampler4x;
use x32_dsp::shaper::{ln_cosh, Adaa1};

use super::{
    flush_tiny, Fade, Lag, Warm, CHUNK, GLIDE_S, OS_LATENCY, OS_PRE_DELAY, Q_BW, WARM_DRY, WARM_WET,
};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions per type (`EXC`) / half (`EXC2`).
pub const NPAR: u16 = 7;
/// Even-generator gain `E` at TIMBRE +50 \[I].
pub const EVEN_GAIN: f64 = 0.5;
/// Zero-fill term gain at 100 % (WING).
pub const ZERO_FILL: f64 = 0.3;
/// Harmonic high-pass corner relative to TUNE.
pub const POST_HP: f64 = 0.7;

/// Positions.
pub mod pos {
    pub const TUNE: u16 = 0;
    pub const PEAK: u16 = 1;
    pub const ZERO: u16 = 2;
    pub const TIMBRE: u16 = 3;
    pub const HARM: u16 = 4;
    pub const MIX: u16 = 5;
    pub const SOLO: u16 = 6;
}

/// The exciter's static shaper and its antiderivative (see the module doc).
#[derive(Clone, Copy, Debug)]
pub struct Shaper {
    /// odd (tanh) weight `1 - w`
    pub odd: f64,
    /// even branch weight `w`
    pub even: f64,
    /// zero-fill weight
    pub zero: f64,
}

impl Shaper {
    /// For TIMBRE -50..50 and ZEROFILL 0..100 %.
    pub fn new(timbre: f32, zero_fill: f32) -> Self {
        let w = ((timbre as f64 + 50.0) / 100.0).clamp(0.0, 1.0);
        Self {
            odd: 1.0 - w,
            even: w,
            zero: ZERO_FILL * (zero_fill as f64 * 0.01).clamp(0.0, 1.0),
        }
    }

    #[inline(always)]
    pub fn f(&self, u: f64) -> f64 {
        let t = u.tanh();
        self.odd * t + self.even * (u + EVEN_GAIN * t * t) + self.zero * (5.0 * u).tanh()
    }

    /// Antiderivative of [`Shaper::f`].
    #[inline(always)]
    pub fn big_f(&self, u: f64) -> f64 {
        let lc = ln_cosh(u);
        let mut y = self.odd * lc + self.even * (0.5 * u * u + EVEN_GAIN * (u - u.tanh()));
        if self.zero != 0.0 {
            y += self.zero * 0.2 * ln_cosh(5.0 * u);
        }
        y
    }
}

/// Side-chain filters for TUNE (Hz) and PEAK (%) at rate `fs4`: (input HP, harmonic HP).
pub fn side_chain(fs4: f64, tune: f64, peak: f32) -> (Coeffs, Coeffs) {
    let q = Q_BW * (2.5 / Q_BW).powf((peak * 0.01).clamp(0.0, 1.0) as f64);
    (
        Coeffs::highpass(fs4, tune, q),
        Coeffs::highpass(fs4, tune * POST_HP, Q_BW),
    )
}

struct ExcCh {
    os: Oversampler4x,
    pre: FixedDelay<4>,
    hp1: BiquadF64,
    hp2: BiquadF64,
    ad: Adaa1,
    dry: FixedDelay<64>,
}

impl ExcCh {
    fn new() -> Self {
        Self {
            os: Oversampler4x::new(CHUNK),
            pre: FixedDelay::new(OS_PRE_DELAY),
            hp1: BiquadF64::default(),
            hp2: BiquadF64::default(),
            ad: Adaa1::default(),
            dry: FixedDelay::new(OS_LATENCY),
        }
    }

    /// Clear the processing state (the dry delay keeps running through a bypass).
    fn clear_wet(&mut self) {
        self.os.reset();
        self.pre.reset();
        self.hp1.reset();
        self.hp2.reset();
        self.ad.reset();
    }
}

/// `EXC` (stereo) or one `EXC2` half (one channel); see the module doc.
pub struct Exciter {
    params: ParamBank,
    stereo: bool,
    fs: f64,
    ch: [ExcCh; 2],
    shaper: Shaper,
    k: f64,
    norm: f64,
    mix: Lag,
    dry: Lag,
    fade: Fade,
    warm: Warm<WARM_DRY>,
    warm_wet: Warm<WARM_WET>,
    stale: bool,
    fresh: bool,
}

impl Exciter {
    /// `EXC` at `fs`. Allocates (oversampler buffers).
    pub fn stereo(fs: f64) -> Self {
        let spec = TypeSpec::by_token("EXC").expect("EXC type");
        Self::build(ParamBank::new(spec), true, fs)
    }

    /// One `EXC2` half at `fs`. Allocates.
    pub fn half(fs: f64) -> Self {
        let spec = TypeSpec::by_token("EXC2").expect("EXC2 type");
        Self::build(ParamBank::half(spec), false, fs)
    }

    fn build(params: ParamBank, stereo: bool, fs: f64) -> Self {
        let mut m = Self {
            params,
            stereo,
            fs,
            ch: [ExcCh::new(), ExcCh::new()],
            shaper: Shaper::new(0.0, 0.0),
            k: 1.0,
            norm: 1.0,
            mix: Lag::new(0.0),
            dry: Lag::new(1.0),
            fade: Fade::new(fs),
            warm: Warm::default(),
            warm_wet: Warm::default(),
            stale: false,
            fresh: true,
        };
        m.mix.set_tau(GLIDE_S, fs);
        m.dry.set_tau(GLIDE_S, fs);
        m.reset();
        m
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs4 = 4.0 * self.fs;
        let tune = (p.get(pos::TUNE) as f64)
            .clamp(1000.0, 10_000.0)
            .min(self.fs * 0.4);
        let (c1, c2) = side_chain(fs4, tune, p.get(pos::PEAK));
        let h = (p.get(pos::HARM) * 0.01).clamp(0.0, 1.0) as f64;
        self.k = 1.0 + 5.0 * h;
        self.norm = 1.0 / self.k.sqrt();
        self.shaper = Shaper::new(p.get(pos::TIMBRE), p.get(pos::ZERO));
        for ch in &mut self.ch {
            ch.hp1.set_coeffs(c1);
            ch.hp2.set_coeffs(c2);
        }
        let solo = p.on(pos::SOLO);
        self.mix.t = (p.get(pos::MIX) * 0.01).clamp(0.0, 1.0);
        self.dry.t = if solo { 0.0 } else { 1.0 };
        self.fade.on = solo || self.mix.t > 0.0;
        if self.fresh {
            self.mix.snap();
            self.dry.snap();
            self.fade.snap();
        }
    }

    fn clear(&mut self) {
        for ch in &mut self.ch {
            ch.clear_wet();
            ch.dry.reset();
        }
        self.warm.reset();
        self.warm_wet.reset();
    }

    /// Whether the processor runs (not in the settled bypass).
    pub fn active(&self) -> bool {
        !self.fade.bypassed()
    }

    fn excite(ch: &mut ExcCh, sh: Shaper, k: f64, norm: f64, x: &mut [f32]) {
        let ExcCh {
            os,
            pre,
            hp1,
            hp2,
            ad,
            ..
        } = ch;
        os.process(x, |hi| {
            for s in hi.iter_mut() {
                let u = k * hp1.tick(pre.tick(*s) as f64);
                let y = ad.tick(u, |u| sh.f(u), |u| sh.big_f(u));
                *s = hp2.tick(y * norm) as f32;
            }
        });
        hp1.flush_denormals();
        hp2.flush_denormals();
    }

    fn chunk(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if n > 0 {
            self.fresh = false;
        }
        let nch = if self.stereo { 2 } else { 1 };
        if self.fade.bypassed() {
            // bit-exact dry; keep the dry delay line current for the next fade-in
            self.stale = true;
            for i in 0..n {
                self.warm.tick();
                self.warm_wet.tick();
                self.ch[0].dry.tick(l[i]);
                if nch == 2 {
                    self.ch[1].dry.tick(r[i]);
                }
            }
            return;
        }
        if self.stale {
            self.ch.iter_mut().for_each(ExcCh::clear_wet);
            self.stale = false;
        }
        let mut wet = [[0.0f32; CHUNK]; 2];
        wet[0][..n].copy_from_slice(l);
        if nch == 2 {
            wet[1][..n].copy_from_slice(&r[..n]);
        }
        let (sh, k, norm) = (self.shaper, self.k, self.norm);
        for (c, w) in wet.iter_mut().enumerate().take(nch) {
            Self::excite(&mut self.ch[c], sh, k, norm, &mut w[..n]);
            flush_tiny(&mut w[..n]);
        }
        for i in 0..n {
            let (mix, dry) = (
                self.mix.tick() * self.warm_wet.tick(),
                self.dry.tick() * self.warm.tick(),
            );
            let w = self.fade.tick();
            let x0 = l[i];
            let y0 = dry * self.ch[0].dry.tick(x0) + mix * wet[0][i];
            l[i] = x0 + w * (y0 - x0);
            if nch == 2 {
                let x1 = r[i];
                let y1 = dry * self.ch[1].dry.tick(x1) + mix * wet[1][i];
                r[i] = x1 + w * (y1 - x1);
            }
        }
        self.mix.settle();
        self.dry.settle();
    }
}

impl FxModel for Exciter {
    fn load_defaults(&mut self) {
        self.params.load_defaults();
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        self.params.set(pos, value);
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.params.param(pos)
    }
    fn commit(&mut self) {
        if self.params.take_dirty() != 0 {
            self.apply();
        }
    }
    fn reset(&mut self) {
        self.fresh = true;
        self.apply();
        self.clear();
        self.stale = false;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if !self.stereo {
            self.process_mono(l);
            return;
        }
        let n = l.len().min(r.len());
        for (a, b) in l[..n].chunks_mut(CHUNK).zip(r[..n].chunks_mut(CHUNK)) {
            self.chunk(a, b);
        }
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        let mut z = [0.0f32; CHUNK];
        for c in x.chunks_mut(CHUNK) {
            let n = c.len();
            z[..n].fill(0.0);
            self.chunk(c, &mut z[..n]);
        }
    }
    fn latency(&self) -> usize {
        if self.active() {
            OS_LATENCY
        } else {
            0
        }
    }
    fn max_latency(&self) -> usize {
        OS_LATENCY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antiderivative_matches_shaper() {
        for (t, z) in [(-50.0, 0.0), (0.0, 40.0), (50.0, 100.0), (14.0, 24.0)] {
            let s = Shaper::new(t, z);
            for i in -40..40 {
                let u = i as f64 * 0.17;
                let h = 1e-5;
                let d = (s.big_f(u + h) - s.big_f(u - h)) / (2.0 * h);
                assert!(
                    (d - s.f(u)).abs() < 1e-6,
                    "t {t} z {z} u {u}: {d} vs {}",
                    s.f(u)
                );
            }
        }
    }

    #[test]
    fn timbre_ends_are_odd_and_even() {
        let odd = Shaper::new(-50.0, 0.0);
        let even = Shaper::new(50.0, 0.0);
        for i in 1..30 {
            let u = i as f64 * 0.2;
            // odd: f(-u) = -f(u)
            assert!((odd.f(-u) + odd.f(u)).abs() < 1e-12);
            // even branch: f(u) - u is even
            assert!(((even.f(-u) + u) - (even.f(u) - u)).abs() < 1e-12);
        }
    }
}
