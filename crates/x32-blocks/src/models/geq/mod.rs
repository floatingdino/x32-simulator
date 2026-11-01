//! Graphic EQ family (F1, X041a): `GEQ` (Stereo Graphic EQ), `GEQ2` (Dual Graphic EQ), `TEQ`
//! (Stereo TruEQ), `TEQ2` (Dual TruEQ). Forked from wing-simulator wing-blocks
//! `models/fx_eqdyn/geq.rs` @ 957b406 (WING `fx_parchg_geq` STD / TRU); GEQ / GEQ2 were the X040
//! reference models. TruEQ's solver and its off-RT plumbing live in [`truq`].
//!
//! Parameters (schema): `GEQ` positions 0..31 = the 31 ISO 1/3-octave band gains 20 Hz..20 kHz
//! (-15..+15 dB, 0.5 dB steps), 31 = `Lvl` (-15..+15 dB). `GEQ2` = the same 32 for A, then for B
//! (`HalfMap::Split(32)`; each half is a one-channel [`Geq`]). `TEQ` / `TEQ2`: identical layout.
//!
//! DSP: 31 peaking sections in series (f64 TDF-II, `x32_dsp::design::peak_orfanidis`, exact gain at
//! the centre), constant Q = 4.32 (exactly 1/3 octave between the dB-midpoint frequencies at every
//! gain; see [`Q_BASE`] for why WING's `4.32 * 10^(|g|/40)` is constant-Q) with WING's HF Q scaling
//! ([`hf_q`]). WING `fx_parchg_geq` STD lineage \[H]: no X32 GEQ oracle exists (reference-curves.md
//! section 4); D. Brashler's WING Smaart measurement (a 5-band +9 dB plateau reads ~+15 dB at 1 kHz)
//! agrees with constant-Q 1/3-octave bands (+14.5 dB), not with bands narrowing with gain (+11.3).
//! A 0 dB band is the identity and is skipped, so all bands and `Lvl` at 0 dB pass audio bit-exact. A
//! commit ramps every changed section's coefficients linearly over [`RAMP`] samples and the level
//! over the same time (no zipper noise).
//!
//! TruEQ ([`Law::Tru`]): the same filter bank with WING's wider TRU bells, driven by internal gains
//! solved so the response at the 31 centres equals the faders ([`truq`]; the solve runs on a
//! background thread, the WING closed form plays until it lands, ~2-5 ms). The RTA feed of the
//! slot is the rack's (model input / output), so it is the same for all four types.

use std::sync::Arc;

use x32_dsp::biquad::Coeffs;
use x32_dsp::design::peak_orfanidis;

use crate::fx::{Build, FxModel, HalfMap, ModelEntry, ParamBank, TypeSpec};

pub mod truq;

/// Number of bands.
pub const BANDS: usize = 31;
/// Band centre frequencies (Hz).
pub const FREQS: [f64; BANDS] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];
/// Position of the output level.
pub const LEVEL: u16 = 31;
/// Coefficient / level ramp after a change (samples).
pub const RAMP: u32 = 256;
/// STD band Q (RBJ / dB-midpoint definition, constant): exactly a 1/3-octave band.
///
/// WING-Edit's `fx_parchg_geq` passes `4.32 * 10^(|g|/40)` to `Cbiquad::hqpeq`, which divides its Q
/// argument by `sqrt(G) = 10^(|g|/40)` before designing (wing-simulator `wingcoef::peq`, `qp = q /
/// gb.sqrt()`), so the effective band is constant-Q 4.32 at every gain. (The X040 reference model
/// passed the undivided value, i.e. bands that narrowed with gain; corrected in X041a.)
pub const Q_BASE: f64 = 4.32;
/// `hqpeq`'s Q factor above [`HF_W`]: `Q * HF_Q_RATE^(w0 - HF_W)` (WING `hf_q`).
pub const HF_Q_RATE: f64 = 1.4;
/// Angular frequency (rad/sample) above which `hqpeq` scales Q (WING `W_HI`, 13.9 kHz at 48 kHz).
pub const HF_W: f64 = 1.822_123_74;

/// WING `hqpeq` high-frequency Q scaling for a band at `f` Hz.
pub fn hf_q(fs: f64, f: f64, q: f64) -> f64 {
    let w0 = 2.0 * std::f64::consts::PI * f / fs;
    if w0 > HF_W {
        q * HF_Q_RATE.powf(w0 - HF_W)
    } else {
        q
    }
}

/// Registry entry of `GEQ`.
pub const GEQ: ModelEntry = ModelEntry {
    token: "GEQ",
    build: Build::Stereo(|fs, _| Box::new(Geq::new("GEQ", fs, 2))),
};

/// Registry entry of `GEQ2` (two one-channel halves).
pub const GEQ2: ModelEntry = ModelEntry {
    token: "GEQ2",
    build: Build::Dual {
        half: |fs, _| Box::new(Geq::new("GEQ2", fs, 1)),
        map: HalfMap::Split(32),
    },
};

/// Registry entry of `TEQ` (Stereo TruEQ).
pub const TEQ: ModelEntry = ModelEntry {
    token: "TEQ",
    build: Build::Stereo(|fs, _| Box::new(Geq::new("TEQ", fs, 2))),
};

/// Registry entry of `TEQ2` (Dual TruEQ, two one-channel halves).
pub const TEQ2: ModelEntry = ModelEntry {
    token: "TEQ2",
    build: Build::Dual {
        half: |fs, _| Box::new(Geq::new("TEQ2", fs, 1)),
        map: HalfMap::Split(32),
    },
};

/// Band `i`'s section for gain `g` dB.
pub fn band(fs: f64, i: usize, g: f64) -> Coeffs {
    peak_orfanidis(fs, FREQS[i], hf_q(fs, FREQS[i], Q_BASE), g)
}

const IDENT: [f64; 5] = [1.0, 0.0, 0.0, 0.0, 0.0];

fn arr(c: Coeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

/// One band: coefficients ramping toward a target, state per channel.
#[derive(Clone, Copy)]
struct Band {
    cur: [f64; 5],
    target: [f64; 5],
    step: [f64; 5],
    left: u32,
    s: [[f64; 2]; 2],
}

impl Band {
    const fn new() -> Self {
        Self {
            cur: IDENT,
            target: IDENT,
            step: [0.0; 5],
            left: 0,
            s: [[0.0; 2]; 2],
        }
    }

    fn set_target(&mut self, t: [f64; 5], ramp: bool) {
        self.target = t;
        if ramp {
            for ((st, &tk), &ck) in self.step.iter_mut().zip(&t).zip(&self.cur) {
                *st = (tk - ck) / RAMP as f64;
            }
            self.left = RAMP;
        } else {
            self.cur = t;
            self.left = 0;
        }
    }

    fn active(&self) -> bool {
        self.left > 0 || self.cur != IDENT
    }

    #[inline]
    fn run(&mut self, ch: usize, x: &mut [f32], ramping: bool) {
        let mut c = self.cur;
        let [mut s1, mut s2] = self.s[ch];
        let mut left = self.left;
        for v in x.iter_mut() {
            if ramping && left > 0 {
                left -= 1;
                if left == 0 {
                    c = self.target;
                } else {
                    for (ck, sk) in c.iter_mut().zip(&self.step) {
                        *ck += sk;
                    }
                }
            }
            let xi = *v as f64;
            let y = c[0] * xi + s1;
            s1 = c[1] * xi - c[3] * y + s2;
            s2 = c[2] * xi - c[4] * y;
            *v = y as f32;
        }
        // flush state that decayed below any audible / f32-normal output
        if s1.abs() < 1e-30 {
            s1 = 0.0;
        }
        if s2.abs() < 1e-30 {
            s2 = 0.0;
        }
        self.s[ch] = [s1, s2];
        if ramping {
            self.cur = c;
            self.left = left;
        }
    }
}

/// Band law of a [`Geq`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Law {
    /// `GEQ` / `GEQ2`: each fader drives its own proportional-Q section ([`band`]).
    Std,
    /// `TEQ` / `TEQ2`: internal gains solved so the response follows the faders ([`truq`]).
    Tru,
}

/// The graphic EQ (stereo with 2 channels, a dual half with 1), STD or TRU law.
pub struct Geq {
    params: ParamBank,
    fs: f64,
    channels: usize,
    law: Law,
    bands: [Band; BANDS],
    /// Internal gains (dB) behind the band targets (the faders for STD).
    internal: [f64; BANDS],
    level: f32,
    level_target: f32,
    level_step: f32,
    level_left: u32,
    /// TRU: solver mailbox, last posted request id, last result sequence seen.
    mailbox: Option<Arc<truq::Mailbox>>,
    posted: u32,
    seen: u32,
}

impl Geq {
    /// `token` `GEQ` / `TEQ` (2 channels, 32 positions) or `GEQ2` / `TEQ2` (a half: 1 channel, 32
    /// positions). TRU instances register a solver mailbox (control thread only).
    pub fn new(token: &str, fs: f64, channels: usize) -> Self {
        let spec = TypeSpec::by_token(token).expect("GEQ type");
        let params = if channels == 1 {
            ParamBank::half(spec)
        } else {
            ParamBank::new(spec)
        };
        let law = if token.starts_with("TEQ") {
            Law::Tru
        } else {
            Law::Std
        };
        let mut g = Self {
            params,
            fs,
            channels: channels.clamp(1, 2),
            law,
            bands: [Band::new(); BANDS],
            internal: [0.0; BANDS],
            level: 1.0,
            level_target: 1.0,
            level_step: 0.0,
            level_left: 0,
            mailbox: (law == Law::Tru).then(|| truq::register(fs)),
            posted: 0,
            seen: 0,
        };
        g.apply(false);
        g
    }

    /// The band law.
    pub fn law(&self) -> Law {
        self.law
    }

    /// Internal gains (dB) of the band targets: the faders (STD), the closed-form estimate until
    /// the solve lands, then the solved gains (TRU).
    pub fn internal_gains(&self) -> &[f64; BANDS] {
        &self.internal
    }

    /// The band section of band `i` at internal gain `g` under this law.
    fn section(&self, i: usize, g: f64) -> [f64; 5] {
        if g == 0.0 {
            return IDENT;
        }
        arr(match self.law {
            Law::Std => band(self.fs, i, g),
            Law::Tru => truq::tru_band(self.fs, i, g),
        })
    }

    /// Magnitude response (dB) of the band targets and level at `f` Hz.
    pub fn response_db(&self, f: f64) -> f64 {
        let mut db = 20.0 * (self.level_target as f64).log10();
        for (i, &g) in self.internal.iter().enumerate() {
            if g != 0.0 {
                let c = self.section(i, g);
                let c = Coeffs {
                    b0: c[0],
                    b1: c[1],
                    b2: c[2],
                    a1: c[3],
                    a2: c[4],
                };
                db += truq::section_db(&c, self.fs, f);
            }
        }
        db
    }

    /// TRU: whether the band targets are the solved gains for the committed faders.
    pub fn solved(&self) -> bool {
        self.law == Law::Std || self.posted == 0
    }

    /// TRU: solve the posted faders on this thread and apply them now (tests and offline renders;
    /// not for RT threads). No-op for STD.
    pub fn solve_blocking(&mut self) {
        if let Some(mb) = &self.mailbox {
            mb.serve();
        }
        self.poll_solver();
    }

    /// Set every band's target to `x` (ramped or not).
    fn set_internal(&mut self, x: &[f64; BANDS], ramp: bool) {
        for (i, &g) in x.iter().enumerate() {
            let t = self.section(i, g);
            if t != self.bands[i].target || !ramp {
                self.bands[i].set_target(t, ramp);
            }
        }
        self.internal = *x;
    }

    /// TRU: pick up a solved result for the latest request (block start; lock-free).
    #[inline]
    fn poll_solver(&mut self) {
        if self.posted == 0 {
            return;
        }
        let Some(mb) = &self.mailbox else { return };
        if let Some(x) = mb.poll(self.posted, &mut self.seen) {
            self.posted = 0;
            self.set_internal(&x, true);
        }
    }

    fn apply(&mut self, ramp: bool) {
        let dirty = self.params.take_dirty();
        let band_mask = (1u64 << BANDS) - 1;
        if dirty & band_mask != 0 {
            match self.law {
                Law::Std => {
                    for i in 0..BANDS {
                        if dirty & (1 << i) != 0 {
                            let g = self.params.get(i as u16) as f64;
                            let t = self.section(i, g);
                            self.internal[i] = g;
                            if t != self.bands[i].target || !ramp {
                                self.bands[i].set_target(t, ramp);
                            }
                        }
                    }
                }
                Law::Tru => {
                    let faders: [f32; BANDS] = std::array::from_fn(|i| self.params.get(i as u16));
                    if faders.iter().all(|&g| g == 0.0) {
                        // exact: flat needs no solve
                        self.set_internal(&[0.0; BANDS], ramp);
                        self.posted = 0;
                    } else {
                        self.set_internal(&truq::estimate(&faders), ramp);
                        if let Some(mb) = &self.mailbox {
                            self.posted = mb.post(&faders);
                        }
                    }
                }
            }
        }
        if dirty & (1 << LEVEL) != 0 {
            let t = x32_dsp::gain::db_to_lin(self.params.get(LEVEL));
            let t = if self.params.get(LEVEL) == 0.0 {
                1.0
            } else {
                t
            };
            self.level_target = t;
            if ramp {
                self.level_step = (t - self.level) / RAMP as f32;
                self.level_left = RAMP;
            } else {
                self.level = t;
                self.level_left = 0;
            }
        }
    }

    fn run_channel(&mut self, ch: usize, x: &mut [f32], last: bool) {
        for b in self.bands.iter_mut() {
            if b.active() {
                // coefficient ramps advance once per block: on the last channel processed
                if b.left > 0 && !last {
                    let mut tmp = *b;
                    tmp.run(ch, x, true);
                    b.s[ch] = tmp.s[ch];
                } else {
                    b.run(ch, x, b.left > 0);
                }
            }
        }
        let (mut lv, mut left) = (self.level, self.level_left);
        if left == 0 && lv == 1.0 {
            return;
        }
        for v in x.iter_mut() {
            if left > 0 {
                left -= 1;
                lv = if left == 0 {
                    self.level_target
                } else {
                    lv + self.level_step
                };
            }
            *v *= lv;
        }
        if last {
            self.level = lv;
            self.level_left = left;
        }
    }
}

impl FxModel for Geq {
    fn load_defaults(&mut self) {
        self.params.load_defaults();
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        self.params.set(pos, value.clamp(-15.0, 15.0));
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.params.param(pos)
    }
    fn commit(&mut self) {
        self.apply(true);
    }
    fn reset(&mut self) {
        for b in &mut self.bands {
            b.s = [[0.0; 2]; 2];
            b.cur = b.target;
            b.left = 0;
        }
        self.level = self.level_target;
        self.level_left = 0;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.poll_solver();
        if self.channels == 1 {
            self.run_channel(0, l, true);
            return;
        }
        self.run_channel(0, l, false);
        self.run_channel(1, r, true);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.poll_solver();
        self.run_channel(0, x, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_gain(m: &mut dyn FxModel, f: f64, fs: f64) -> f64 {
        let n = 64;
        let (mut peak_in, mut peak_out) = (0.0f64, 0.0f64);
        for blk in 0..400 {
            let mut l: Vec<f32> = (0..n)
                .map(|i| {
                    (2.0 * std::f64::consts::PI * f * (blk * n + i) as f64 / fs).sin() as f32 * 0.1
                })
                .collect();
            let mut r = l.clone();
            let pin = l.iter().fold(0.0f32, |a, &x| a.max(x.abs())) as f64;
            m.process(&mut l, &mut r);
            if blk > 300 {
                peak_in = peak_in.max(pin);
                peak_out = peak_out.max(l.iter().fold(0.0f32, |a, &x| a.max(x.abs())) as f64);
            }
        }
        20.0 * (peak_out / peak_in).log10()
    }

    #[test]
    fn band_gain_at_centre_and_bit_exact_flat() {
        let fs = 48_000.0;
        let mut g = Geq::new("GEQ", fs, 2);
        // flat: bit-exact
        let mut l: Vec<f32> = (0..64).map(|i| (i as f32 * 0.37).sin()).collect();
        let want = l.clone();
        let mut r = l.clone();
        g.process(&mut l, &mut r);
        assert_eq!(l, want);
        // 1 kHz band (17) +12 dB, level -6 dB
        g.set_param(17, 12.0);
        g.set_param(LEVEL, -6.0);
        g.commit();
        assert!((g.response_db(1000.0) - 6.0).abs() < 1e-6);
        let db = sine_gain(&mut g, 1000.0, fs);
        assert!((db - 6.0).abs() < 0.1, "{db}");
        // far from the band: only the level
        assert!((g.response_db(100.0) + 6.0).abs() < 0.1);
    }

    #[test]
    fn half_processes_one_channel() {
        let mut h = Geq::new("GEQ2", 48_000.0, 1);
        h.set_param(10, -15.0);
        h.commit();
        assert_eq!(h.param(10), Some(-15.0));
        assert_eq!(h.param(32), None);
        let mut x = [0.5f32; 64];
        h.process_mono(&mut x);
        assert!(x.iter().all(|v| v.is_finite()));
    }
}
