//! `ENH` (Stereo Enhancer) and `ENH2` (Dual Enhancer) halves: SPL Vitalizer-style band
//! enhancer. Forked from wing-simulator wing-blocks `models/fx_enhance.rs` `ENHANCE` (ULTRA
//! ENHANCER) @ 957b406 (same parameter set and 1..50 knob scales; models.md 8.11).
//!
//! Positions: `ENH` 0 `OutGain` -12..+12 dB, 1 `Spread` 0..100 %, 2 `BassGain` 0..100 %,
//! 3 `BassFreq` 1..50, 4 `MidGain` 0..100 %, 5 `MidQ` 1..50 (X004: the mid control is a Q, not
//! a frequency), 6 `HiGain` 0..100 %, 7 `HiFreq` 1..50, 8 `Solo` OFF/ON. An `ENH2` half has the
//! same list without `Spread` (8 positions, `HalfMap::Split(8)`).
//!
//! DSP (at 4x, per channel): bass band = LP2 at BASS FREQ, mid band = band-pass at 1 kHz with
//! Q = MID Q, high band = HP2 at HI FREQ. Each band drives a biased-tanh residual (pure harmonics,
//! high-passed above the band's lower edge, ADAA1) and is added back with its linear band, weight
//! = the band's gain (0..100 %): `enh = sum g_b (lin_b band_b + 1.5 harm_b)`, `lin` = 1.0 / 0.5 /
//! 0.6 (bass / mid / high, [`ENH_LIN`]). Output `OutGain (Dry + enh)` with the dry signal delayed
//! by [`super::OS_LATENCY`]; `Spread` scales the side component of the enhancement by
//! `1 + Spread/100` (stereo only); `Solo` removes the dry signal (added signal only).
//!
//! Maps \[I] (WING's): BASS FREQ 1..50 -> 30..400 Hz, HI FREQ 1..50 -> 2..12 kHz (both log), MID Q
//! 1..50 -> 0.3..8 (log). X32 defaults (`ENH` 11 / 25 / 40) give 51 Hz / Q 1.5 / 8.3 kHz.
//! Band gains, `Spread`, `OutGain` and `Solo` glide over [`super::GLIDE_S`]; filter changes apply
//! at the next commit (as WING). All band gains 0 with `Solo` off fades to a bit-exact, zero-latency
//! bypass (the output gain still applies).

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::delay::FixedDelay;
use x32_dsp::gain::db_to_lin;
use x32_dsp::oversample::Oversampler4x;
use x32_dsp::shaper::{Adaa1, BiasedTanh};

use super::{
    flush_tiny, logmap, Fade, Lag, Warm, CHUNK, GLIDE_S, OS_LATENCY, OS_PRE_DELAY, Q_BW, WARM_DRY,
    WARM_WET,
};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions per `ENH2` half.
pub const HALF_NPAR: u16 = 8;
/// Mid band centre (Hz).
pub const MID_HZ: f64 = 1000.0;
/// Linear band share added back per band (bass, mid, high).
pub const ENH_LIN: [f64; 3] = [1.0, 0.5, 0.6];
/// Harmonic share per band.
pub const ENH_HARM: f64 = 1.5;
const SAT_BIAS: [f64; 3] = [0.5, 0.3, 0.2];
const DRIVE: [f64; 3] = [4.0, 3.0, 3.0];

/// Logical controls (the `ENH` positions).
pub mod ctl {
    pub const OUT: usize = 0;
    pub const SPREAD: usize = 1;
    pub const BASS: usize = 2;
    pub const BASSF: usize = 3;
    pub const MID: usize = 4;
    pub const MIDQ: usize = 5;
    pub const HI: usize = 6;
    pub const HIF: usize = 7;
    pub const SOLO: usize = 8;
}

/// Band frequencies for the knob values: (bass corner Hz, mid Q, high corner Hz).
pub fn band_map(bassf: f32, midq: f32, hif: f32) -> (f64, f64, f64) {
    (
        logmap(bassf, 1.0, 50.0, 30.0, 400.0),
        logmap(midq, 1.0, 50.0, 0.3, 8.0),
        logmap(hif, 1.0, 50.0, 2000.0, 12_000.0),
    )
}

/// The band shapers with their constants: antiderivative offset `F(0)` (the ADAA state starts
/// at 0, 0) and residual normalisation `1 / (drive f'(0))`.
struct Shapers {
    sat: [BiasedTanh; 3],
    f0: [f64; 3],
    norm: [f64; 3],
}

impl Shapers {
    fn new() -> Self {
        let sat = SAT_BIAS.map(BiasedTanh::new);
        Self {
            f0: core::array::from_fn(|k| sat[k].big_r(0.0)),
            norm: core::array::from_fn(|k| 1.0 / (DRIVE[k] * sat[k].slope())),
            sat,
        }
    }
}

struct EnhCh {
    os: Oversampler4x,
    pre: FixedDelay<4>,
    /// band filters: bass LP, mid BP, high HP
    band: [BiquadF64; 3],
    /// harmonic high-passes per band
    hh: [BiquadF64; 3],
    ad: [Adaa1; 3],
    /// band gains (glide at 4x)
    g: [Lag; 3],
    dry: FixedDelay<64>,
}

impl EnhCh {
    fn new(fs: f64) -> Self {
        let mut g = [Lag::new(0.0); 3];
        g.iter_mut().for_each(|l| l.set_tau(GLIDE_S, 4.0 * fs));
        Self {
            os: Oversampler4x::new(CHUNK),
            pre: FixedDelay::new(OS_PRE_DELAY),
            band: [BiquadF64::default(); 3],
            hh: [BiquadF64::default(); 3],
            ad: [Adaa1::default(); 3],
            g,
            dry: FixedDelay::new(OS_LATENCY),
        }
    }

    /// Clear the processing state (the dry delay keeps running through a bypass).
    fn clear_wet(&mut self) {
        self.os.reset();
        self.pre.reset();
        self.band.iter_mut().for_each(BiquadF64::reset);
        self.hh.iter_mut().for_each(BiquadF64::reset);
        self.ad.iter_mut().for_each(Adaa1::reset);
    }

    fn flush(&mut self) {
        self.band.iter_mut().for_each(BiquadF64::flush_denormals);
        self.hh.iter_mut().for_each(BiquadF64::flush_denormals);
        for g in &mut self.g {
            g.settle();
        }
    }
}

/// `ENH` (stereo) or one `ENH2` half (one channel); see the module doc.
pub struct Enhancer {
    params: ParamBank,
    stereo: bool,
    fs: f64,
    ch: [EnhCh; 2],
    sh: Shapers,
    out: Lag,
    dry: Lag,
    spread: Lag,
    fade: Fade,
    warm: Warm<WARM_DRY>,
    warm_wet: Warm<WARM_WET>,
    stale: bool,
    fresh: bool,
}

impl Enhancer {
    /// `ENH` at `fs`. Allocates (oversampler buffers).
    pub fn stereo(fs: f64) -> Self {
        let spec = TypeSpec::by_token("ENH").expect("ENH type");
        Self::build(ParamBank::new(spec), true, fs)
    }

    /// One `ENH2` half at `fs`. Allocates.
    pub fn half(fs: f64) -> Self {
        let spec = TypeSpec::by_token("ENH2").expect("ENH2 type");
        Self::build(ParamBank::half(spec), false, fs)
    }

    fn build(params: ParamBank, stereo: bool, fs: f64) -> Self {
        let mut m = Self {
            params,
            stereo,
            fs,
            ch: [EnhCh::new(fs), EnhCh::new(fs)],
            sh: Shapers::new(),
            out: Lag::new(1.0),
            dry: Lag::new(1.0),
            spread: Lag::new(1.0),
            fade: Fade::new(fs),
            warm: Warm::default(),
            warm_wet: Warm::default(),
            stale: false,
            fresh: true,
        };
        for l in [&mut m.out, &mut m.dry, &mut m.spread] {
            l.set_tau(GLIDE_S, fs);
        }
        m.reset();
        m
    }

    /// Position of logical control `c` (None: `Spread` on a half).
    fn pos(&self, c: usize) -> Option<u16> {
        match (self.stereo, c) {
            (true, c) => Some(c as u16),
            (false, ctl::SPREAD) => None,
            (false, 0) => Some(0),
            (false, c) => Some(c as u16 - 1),
        }
    }

    fn get(&self, c: usize) -> f32 {
        self.pos(c).map_or(0.0, |p| self.params.get(p))
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let fs4 = 4.0 * self.fs;
        let (fb, q, fh) = band_map(
            self.get(ctl::BASSF),
            self.get(ctl::MIDQ),
            self.get(ctl::HIF),
        );
        let fh = fh.min(self.fs * 0.45);
        let band = [
            Coeffs::lowpass(fs4, fb, Q_BW),
            Coeffs::bandpass(fs4, MID_HZ, q),
            Coeffs::highpass(fs4, fh, Q_BW),
        ];
        let hh = [
            Coeffs::highpass(fs4, fb * 1.6, Q_BW),
            Coeffs::highpass(fs4, MID_HZ * 1.4, Q_BW),
            Coeffs::highpass(fs4, fh, Q_BW),
        ];
        let pct = |v: f32| (v * 0.01).clamp(0.0, 1.0);
        let gains = [
            pct(self.get(ctl::BASS)),
            pct(self.get(ctl::MID)),
            pct(self.get(ctl::HI)),
        ];
        for ch in &mut self.ch {
            for k in 0..3 {
                ch.band[k].set_coeffs(band[k]);
                ch.hh[k].set_coeffs(hh[k]);
                ch.g[k].t = gains[k];
            }
        }
        let solo = self.get(ctl::SOLO) >= 0.5;
        self.out.t = db_to_lin(self.get(ctl::OUT).clamp(-12.0, 12.0));
        self.dry.t = if solo { 0.0 } else { 1.0 };
        self.spread.t = 1.0 + pct(self.get(ctl::SPREAD));
        self.fade.on = solo || gains.iter().any(|&g| g > 0.0);
        if self.fresh {
            self.snap();
        }
    }

    fn snap(&mut self) {
        for l in [&mut self.out, &mut self.dry, &mut self.spread] {
            l.snap();
        }
        for ch in &mut self.ch {
            ch.g.iter_mut().for_each(Lag::snap);
        }
        self.fade.snap();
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

    /// Enhancement of `x` (in place) through channel `c`'s oversampled band path.
    fn enhance(ch: &mut EnhCh, sh: &Shapers, x: &mut [f32]) {
        let EnhCh {
            os,
            pre,
            band,
            hh,
            ad,
            g,
            ..
        } = ch;
        // a band whose gain is settled at 0 only keeps its band filter current
        let idle: [bool; 3] = core::array::from_fn(|k| g[k].v == 0.0 && g[k].t == 0.0);
        for k in 0..3 {
            if idle[k] {
                ad[k].reset();
                hh[k].reset();
            }
        }
        os.process(x, |hi| {
            for s in hi.iter_mut() {
                let v = pre.tick(*s) as f64;
                let mut e = 0.0;
                for k in 0..3 {
                    let b = band[k].tick(v);
                    if idle[k] {
                        continue;
                    }
                    let (st, f0) = (sh.sat[k], sh.f0[k]);
                    let r = ad[k].tick(DRIVE[k] * b, |u| st.r(u), |u| st.big_r(u) - f0);
                    let harm = hh[k].tick(r * sh.norm[k]);
                    e += g[k].tick() as f64 * (ENH_LIN[k] * b + ENH_HARM * harm);
                }
                *s = e as f32;
            }
        });
    }

    /// One chunk (`l.len() <= CHUNK`); `r` is ignored for a half.
    fn chunk(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if n > 0 {
            self.fresh = false;
        }
        if self.fade.bypassed() {
            // dry (times the output gain); keep the dry delay line current for the next fade-in
            self.stale = true;
            for i in 0..n {
                self.warm.tick();
                self.warm_wet.tick();
                self.ch[0].dry.tick(l[i]);
                if self.stereo {
                    self.ch[1].dry.tick(r[i]);
                }
            }
            if self.out.settled() && self.out.v == 1.0 {
                return;
            }
            for i in 0..n {
                let g = self.out.tick();
                l[i] *= g;
                if self.stereo {
                    r[i] *= g;
                }
            }
            self.out.settle();
            return;
        }
        if self.stale {
            self.ch.iter_mut().for_each(EnhCh::clear_wet);
            self.stale = false;
        }
        let nch = if self.stereo { 2 } else { 1 };
        let mut wet = [[0.0f32; CHUNK]; 2];
        wet[0][..n].copy_from_slice(l);
        if nch == 2 {
            wet[1][..n].copy_from_slice(&r[..n]);
        }
        for (c, w) in wet.iter_mut().enumerate().take(nch) {
            Self::enhance(&mut self.ch[c], &self.sh, &mut w[..n]);
            flush_tiny(&mut w[..n]);
        }
        for i in 0..n {
            let (x0, x1) = (l[i], if nch == 2 { r[i] } else { 0.0 });
            let d0 = self.ch[0].dry.tick(x0);
            let ww = self.warm_wet.tick();
            let (mut a, mut b) = (ww * wet[0][i], ww * wet[1][i]);
            let (dry, g) = (self.dry.tick() * self.warm.tick(), self.out.tick());
            let w = self.fade.tick();
            if nch == 2 {
                let d1 = self.ch[1].dry.tick(x1);
                let sp = self.spread.tick();
                let (em, es) = (0.5 * (a + b), 0.5 * (a - b) * sp);
                a = em + es;
                b = em - es;
                let y1 = dry * d1 + b;
                r[i] = (x1 + w * (y1 - x1)) * g;
            }
            let y0 = dry * d0 + a;
            l[i] = (x0 + w * (y0 - x0)) * g;
        }
        for ch in self.ch.iter_mut().take(nch) {
            ch.flush();
        }
        for lag in [&mut self.out, &mut self.dry, &mut self.spread] {
            lag.settle();
        }
    }
}

impl FxModel for Enhancer {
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
            if self.stereo {
                // a stereo instance on one strip: the other input is silent
                z[..n].fill(0.0);
            }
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
    fn x32_defaults_map_to_musical_bands() {
        let (fb, q, fh) = band_map(11.0, 25.0, 40.0);
        assert!((45.0..60.0).contains(&fb), "{fb}");
        assert!((1.2..2.0).contains(&q), "{q}");
        assert!((8000.0..8600.0).contains(&fh), "{fh}");
        assert_eq!(band_map(1.0, 1.0, 1.0), (30.0, 0.3, 2000.0));
    }

    #[test]
    fn half_positions_skip_spread() {
        let h = Enhancer::half(48_000.0);
        assert_eq!(h.pos(ctl::OUT), Some(0));
        assert_eq!(h.pos(ctl::SPREAD), None);
        assert_eq!(h.pos(ctl::BASS), Some(1));
        assert_eq!(h.pos(ctl::SOLO), Some(7));
        // ENH2 half defaults: BassGainA 14, HiFreqA 50
        assert_eq!(h.get(ctl::BASS), 14.0);
        assert_eq!(h.get(ctl::HIF), 50.0);
    }
}
