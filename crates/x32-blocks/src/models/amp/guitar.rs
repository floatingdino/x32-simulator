//! `AMP` / `AMP2` half: SansAmp PSA-1-style guitar amp (Tech 21; models.md 8.12).
//!
//! Forked from wing-simulator wing-blocks `models/fx_amp.rs` @ 957b406 (`Amp` with the `RACKAMP`
//! voice; tone stack, bright cap, presence, sag and the other amp voices dropped; the curves and
//! ADAA2 are the `x32_dsp::shaper` fork of the same file).
//!
//! ## Signal flow (per channel)
//!
//! ```text
//! base rate: sanitise -> pre-EQ: Buzz low shelf 180 Hz, Punch peak 400 Hz, Crunch peak 2.8 kHz
//! 4x       : PreAmp gain -> stage 1 -> stage 2 -> power coupling HP 25 Hz -> 2-pole LP 10 kHz -> Drive gain
//!            -> power stage (symmetric) -> alignment delay
//! base rate: post-EQ: Low shelf 120 Hz, High shelf 3.3 kHz -> cabinet (cross-faded on/off) -> Level -> DC blocker
//! ```
//!
//! * Stages: coupling HP -> gain 4 -> asymmetric cubic clipper `Curve::new(1, 1.4)` / `(1, 1.25)`
//!   (even + odd harmonics) -> 2-pole LP (10 / 8 kHz); every curve runs with second-order ADAA
//!   (`x32_dsp::shaper::Adaa2`, linear part untouched, one 4x sample of delay each).
//! * 4x oversampling (`Oversampler4x`, 45.5 samples round trip) + 3 curves + 3 samples of pure
//!   alignment = 6 samples at 4x: **[`AMP_LATENCY`] = 47** base-rate samples, fixed.
//! * Knobs (0..10, 5 = centre) \[I] (WING RACK AMP mapping): PreAmp = -12..+24 dB into the preamp,
//!   Buzz = +-12 dB low shelf 180 Hz, Punch = +-10 dB peak 400 Hz, Crunch = +-12 dB peak 2.8 kHz
//!   (all three *before* the distortion, so they shape where it breaks up), Drive = -12..+24 dB into
//!   the power stage, Low = +-12 dB shelf 120 Hz, High = +-12 dB shelf 3.3 kHz (after the
//!   distortion), Level = `(level / 5)^2` (0 = mute, 5 = unity, 10 = +12 dB) on top of the make-up
//!   [`MAKEUP_DB`] that keeps the defaults near the input level.
//! * Cabinet: SansAmp-style speaker emulation, a 6-biquad cascade at the base rate ([`cab_coeffs`]:
//!   HP 70 Hz, low resonance 160 Hz, mid scoop 700 Hz, presence 2 kHz, 2 low-passes 4.5 / 5.5 kHz):
//!   a short **minimum-phase** filter (every pole and zero on or inside the unit circle; no IR, no
//!   latency), -6 dB below its peak at ~57 Hz and ~4.2 kHz. OFF/ON cross-fades over 10 ms \[I].
//! * Knob changes glide (20 ms one-pole per knob, EQ redesigned per 64-sample chunk, gains ramped
//!   per sample).

use x32_dsp::biquad::{Biquad, BiquadF64, Coeffs};
use x32_dsp::oversample::Oversampler4x;
use x32_dsp::shaper::{Adaa2, Curve};
use x32_dsp::smooth::{one_pole_coeff, OnePoleSmoother};

use super::{db, sanitize, Align, Fo, Onset, CHUNK, OS, SMOOTH_S};
use crate::fx::{FxModel, ParamBank};

/// Parameter positions (one half / the stereo type).
pub mod pos {
    pub const PREAMP: u16 = 0;
    pub const BUZZ: u16 = 1;
    pub const PUNCH: u16 = 2;
    pub const CRUNCH: u16 = 3;
    pub const DRIVE: u16 = 4;
    pub const LEVEL: u16 = 5;
    pub const LOW: u16 = 6;
    pub const HIGH: u16 = 7;
    pub const CABINET: u16 = 8;
}

/// Positions per half.
pub const NP: usize = 9;
/// Knob positions (all but Cabinet).
const NK: usize = 8;
/// Delay (4x samples) of the oversampled section: one per ADAA2 curve plus pure alignment.
pub const OS_DELAY: usize = 6;
/// Latency (base-rate samples): 45.5 (oversampler) + 6 / 4.
pub const AMP_LATENCY: usize = 47;
/// Make-up gain (dB) putting the defaults near the input level \[I].
pub const MAKEUP_DB: f64 = -22.0;
/// Cabinet on/off cross-fade time constant (s).
pub const CAB_XFADE_S: f64 = 0.01;
/// Biquads in the cabinet.
pub const CAB_SECTIONS: usize = 6;
/// Output DC blocker corner (Hz).
const DC_HZ: f64 = 8.0;
/// Q of the 2-pole inter-stage low-passes.
const LP_Q: f64 = 0.6;

#[derive(Clone, Copy, Debug)]
struct Stage {
    gain: f64,
    curve: Curve,
    hp_hz: f64,
    lp_hz: f64,
}

/// The two preamp stages (WING RACKAMP voice) \[I].
const STAGES: [Stage; 2] = [
    Stage {
        gain: 4.0,
        curve: Curve::new(1.0, 1.4),
        hp_hz: 40.0,
        lp_hz: 10_000.0,
    },
    Stage {
        gain: 4.0,
        curve: Curve::new(1.0, 1.25),
        hp_hz: 30.0,
        lp_hz: 8_000.0,
    },
];
const N_STAGES: usize = STAGES.len();
const POWER: Curve = Curve::sym(1.0);
const POWER_HP_HZ: f64 = 25.0;
const POWER_LP_HZ: f64 = 10_000.0;
const _: () = assert!(N_STAGES < OS_DELAY);

/// Cabinet sections at `fs` (SansAmp-style speaker emulation) \[I].
pub fn cab_coeffs(fs: f64) -> [Coeffs; CAB_SECTIONS] {
    [
        Coeffs::highpass(fs, 70.0, 0.8),
        Coeffs::peak(fs, 160.0, 1.0, 2.0),
        Coeffs::peak(fs, 700.0, 0.9, -2.0),
        Coeffs::peak(fs, 2_000.0, 1.0, 3.0),
        Coeffs::lowpass(fs, 4_500.0, 0.75),
        Coeffs::lowpass(fs, 5_500.0, 0.6),
    ]
}

/// Bipolar knob: 0..10 -> `-range..+range` dB (5 = 0 dB).
#[inline]
fn bip(v: f64, range: f64) -> f64 {
    (v / 5.0 - 1.0) * range
}

/// Pre-EQ (Buzz, Punch, Crunch) for knob values `k` (0..10).
pub fn pre_eq(fs: f64, buzz: f64, punch: f64, crunch: f64) -> [Coeffs; 3] {
    [
        Coeffs::low_shelf(fs, 180.0, 0.7, bip(buzz, 12.0)),
        Coeffs::peak(fs, 400.0, 0.8, bip(punch, 10.0)),
        Coeffs::peak(fs, 2_800.0, 0.8, bip(crunch, 12.0)),
    ]
}

/// Post-EQ (Low, High) for knob values 0..10.
pub fn post_eq(fs: f64, low: f64, high: f64) -> [Coeffs; 2] {
    [
        Coeffs::low_shelf(fs, 120.0, 0.7, bip(low, 12.0)),
        Coeffs::high_shelf(fs, 3_300.0, 0.7, bip(high, 12.0)),
    ]
}

/// Linear gains derived from the knobs (ramped per sample across a chunk).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gains {
    pre: f64,
    drive: f64,
    out: f64,
}

fn gains(k: &[f32; NK]) -> Gains {
    let g = |p: u16| k[p as usize] as f64 / 10.0;
    let level = k[pos::LEVEL as usize] as f64 / 5.0;
    Gains {
        pre: db(-12.0 + 36.0 * g(pos::PREAMP)),
        drive: db(-12.0 + 36.0 * g(pos::DRIVE)),
        out: level * level * db(MAKEUP_DB),
    }
}

/// Per-channel DSP state.
#[derive(Clone, Copy, Debug, Default)]
struct Chan {
    pre_eq: [Biquad; 3],
    post_eq: [Biquad; 2],
    cab: [Biquad; CAB_SECTIONS],
    stages: [(Fo, Adaa2, BiquadF64); N_STAGES],
    power_hp: Fo,
    power_lp: BiquadF64,
    power: Adaa2,
    align: Align<OS_DELAY>,
    dc: Fo,
}

impl Chan {
    fn reset(&mut self) {
        for b in self
            .pre_eq
            .iter_mut()
            .chain(self.post_eq.iter_mut())
            .chain(self.cab.iter_mut())
        {
            b.reset();
        }
        for (hp, a, lp) in &mut self.stages {
            hp.reset();
            a.reset();
            lp.reset();
        }
        self.power_hp.reset();
        self.power_lp.reset();
        self.power.reset();
        self.align.reset();
        self.dc.reset();
    }

    fn flush(&mut self) {
        for (hp, _, lp) in &mut self.stages {
            hp.flush();
            lp.flush_denormals();
        }
        self.power_lp.flush_denormals();
        self.power_hp.flush();
        self.dc.flush();
        for b in self
            .pre_eq
            .iter_mut()
            .chain(self.post_eq.iter_mut())
            .chain(self.cab.iter_mut())
        {
            b.flush_denormals();
        }
    }
}

const WORK: usize = OS * CHUNK;

/// The oversampled section over one chunk for `N` channels (`w[c][..n]` in place). Runs stage by
/// stage over the chunk with the channels interleaved (each loop carries only its filter states).
fn os_section<const N: usize>(
    ch: &mut [Chan; N],
    w: &mut [[f64; WORK]; N],
    n: usize,
    g0: Gains,
    g1: Gains,
) {
    let inv = 1.0 / n as f64;
    let ramp = |a: f64, b: f64, i: usize| a + (b - a) * ((i + 1) as f64 * inv);
    for i in 0..n {
        let k = ramp(g0.pre, g1.pre, i);
        for wc in w.iter_mut() {
            wc[i] *= k;
        }
    }
    for (s, cfg) in STAGES.iter().enumerate() {
        for i in 0..n {
            for (c, wc) in ch.iter_mut().zip(w.iter_mut()) {
                let (hp, ad, lp) = &mut c.stages[s];
                let u = cfg.gain * hp.tick(wc[i]);
                wc[i] = lp.tick(ad.tick(cfg.curve, u));
            }
        }
    }
    for i in 0..n {
        let m = ramp(g0.drive, g1.drive, i);
        for (c, wc) in ch.iter_mut().zip(w.iter_mut()) {
            wc[i] = c.power_lp.tick(c.power_hp.tick(wc[i])) * m;
        }
    }
    let align = OS_DELAY - (N_STAGES + 1);
    for i in 0..n {
        for (c, wc) in ch.iter_mut().zip(w.iter_mut()) {
            let y = c.power.tick(POWER, wc[i]);
            wc[i] = c.align.tick(y, align);
        }
    }
}

/// `AMP` (stereo) or one `AMP2` half, see the module docs.
pub struct GuitarAmp {
    bank: ParamBank,
    fs: f64,
    chunk: usize,
    sm: [OnePoleSmoother; NK],
    /// Smoothed knob values of the last EQ design (NaN: none yet).
    designed: [f32; NK],
    gains: Gains,
    cab_on: bool,
    cab_w: f32,
    cab_c: f32,
    ch: [Chan; 2],
    os: [Oversampler4x; 2],
    hi: [Vec<f32>; 2],
    onset: Onset,
    work: [[f64; WORK]; 2],
}

impl GuitarAmp {
    /// A unit over `bank` (`ParamBank::new(AMP)` or `ParamBank::half(AMP2)`). Allocates.
    pub fn new(bank: ParamBank, fs: f64, max_block: usize) -> Self {
        let chunk = max_block.clamp(1, CHUNK);
        let mut m = Self {
            bank,
            fs,
            chunk,
            sm: [OnePoleSmoother::new(0.0, SMOOTH_S, fs); NK],
            designed: [f32::NAN; NK],
            gains: Gains::default(),
            cab_on: true,
            cab_w: 1.0,
            cab_c: (1.0 - one_pole_coeff(CAB_XFADE_S, fs)) as f32,
            ch: [Chan::default(); 2],
            os: [Oversampler4x::new(chunk), Oversampler4x::new(chunk)],
            hi: [vec![0.0; OS * chunk], vec![0.0; OS * chunk]],
            onset: Onset::new(fs, AMP_LATENCY),
            work: [[0.0; WORK]; 2],
        };
        let fo = fs * OS as f64;
        let cab = cab_coeffs(fs);
        for c in &mut m.ch {
            for (s, cfg) in c.stages.iter_mut().zip(&STAGES) {
                s.0.set(Fo::highpass(fo, cfg.hp_hz));
                s.2.set_coeffs(Coeffs::lowpass(fo, cfg.lp_hz, LP_Q));
            }
            c.power_hp.set(Fo::highpass(fo, POWER_HP_HZ));
            c.power_lp
                .set_coeffs(Coeffs::lowpass(fo, POWER_LP_HZ, LP_Q));
            for (b, &co) in c.cab.iter_mut().zip(&cab) {
                b.set_coeffs(co);
            }
            c.dc.set(Fo::highpass(fs, DC_HZ));
        }
        m.commit();
        m.reset();
        m
    }

    /// Staged knob value of `p`, clamped to 0..10.
    fn knob(&self, p: u16) -> f32 {
        self.bank.get(p).clamp(0.0, 10.0)
    }

    fn design(&mut self, k: &[f32; NK]) {
        let fs = self.fs;
        let f = |p: u16| k[p as usize] as f64;
        let pre = pre_eq(fs, f(pos::BUZZ), f(pos::PUNCH), f(pos::CRUNCH));
        let post = post_eq(fs, f(pos::LOW), f(pos::HIGH));
        for c in &mut self.ch {
            for (b, &co) in c.pre_eq.iter_mut().zip(&pre) {
                b.set_coeffs(co);
            }
            for (b, &co) in c.post_eq.iter_mut().zip(&post) {
                b.set_coeffs(co);
            }
        }
        self.designed = *k;
    }

    /// One chunk (`n <= self.chunk`) of `N` channels.
    fn chunk<const N: usize>(&mut self, bufs: [&mut [f32]; N]) {
        let n = bufs[0].len();
        let mut cur = [0.0f32; NK];
        for (c, s) in cur.iter_mut().zip(&mut self.sm) {
            *c = s.advance(n);
        }
        if cur
            .iter()
            .zip(&self.designed)
            .any(|(a, b)| b.is_nan() || (a - b).abs() >= 1e-5)
        {
            self.design(&cur);
        }
        let g0 = self.gains;
        let g1 = gains(&cur);
        self.gains = g1;
        let cab_target = if self.cab_on { 1.0f32 } else { 0.0 };

        let chans: &mut [Chan; N] = (&mut self.ch[..N]).try_into().expect("N <= 2");
        let work: &mut [[f64; WORK]; N] = (&mut self.work[..N]).try_into().expect("N <= 2");
        let nh = OS * n;
        // 1. sanitise + pre-EQ, upsample
        for c in 0..N {
            let buf = &mut *bufs[c];
            let ch = &mut chans[c];
            for x in buf.iter_mut() {
                let mut y = sanitize(*x);
                for b in &mut ch.pre_eq {
                    y = b.tick(y);
                }
                *x = y;
            }
            let hi = &mut self.hi[c][..nh];
            self.os[c].upsample(buf, hi);
            for (w, h) in work[c][..nh].iter_mut().zip(hi.iter()) {
                *w = *h as f64;
            }
        }
        // 2. oversampled section
        os_section::<N>(chans, work, nh, g0, g1);
        // 3. downsample, post-EQ, cabinet, level, DC blocker
        let w_start = self.cab_w;
        let mut w_end = w_start;
        let invn = 1.0 / n as f64;
        let onset = self.onset;
        let onset_on = onset.active();
        let cab_c = self.cab_c;
        let cab_active = w_start > 0.0 || cab_target > 0.0;
        for c in 0..N {
            let hi = &mut self.hi[c][..nh];
            for (h, w) in hi.iter_mut().zip(&work[c][..nh]) {
                *h = *w as f32;
            }
            let buf = &mut *bufs[c];
            self.os[c].downsample(hi, buf);
            let ch = &mut chans[c];
            let mut w = w_start;
            for (i, x) in buf.iter_mut().enumerate() {
                let mut y = *x;
                for b in &mut ch.post_eq {
                    y = b.tick(y);
                }
                if cab_active {
                    w += cab_c * (cab_target - w);
                    if (w - cab_target).abs() < 1e-4 {
                        w = cab_target;
                    }
                    let mut yc = y;
                    for b in &mut ch.cab {
                        yc = b.tick(yc);
                    }
                    y += w * (yc - y);
                }
                let mut out = g0.out + (g1.out - g0.out) * ((i + 1) as f64 * invn);
                if onset_on {
                    out *= onset.gain(i);
                }
                *x = (ch.dc.tick(y as f64) * out) as f32;
            }
            if !cab_active || w == 0.0 {
                for b in &mut ch.cab {
                    b.reset();
                }
            }
            w_end = w;
            ch.flush();
        }
        self.cab_w = w_end;
        self.onset.advance(n);
    }
}

impl FxModel for GuitarAmp {
    fn load_defaults(&mut self) {
        self.bank.load_defaults();
    }

    fn set_param(&mut self, pos: u16, value: f32) {
        self.bank.set(pos, value);
    }

    fn param(&self, pos: u16) -> Option<f32> {
        self.bank.param(pos)
    }

    fn commit(&mut self) {
        if self.bank.take_dirty() == 0 {
            return;
        }
        for p in 0..NK as u16 {
            let v = self.knob(p);
            self.sm[p as usize].set_target(v);
        }
        self.cab_on = self.bank.on(pos::CABINET);
    }

    fn reset(&mut self) {
        let mut cur = [0.0f32; NK];
        for (c, s) in cur.iter_mut().zip(&mut self.sm) {
            s.reset(s.target());
            *c = s.value();
        }
        for c in &mut self.ch {
            c.reset();
        }
        for o in &mut self.os {
            o.reset();
        }
        self.onset.reset();
        self.design(&cur);
        self.gains = gains(&cur);
        self.cab_w = if self.cab_on { 1.0 } else { 0.0 };
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let mut i = 0;
        while i < n {
            let e = (i + self.chunk).min(n);
            self.chunk::<2>([&mut l[i..e], &mut r[i..e]]);
            i = e;
        }
    }

    fn process_mono(&mut self, x: &mut [f32]) {
        let mb = self.chunk;
        for c in x.chunks_mut(mb) {
            self.chunk::<1>([c]);
        }
    }

    fn latency(&self) -> usize {
        AMP_LATENCY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::TypeSpec;
    use x32_dsp::Complex;

    #[test]
    fn positions_match_the_schema() {
        let s = TypeSpec::by_token("AMP").unwrap();
        assert_eq!(s.len(), NP);
        for (p, name) in [
            (pos::PREAMP, "PreAmp"),
            (pos::BUZZ, "Buzz"),
            (pos::PUNCH, "Punch"),
            (pos::CRUNCH, "Crunch"),
            (pos::DRIVE, "Drive"),
            (pos::LEVEL, "Level"),
            (pos::LOW, "Low"),
            (pos::HIGH, "High"),
            (pos::CABINET, "Cabinet"),
        ] {
            assert_eq!(s.params[p as usize].name, name);
        }
        let d = TypeSpec::by_token("AMP2").unwrap();
        assert_eq!(d.len(), 2 * NP);
        assert_eq!(d.params[NP].name, "PreAmpB");
        assert_eq!(d.params[NP + pos::LEVEL as usize].name, "LevelB");
    }

    #[test]
    fn eq_knobs_are_flat_at_centre() {
        let fs = 48_000.0;
        for c in pre_eq(fs, 5.0, 5.0, 5.0)
            .iter()
            .chain(post_eq(fs, 5.0, 5.0).iter())
        {
            for f in [50.0, 400.0, 2_800.0, 10_000.0] {
                assert!(c.magnitude_db(fs, f).abs() < 1e-9);
            }
        }
        assert!((pre_eq(fs, 10.0, 5.0, 5.0)[0].magnitude_db(fs, 30.0) - 12.0).abs() < 0.3);
        assert!((pre_eq(fs, 5.0, 0.0, 5.0)[1].magnitude_db(fs, 400.0) + 10.0).abs() < 0.01);
        assert!((pre_eq(fs, 5.0, 5.0, 10.0)[2].magnitude_db(fs, 2_800.0) - 12.0).abs() < 0.01);
        assert!((post_eq(fs, 0.0, 5.0)[0].magnitude_db(fs, 20.0) + 12.0).abs() < 0.3);
        assert!((post_eq(fs, 5.0, 10.0)[1].magnitude_db(fs, 18_000.0) - 12.0).abs() < 0.5);
    }

    /// The cabinet is minimum phase: every pole and zero of every section on or inside |z| = 1.
    #[test]
    fn cabinet_is_minimum_phase() {
        let roots = |a1: f64, a2: f64| -> [Complex; 2] {
            // z^2 + a1 z + a2
            let d = a1 * a1 - 4.0 * a2;
            if d >= 0.0 {
                let s = d.sqrt();
                [
                    Complex::new((-a1 + s) / 2.0, 0.0),
                    Complex::new((-a1 - s) / 2.0, 0.0),
                ]
            } else {
                let s = (-d).sqrt();
                [
                    Complex::new(-a1 / 2.0, s / 2.0),
                    Complex::new(-a1 / 2.0, -s / 2.0),
                ]
            }
        };
        for fs in [44_100.0, 48_000.0, 96_000.0] {
            for c in cab_coeffs(fs) {
                for p in roots(c.a1, c.a2) {
                    assert!(p.norm() < 1.0, "pole {p:?}");
                }
                for z in roots(c.b1 / c.b0, c.b2 / c.b0) {
                    assert!(z.norm() <= 1.0 + 1e-6, "zero {z:?}");
                }
            }
        }
    }
}
