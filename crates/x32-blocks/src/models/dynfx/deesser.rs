//! `DES` (Stereo DeEsser) and the halves of `DES2` (Dual DeEsser): level-independent two-band
//! sibilance reduction after the SPL De-Esser. Forked from wing-simulator wing-blocks
//! `models/fx_eqdyn/deesser.rs` (`DE-S2`, same parameter set) @ 957b406.
//!
//! Parameters (schema, 0-based): `DES` 0 `Low` 0..50, 1 `High` 0..50, 2 `LowS` 0..50, 3 `HighS`
//! 0..50 (the side amounts in M/S mode), 4 `Male` FEM/MALE, 5 `MS` ST/MS. `DES2` = `LowA HighA LowB
//! HighB MaleA MaleB`, routed onto two one-channel halves ([`super::DES2_MAP`]: a half uses `Low`,
//! `High`, `Male`).
//!
//! ```text
//! per band b (LOW, HIGH):  key -> band-pass (f_b, Q 2) -> mean-square E_b     (tau 2 ms)
//!                          key ->                        mean-square E
//!   reduction_b = min(0.4 dB * amount_b, 1.5 * max(0, 10 log10(E_b / E) + 15 dB))
//!   -> attack 0.5 ms / release 40 ms (dB, every 8 samples) -> dynamic peaking cut (f_b, Q 1.4, -reduction_b)
//! ```
//!
//! * No threshold: the reduction depends on the sibilant band's share of the total energy, so the
//!   de-esser works the same at any level (SPL principle). [I] onset -15 dB, slope 1.5, 20 dB max.
//! * Band centres [I] (WING DE-S2): FEM LOW 6.5 kHz / HIGH 11 kHz, MALE LOW 5 kHz / HIGH 8.5 kHz.
//! * `ST`: both channels share the detector (louder channel) and the cut (stereo-linked); `LowS` /
//!   `HighS` are unused. `MS`: mid `(L+R)/2` uses `Low`/`High`, side `(L-R)/2` uses `LowS`/`HighS`,
//!   each with its own detector. [H] the OSC PDF calls positions 3/4 "Lo/Hi Band R"; X32-Edit's
//!   names (`LowS`, `HighS`) and the WING DE-S2 say side.
//! * An amount of 0 is an exact bypass of that band; all amounts 0 pass audio bit-exact.

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::design::peak_orfanidis;
use x32_dsp::smooth::one_pole_coeff;

use super::{arr, peak, HalfWords, PeakHold, RampSection, IDENT};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Control-rate block (samples).
pub const CTRL: usize = 8;
/// Band centres `[FEM, MALE][LOW, HIGH]` (Hz) [I].
pub const FREQS: [[f64; 2]; 2] = [[6500.0, 11_000.0], [5000.0, 8500.0]];
/// Band-to-total energy ratio (dB) at which reduction starts [I].
pub const ONSET_DB: f64 = -15.0;
/// dB of reduction per dB of ratio above the onset [I].
pub const SLOPE: f64 = 1.5;
/// Maximum reduction per amount unit (50 -> 20 dB) [I].
pub const DB_PER_UNIT: f64 = 0.4;
/// Detector mean-square time constant (s).
pub const DET_TAU_S: f64 = 0.002;
/// Reduction attack / release (s).
pub const ATTACK_S: f64 = 0.0005;
/// Reduction release (s).
pub const RELEASE_S: f64 = 0.04;
/// Q of the dynamic cut.
pub const CUT_Q: f64 = 1.4;
/// Q of the detector band-pass.
pub const DET_Q: f64 = 2.0;
const FLOOR: f64 = 1e-14;

/// Positions.
pub mod pos {
    pub const LOW: u16 = 0;
    pub const HIGH: u16 = 1;
    pub const LOW_S: u16 = 2;
    pub const HIGH_S: u16 = 3;
    pub const MALE: u16 = 4;
    pub const MS: u16 = 5;
}

/// Static reduction (dB) for a band-to-total energy ratio (dB) at amount `amount` (0..50).
pub fn static_reduction_db(amount: f32, ratio_db: f64) -> f64 {
    let cap = DB_PER_UNIT * amount.clamp(0.0, 50.0) as f64;
    ((ratio_db - ONSET_DB).max(0.0) * SLOPE).min(cap)
}

/// One detection / cut path (the stereo pair, the mid or the side), up to two channels.
#[derive(Clone, Copy, Default)]
struct Path {
    /// `[band][channel]`.
    det: [[BiquadF64; 2]; 2],
    cut: [RampSection<2>; 2],
    /// Band mean squares `[band][channel]`, broadband `[channel]`.
    eb: [[f64; 2]; 2],
    e: [f64; 2],
    red: [f64; 2],
}

impl Path {
    fn clear(&mut self) {
        for d in self.det.iter_mut().flatten() {
            d.reset();
        }
        for c in &mut self.cut {
            c.ramp_to(IDENT, 0);
            c.clear();
        }
        self.eb = [[0.0; 2]; 2];
        self.e = [0.0; 2];
        self.red = [0.0; 2];
    }

    fn idle(&self) -> bool {
        self.red == [0.0; 2] && self.cut.iter().all(|c| c.is_identity())
    }
}

/// The de-esser: stereo (`DES`, 2 channels) or a `DES2` half (1 channel).
pub struct DeEsser {
    params: ParamBank,
    fs: f64,
    channels: usize,
    /// `[0]` = stereo pair / mid / the half's channel, `[1]` = side.
    paths: [Path; 2],
    det_c: f64,
    att_c: f64,
    rel_c: f64,
    phase: usize,
    male: bool,
    ms: bool,
    out_peak: [PeakHold; 2],
}

impl DeEsser {
    /// `DES`: two channels, ST or M/S.
    pub fn stereo(fs: f64) -> Self {
        Self::build(fs, 2)
    }

    /// One `DES2` half (one channel, the `DES` positions `Low`, `High`, `Male`).
    pub fn half(fs: f64) -> Self {
        Self::build(fs, 1)
    }

    fn build(fs: f64, channels: usize) -> Self {
        let spec = TypeSpec::by_token("DES").expect("DES type");
        let cfs = fs / CTRL as f64;
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            channels,
            paths: [Path::default(); 2],
            det_c: one_pole_coeff(DET_TAU_S, fs),
            att_c: one_pole_coeff(ATTACK_S, cfs),
            rel_c: one_pole_coeff(RELEASE_S, cfs),
            phase: 0,
            male: false,
            ms: false,
            out_peak: [PeakHold::new(fs); 2],
        };
        m.apply();
        m
    }

    /// Band centres in use (LOW, HIGH).
    pub fn freqs(&self) -> [f64; 2] {
        FREQS[self.male as usize]
    }

    /// Current reductions (dB): `[path][band]` (path 1 = side, M/S mode only).
    pub fn reductions_db(&self) -> [[f32; 2]; 2] {
        self.paths.map(|p| p.red.map(|r| r as f32))
    }

    fn ms_active(&self) -> bool {
        self.channels == 2 && self.ms
    }

    fn amounts(&self, path: usize) -> [f32; 2] {
        let (a, b) = if path == 0 {
            (pos::LOW, pos::HIGH)
        } else {
            (pos::LOW_S, pos::HIGH_S)
        };
        [self.params.get(a), self.params.get(b)].map(|v| v.clamp(0.0, 50.0))
    }

    fn apply(&mut self) {
        let dirty = self.params.take_dirty();
        let male = self.params.on(pos::MALE);
        let ms = self.params.on(pos::MS);
        if dirty & (1 << pos::MS) != 0 && ms != self.ms && self.channels == 2 {
            // topology change: start the new one from a clean state
            for p in &mut self.paths {
                p.clear();
            }
        }
        self.ms = ms;
        if male != self.male || dirty & (1 << pos::MALE) != 0 {
            self.male = male;
            let f = self.freqs();
            for p in &mut self.paths {
                for (b, &fb) in f.iter().enumerate() {
                    let c = Coeffs::bandpass(self.fs, fb, DET_Q);
                    for d in &mut p.det[b] {
                        d.set_coeffs(c);
                    }
                }
            }
        }
    }

    fn control(&mut self) {
        let f = self.freqs();
        let npaths = if self.ms_active() { 2 } else { 1 };
        let linked = !self.ms_active() && self.channels == 2;
        for pi in 0..npaths {
            let amt = self.amounts(pi);
            let (att_c, rel_c, fs) = (self.att_c, self.rel_c, self.fs);
            let p = &mut self.paths[pi];
            for b in 0..2 {
                let target = if amt[b] <= 0.0 {
                    0.0
                } else {
                    let k = if linked && p.eb[b][1] > p.eb[b][0] {
                        1
                    } else {
                        0
                    };
                    let (eb, e) = (p.eb[b][k], p.e[k]);
                    if e < FLOOR * 10.0 {
                        0.0
                    } else {
                        let ratio = 10.0 * (eb.max(FLOOR) / e.max(FLOOR)).log10();
                        static_reduction_db(amt[b], ratio)
                    }
                };
                let c = if target > p.red[b] { att_c } else { rel_c };
                p.red[b] = target + c * (p.red[b] - target);
                if p.red[b] < 1e-4 && target == 0.0 {
                    p.red[b] = 0.0;
                }
                let sec = if p.red[b] <= 1e-4 {
                    IDENT
                } else {
                    arr(peak_orfanidis(fs, f[b], CUT_Q, -p.red[b]))
                };
                p.cut[b].ramp_to(sec, CTRL as u32);
            }
        }
    }

    fn all_off(&self) -> bool {
        let silent = |p: usize| self.amounts(p) == [0.0; 2];
        silent(0) && (!self.ms_active() || silent(1)) && self.paths.iter().all(|p| p.idle())
    }

    #[inline]
    fn detect(p: &mut Path, ch: usize, x: f64, dc: f64) {
        p.e[ch] = x * x + dc * (p.e[ch] - x * x);
        for b in 0..2 {
            let d = p.det[b][ch].process_f64(x);
            p.eb[b][ch] = d * d + dc * (p.eb[b][ch] - d * d);
        }
    }

    #[inline]
    fn cut(p: &mut Path, ch: usize, mut y: f64) -> f64 {
        for c in &mut p.cut {
            if !c.is_identity() {
                y = c.run(ch, y);
            }
        }
        y
    }

    fn run(&mut self, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let n = match &r {
            Some(r) => l.len().min(r.len()),
            None => l.len(),
        };
        if self.all_off() {
            self.phase = 0;
            self.meter(l, r.as_deref());
            return;
        }
        let dc = self.det_c;
        let ms = self.ms_active();
        for i in 0..n {
            if self.phase == 0 {
                self.control();
            }
            self.phase = (self.phase + 1) % CTRL;
            for p in &mut self.paths {
                for c in &mut p.cut {
                    c.tick();
                }
            }
            match r.as_deref_mut() {
                None => {
                    let p = &mut self.paths[0];
                    let x = l[i] as f64;
                    Self::detect(p, 0, x, dc);
                    l[i] = Self::cut(p, 0, x) as f32;
                }
                Some(r) if !ms => {
                    let p = &mut self.paths[0];
                    let (xl, xr) = (l[i] as f64, r[i] as f64);
                    Self::detect(p, 0, xl, dc);
                    Self::detect(p, 1, xr, dc);
                    l[i] = Self::cut(p, 0, xl) as f32;
                    r[i] = Self::cut(p, 1, xr) as f32;
                }
                Some(r) => {
                    let (xl, xr) = (l[i] as f64, r[i] as f64);
                    let xs = [(xl + xr) * 0.5, (xl - xr) * 0.5];
                    let mut ys = xs;
                    for (k, p) in self.paths.iter_mut().enumerate() {
                        Self::detect(p, 0, xs[k], dc);
                        ys[k] = Self::cut(p, 0, xs[k]);
                    }
                    l[i] = (ys[0] + ys[1]) as f32;
                    r[i] = (ys[0] - ys[1]) as f32;
                }
            }
        }
        for p in &mut self.paths {
            for d in p.det.iter_mut().flatten() {
                d.flush_denormals();
            }
            for c in &mut p.cut {
                c.flush();
            }
            for v in p.eb.iter_mut().flatten().chain(p.e.iter_mut()) {
                if *v < 1e-30 {
                    *v = 0.0;
                }
            }
        }
        self.meter(l, r.as_deref());
    }

    fn meter(&mut self, l: &[f32], r: Option<&[f32]>) {
        self.out_peak[0].block(peak(l), l.len());
        if let Some(r) = r {
            self.out_peak[1].block(peak(r), r.len());
        }
    }

    fn words(&self, path: usize) -> HalfWords {
        let red = self.paths[path].red;
        HalfWords {
            m10: red.map(|r| x32_dsp::gain::db_to_lin_f64(-r) as f32),
            m14: [0.0; 5],
        }
    }
}

impl FxModel for DeEsser {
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
        self.apply();
    }
    fn reset(&mut self) {
        self.apply();
        for p in &mut self.paths {
            p.clear();
        }
        self.phase = 0;
        self.out_peak.iter_mut().for_each(|p| p.reset());
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.channels == 1 {
            self.run(l, None);
        } else {
            self.run(l, Some(r));
        }
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        if self.channels == 1 {
            self.run(x, None);
        } else {
            let mut r = [0.0f32; 64];
            for c in x.chunks_mut(64) {
                let r = &mut r[..c.len()];
                r.copy_from_slice(c);
                self.run(c, Some(r));
            }
        }
    }
    fn gain_reduction_db(&self) -> f32 {
        self.paths
            .iter()
            .flat_map(|p| p.red)
            .fold(0.0f64, f64::max) as f32
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        let a = self.words(0);
        if self.channels == 1 {
            return a.write(None, out);
        }
        let b = if self.ms_active() { self.words(1) } else { a };
        a.write(Some(&b), out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_law() {
        assert_eq!(static_reduction_db(50.0, -20.0), 0.0);
        assert!((static_reduction_db(50.0, -5.0) - 15.0).abs() < 1e-9);
        assert!((static_reduction_db(10.0, 0.0) - 4.0).abs() < 1e-9);
        assert_eq!(static_reduction_db(0.0, 0.0), 0.0);
    }

    #[test]
    fn defaults_are_bit_exact() {
        let mut d = DeEsser::stereo(48_000.0);
        let mut l: Vec<f32> = (0..64).map(|i| (i as f32 * 0.9).sin()).collect();
        let mut r = l.clone();
        let want = l.clone();
        d.process(&mut l, &mut r);
        assert_eq!(l, want);
        assert_eq!(r, want);
    }
}
