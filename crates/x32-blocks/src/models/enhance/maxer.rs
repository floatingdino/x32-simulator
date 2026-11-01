//! `SON` (Sound Maxer) halves: BBE Sonic Maximizer 482i. Forked from wing-simulator wing-blocks
//! `models/filter_tool.rs` `MAX` (MAXER) @ 957b406, whose single section is a port of WING-Edit's
//! `ae::Cchfilter::update` (coefficients equal WING-Edit's; float32 arithmetic kept).
//!
//! Positions of a half (schema `SON` 0..3 = A, 4..7 = B, `HalfMap::Split(4)`): 0 `On` OFF/ON,
//! 1 `LoCont` 0..10, 2 `Process` 0..10, 3 `Gain` -12..+12 dB.
//!
//! DSP: one f64 2nd-order section. Poles from `s1 = 2 sin(pi 252.4/fs)`, `s2 = 2 sin(pi 1688.7/fs)`;
//! at `LoCont = Process = 0` the section is an **all-pass** (the BBE phase realignment: the low
//! band is delayed relative to the highs, see [`group_delay_s`]); `Process` raises `b2` (HF boost,
//! about +10.8 dB at Nyquist at 10), `LoCont` scales the `s1 s2` numerator term (LF contour,
//! +18 dB at DC at 10). X32 knobs 0..10 = WING's 0..100 % \[I]. Like WING's MAX the section is
//! linear: the 482i's level-dependent (VCA) HF processing is not modelled \[H] (hardware item).
//!
//! The coefficients ramp linearly over [`RAMP_S`] after a change (stable between two stable sets);
//! `Gain` glides; `On` cross-fades over [`super::BYPASS_FADE_S`] and OFF (settled) is bit-exact dry.
//! Latency 0.

use std::f64::consts::PI;

use x32_dsp::biquad::Coeffs;
use x32_dsp::gain::db_to_lin;

use super::{Fade, Lag, GLIDE_S};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions per half.
pub const NPAR: u16 = 4;
/// Coefficient ramp time after a parameter change.
pub const RAMP_S: f64 = 0.010;

// `ae::Cchfilter::update` constants (WING T04J port).
const MAX_F1: f64 = f64::from_bits(0x406f_8ccc_cccc_cccd); // 252.4 Hz
const MAX_F2: f64 = f64::from_bits(0x409a_62cc_cccc_cccd); // 1688.7 Hz
const MAX_K: f64 = f64::from_bits(0xbffa_589b_7694_20e2); // -1.6466
const MAX_C: f64 = f64::from_bits(0x3fe3_6f00_68db_8bac); // 0.6073
const MAX_PROC: f64 = f64::from_bits(0x4000_1eb8_51eb_851f); // 2.015

/// Positions.
pub mod pos {
    pub const ON: u16 = 0;
    pub const LO_CONT: u16 = 1;
    pub const PROCESS: u16 = 2;
    pub const GAIN: u16 = 3;
}

/// MAXER section for `LoCont` and `Process` on the X32 0..10 scale (WING `max_coeffs` with
/// `low = 10 LoCont`, `proc = 10 Process` percent).
pub fn coeffs(fs: f64, lo_cont: f64, process: f64) -> Coeffs {
    let low = (lo_cont * 10.0).clamp(0.0, 100.0);
    let pr = (process * 10.0).clamp(0.0, 100.0);
    let pifs = (PI / fs) as f32 as f64;
    let s11 = (2.0 * (pifs * MAX_F1).sin()) as f32;
    let s0 = (2.0 * (pifs * MAX_F2).sin()) as f32;
    let s1 = (MAX_K - s11 as f64) as f32;
    let lo = ((low as f32) as f64 * 2.5 / 100.0 + 1.0) as f32;
    let b2 = ((pr as f32) as f64 * MAX_PROC / 100.0 + 1.0) as f32;
    let b0 = s0.mul_add(s1, (lo * s11).mul_add(s0, b2));
    let b1 = b2.mul_add(-2.0, -s0 * s1);
    let d = s0 as f64 / MAX_C;
    let a1 = (d + s11.mul_add(s0, -2.0) as f64) as f32;
    let a2 = (1.0 - d) as f32;
    Coeffs {
        b0: b0 as f64,
        b1: b1 as f64,
        b2: b2 as f64,
        a1: a1 as f64,
        a2: a2 as f64,
    }
}

/// Group delay (s) of `c` at `f` Hz (numerical phase derivative).
pub fn group_delay_s(c: &Coeffs, fs: f64, f: f64) -> f64 {
    let df = 0.5;
    let ph = |f: f64| {
        let h = c.response(fs, f);
        h.im.atan2(h.re)
    };
    let mut dp = ph(f + df) - ph(f - df);
    while dp > PI {
        dp -= 2.0 * PI;
    }
    while dp < -PI {
        dp += 2.0 * PI;
    }
    -dp / (2.0 * PI * 2.0 * df)
}

fn arr(c: Coeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

/// One `SON` half (one channel); see the module doc.
pub struct SoundMaxer {
    params: ParamBank,
    fs: f64,
    cur: [f64; 5],
    step: [f64; 5],
    target: [f64; 5],
    remaining: u32,
    ramp_len: u32,
    s: [f64; 2],
    gain: Lag,
    on: Fade,
    fresh: bool,
}

impl SoundMaxer {
    /// A half at `fs`, defaults applied. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("SON").expect("SON type");
        let mut m = Self {
            params: ParamBank::half(spec),
            fs,
            cur: arr(Coeffs::IDENTITY),
            step: [0.0; 5],
            target: arr(Coeffs::IDENTITY),
            remaining: 0,
            ramp_len: ((RAMP_S * fs) as u32).max(1),
            s: [0.0; 2],
            gain: Lag::new(1.0),
            on: Fade::new(fs),
            fresh: true,
        };
        m.gain.set_tau(GLIDE_S, fs);
        m.reset();
        m
    }

    /// The section for the staged parameters.
    pub fn design(&self) -> Coeffs {
        coeffs(
            self.fs,
            self.params.get(pos::LO_CONT) as f64,
            self.params.get(pos::PROCESS) as f64,
        )
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        self.target = arr(self.design());
        self.gain.t = db_to_lin(self.params.get(pos::GAIN).clamp(-12.0, 12.0));
        self.on.on = self.params.on(pos::ON);
        if self.fresh {
            self.cur = self.target;
            self.remaining = 0;
            self.gain.snap();
            self.on.snap();
        } else if self.cur != self.target {
            let inv = 1.0 / self.ramp_len as f64;
            for i in 0..5 {
                self.step[i] = (self.target[i] - self.cur[i]) * inv;
            }
            self.remaining = self.ramp_len;
        }
    }

    fn run(&mut self, x: &mut [f32]) {
        if !x.is_empty() {
            self.fresh = false;
        }
        if self.on.bypassed() {
            self.s = [0.0; 2];
            return;
        }
        for v in x.iter_mut() {
            if self.remaining > 0 {
                self.remaining -= 1;
                if self.remaining == 0 {
                    self.cur = self.target;
                } else {
                    for k in 0..5 {
                        self.cur[k] += self.step[k];
                    }
                }
            }
            let [b0, b1, b2, a1, a2] = self.cur;
            let xi = *v as f64;
            let y = b0 * xi + self.s[0];
            self.s[0] = b1 * xi - a1 * y + self.s[1];
            self.s[1] = b2 * xi - a2 * y;
            let y = (y as f32) * self.gain.tick();
            let w = self.on.tick();
            *v += w * (y - *v);
        }
        for st in &mut self.s {
            if st.abs() < 1e-30 {
                *st = 0.0;
            }
        }
        self.gain.settle();
    }
}

impl FxModel for SoundMaxer {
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
        self.s = [0.0; 2];
    }
    fn process(&mut self, l: &mut [f32], _r: &mut [f32]) {
        self.run(l);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    #[test]
    fn neutral_section_is_allpass_delaying_the_lows() {
        let c = coeffs(FS, 0.0, 0.0);
        for f in [20.0, 100.0, 1000.0, 5000.0, 15_000.0] {
            assert!(
                c.magnitude_db(FS, f).abs() < 0.01,
                "{f}: {}",
                c.magnitude_db(FS, f)
            );
        }
        let lo = group_delay_s(&c, FS, 60.0);
        let hi = group_delay_s(&c, FS, 8000.0);
        assert!(lo > hi + 2e-4, "lows {lo} s vs highs {hi} s");
    }

    #[test]
    fn contours_act_on_their_band() {
        let base = coeffs(FS, 0.0, 0.0);
        let lo = coeffs(FS, 10.0, 0.0);
        let hp = coeffs(FS, 0.0, 10.0);
        assert!(lo.magnitude_db(FS, 30.0) > 10.0);
        assert!(lo.magnitude_db(FS, 12_000.0).abs() < 1.0);
        assert!(hp.magnitude_db(FS, 15_000.0) > 8.0);
        assert!(hp.magnitude_db(FS, 30.0).abs() < 1.0);
        assert!(base.magnitude_db(FS, 30.0).abs() < 0.01);
    }
}
