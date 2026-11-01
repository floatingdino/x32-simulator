//! `CMB` (Stereo Combinator) and the halves of `CMB2` (Dual Combinator): a 5-band multiband
//! compressor with Spectral Balance Control. Forked from wing-simulator wing-blocks
//! `models/fx_eqdyn/combinator.rs` (`C5-CMB`, which the WING docs call the "X32 Combinator") @
//! 957b406; the split network is `x32_dsp::design::BandSplitter` (forked from the same file, LR2
//! added for the 12 dB/oct slope by X041h).
//!
//! Parameters (schema, 0-based): 0 `On`, 1 `SoloBd` OFF/Bd1..Bd5, 2 `Mix` 0..100 %, 3 `Attack`
//! 0..19 (ms), 4 `Release` 20..3000 ms (log), 5 `AutoRel`, 6 `SBC` speed 1..10, 7 `SBCOn`, 8 `XOSpc`
//! -50..+50, 9 `Slope` 12/48 dB/oct, 10 `Ratio` 1.1 .. 10, LIM, 11 `Thresh` -40..0 dB, 12 `Gain`
//! -10..+10 dB, 13..27 per band 1..5: `Thr<n>` -10..+10 dB (offset), `Gain<n>` -10..+10 dB, `Lock<n>`
//! 0/1, 28 `MeterSel` GR/PEAK/SBC. `CMB2` = the 29 positions for A, then for B (`Split(29)`).
//!
//! # Split
//! Four Linkwitz-Riley crossovers (LR8 for `Slope 48`, LR2 for `12`), all-pass compensated so the
//! five bands sum to an all-pass (**flat**, tested). Crossovers \[H]: geometric around 632 Hz,
//! `f_k = 632.5 Hz * 10^(e (k - 1.5))`, `e = 0.6 (1 + XOSpc / 100)`: at `XOSpc 0` the WING C5-CMB
//! points 79.6, 317, 1262, 5024 Hz (two octaves apart); -50 = one octave apart (224 .. 1785 Hz),
//! +50 = three (28 Hz .. 14.2 kHz) ("crossover spacing"; the X32 law is unknown).
//!
//! # Dynamics \[I] (WING C5-CMB)
//! * Per band: mean-square detector (tau 2 ms, stereo-linked: the louder channel), level + 3 dB (an
//!   RMS sine reads its peak); hard knee at `Thresh + Thr<n>`, ratio `Ratio` (LIM = 100:1); gain
//!   reduction smoothed in dB every 8 samples (attack `Attack` ms, 0 = 0.05 ms; release `Release`).
//! * `AutoRel`: release scaled by `0.2 + 0.8 min(1, GR / 12 dB)` (short for light reduction).
//! * SBC: each band's reduction is pulled 50 % towards the mean reduction of the (unlocked) bands,
//!   the deviation smoothed with `tau = 2 s / SBC`, so one loud band does not swing the tonal balance.
//! * `Lock<n>` \[H]: the band is locked out of SBC (keeps its own reduction; the WING model has a band
//!   bypass in that place, the X32 manual gives no detail).
//! * Band output `* 10^((Gain + Gain<n> - GR)/20)`, ramped per 8 samples.
//! * `Mix`: blend with the dry signal through the same all-pass (the unprocessed band sum, so the
//!   blend is phase-coherent). `SoloBd`: only that band's processed output (before the mix).
//! * `On` OFF: dry (a 10 ms crossfade); fully off passes audio bit-exact and costs nothing.

use x32_dsp::design::{BandSplitter, MAX_BANDS};
use x32_dsp::gain::db_to_lin_f64;
use x32_dsp::smooth::one_pole_coeff;

use super::{peak, HalfWords, PeakHold};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Number of bands.
pub const BANDS: usize = 5;
/// Positions per type (`CMB`) / per half (`CMB2`).
pub const NPAR: usize = 29;
/// `Ratio` values by index (LIM = 100:1).
pub const RATIOS: [f64; 14] = [
    1.1, 1.2, 1.3, 1.5, 1.7, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 7.0, 10.0, 100.0,
];
/// Control-rate block (samples).
pub const CTRL: usize = 8;
/// Centre of the crossover tree (Hz).
pub const XO_CENTRE: f64 = 632.455_532_033_675_9;
/// Detector time constant (s).
pub const DET_TAU_S: f64 = 0.002;
/// SBC strength (fraction of the deviation from the mean removed).
pub const SBC_STRENGTH: f64 = 0.5;
/// On/off crossfade (s).
pub const ONOFF_S: f64 = 0.010;

/// Positions.
pub mod pos {
    pub const ON: u16 = 0;
    pub const SOLO: u16 = 1;
    pub const MIX: u16 = 2;
    pub const ATTACK: u16 = 3;
    pub const RELEASE: u16 = 4;
    pub const AUTO_REL: u16 = 5;
    pub const SBC: u16 = 6;
    pub const SBC_ON: u16 = 7;
    pub const XO_SPC: u16 = 8;
    pub const SLOPE: u16 = 9;
    pub const RATIO: u16 = 10;
    pub const THRESH: u16 = 11;
    pub const GAIN: u16 = 12;
    /// Band `b` (0..5) threshold offset.
    pub const fn thr(b: usize) -> u16 {
        13 + 3 * b as u16
    }
    /// Band `b` gain.
    pub const fn gain(b: usize) -> u16 {
        14 + 3 * b as u16
    }
    /// Band `b` lock.
    pub const fn lock(b: usize) -> u16 {
        15 + 3 * b as u16
    }
    pub const METER_SEL: u16 = 28;
}

/// Crossover frequencies (Hz, ascending) for `XOSpc` \[H].
pub fn crossovers(xo_spc: f32) -> [f64; 4] {
    let e = 0.6 * (1.0 + xo_spc.clamp(-50.0, 50.0) as f64 / 100.0);
    [0, 1, 2, 3].map(|k| XO_CENTRE * 10f64.powf(e * (k as f64 - 1.5)))
}

/// LR order for a `Slope` value (12 -> 2, 48 -> 8; the enum index 0/1 is accepted too).
pub fn slope_order(v: f32) -> usize {
    let steep = if v >= 2.0 { v > 30.0 } else { v != 0.0 };
    if steep {
        8
    } else {
        2
    }
}

/// Ratio for a `Ratio` enum index.
pub fn ratio_of(index: f32) -> f64 {
    RATIOS[(index.max(0.0) as usize).min(RATIOS.len() - 1)]
}

#[derive(Clone, Copy, Default)]
struct Band {
    ms: [f64; 2],
    gr: f64,
    dev: f64,
    sbc_db: f64,
    gain: f64,
    step: f64,
    peak: f32,
}

/// The Combinator: stereo (`CMB`, 2 channels, linked) or a `CMB2` half (1 channel).
pub struct Combinator {
    params: ParamBank,
    fs: f64,
    channels: usize,
    split: [BandSplitter; 2],
    order: usize,
    xo: f32,
    bands: [Band; BANDS],
    det_c: f64,
    sbc_c: f64,
    att_c: f64,
    rel_ms: f64,
    ratio: f64,
    on_v: f64,
    on_target: f64,
    on_step: f64,
    phase: usize,
    gr_max: f32,
    band_peak: [PeakHold; BANDS],
    out_peak: [PeakHold; 2],
}

impl Combinator {
    /// `channels` 2 (`CMB`) or 1 (a `CMB2` half).
    pub fn new(fs: f64, channels: usize) -> Self {
        let spec = TypeSpec::by_token("CMB").expect("CMB type");
        let params = ParamBank::new(spec);
        let order = slope_order(params.get(pos::SLOPE));
        let xo = params.get(pos::XO_SPC);
        let mk = || BandSplitter::new(fs, &crossovers(xo), order);
        let mut m = Self {
            params,
            fs,
            channels: channels.clamp(1, 2),
            split: [mk(), mk()],
            order,
            xo,
            bands: [Band::default(); BANDS],
            det_c: one_pole_coeff(DET_TAU_S, fs),
            sbc_c: 0.0,
            att_c: 0.0,
            rel_ms: 500.0,
            ratio: 3.0,
            on_v: 1.0,
            on_target: 1.0,
            on_step: 1.0 / (ONOFF_S * fs),
            phase: 0,
            gr_max: 0.0,
            band_peak: [PeakHold::new(fs); BANDS],
            out_peak: [PeakHold::new(fs); 2],
        };
        m.apply();
        m.reset();
        m
    }

    /// Current per-band gain reduction (dB).
    pub fn band_gr_db(&self) -> [f32; BANDS] {
        self.bands.map(|b| b.gr as f32)
    }

    /// Current per-band SBC correction (dB, positive = less reduction).
    pub fn band_sbc_db(&self) -> [f32; BANDS] {
        self.bands.map(|b| b.sbc_db as f32)
    }

    /// Crossover frequencies in use.
    pub fn crossovers(&self) -> [f64; 4] {
        crossovers(self.xo)
    }

    /// Static gain reduction (dB, >= 0) of band `b` for a detected level (dB).
    pub fn static_gr_db(&self, b: usize, level_db: f64) -> f64 {
        let thr = (self.params.get(pos::THRESH).clamp(-40.0, 0.0)
            + self.params.get(pos::thr(b)).clamp(-10.0, 10.0)) as f64;
        (level_db - thr).max(0.0) * (1.0 - 1.0 / self.ratio)
    }

    fn band_gain_db(&self, b: usize) -> f64 {
        (self.params.get(pos::GAIN).clamp(-10.0, 10.0)
            + self.params.get(pos::gain(b)).clamp(-10.0, 10.0)) as f64
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let cfs = self.fs / CTRL as f64;
        let order = slope_order(self.params.get(pos::SLOPE));
        let xo = self.params.get(pos::XO_SPC).clamp(-50.0, 50.0);
        if order != self.order || xo != self.xo {
            let f = crossovers(xo);
            for s in &mut self.split {
                s.set(self.fs, &f, order);
                if order != self.order {
                    // different section count: stale states of the other topology
                    s.reset();
                }
            }
            self.order = order;
            self.xo = xo;
        }
        let att_ms = (self.params.get(pos::ATTACK).clamp(0.0, 19.0) as f64).max(0.05);
        self.att_c = one_pole_coeff(att_ms * 1e-3, cfs);
        self.rel_ms = self.params.get(pos::RELEASE).clamp(20.0, 3000.0) as f64;
        let speed = self.params.get(pos::SBC).clamp(1.0, 10.0) as f64;
        self.sbc_c = one_pole_coeff(2.0 / speed, cfs);
        self.ratio = ratio_of(self.params.get(pos::RATIO));
        self.on_target = self.params.on(pos::ON) as u8 as f64;
    }

    fn control(&mut self) {
        let cfs = self.fs / CTRL as f64;
        let auto = self.params.on(pos::AUTO_REL);
        let sbc_on = self.params.on(pos::SBC_ON);
        let mut target = [0.0f64; BANDS];
        let (mut sum, mut cnt) = (0.0, 0usize);
        for (b, t) in target.iter_mut().enumerate() {
            let ms = self.bands[b].ms[0].max(self.bands[b].ms[1]);
            let level = 10.0 * ms.max(1e-24).log10() + 3.0103;
            *t = self.static_gr_db(b, level);
            if !self.params.on(pos::lock(b)) {
                sum += *t;
                cnt += 1;
            }
        }
        let mean = if cnt > 0 { sum / cnt as f64 } else { 0.0 };
        let mut gr_max = 0.0f64;
        for (b, t) in target.into_iter().enumerate() {
            let locked = self.params.on(pos::lock(b));
            let gain_db = self.band_gain_db(b);
            let band = &mut self.bands[b];
            let dev = if locked { 0.0 } else { t - mean };
            band.dev = dev + self.sbc_c * (band.dev - dev);
            if band.dev.abs() < 1e-12 {
                band.dev = 0.0;
            }
            let t = if sbc_on && !locked {
                (t - SBC_STRENGTH * band.dev).max(0.0)
            } else {
                t
            };
            band.sbc_db = if sbc_on && !locked {
                SBC_STRENGTH * band.dev
            } else {
                0.0
            };
            let c = if t > band.gr {
                self.att_c
            } else {
                let rel = if auto {
                    self.rel_ms * (0.2 + 0.8 * (band.gr / 12.0).min(1.0))
                } else {
                    self.rel_ms
                };
                one_pole_coeff(rel * 1e-3, cfs)
            };
            band.gr = t + c * (band.gr - t);
            if band.gr < 1e-9 {
                band.gr = 0.0;
            }
            let g = db_to_lin_f64(gain_db - band.gr);
            band.step = (g - band.gain) / CTRL as f64;
            gr_max = gr_max.max(band.gr);
        }
        self.gr_max = gr_max as f32;
    }

    /// Fully off and staying off: pass through.
    fn bypassed(&self) -> bool {
        self.on_v == 0.0 && self.on_target == 0.0
    }

    fn run(&mut self, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let n = match &r {
            Some(r) => l.len().min(r.len()),
            None => l.len(),
        };
        if self.bypassed() {
            self.out_peak[0].block(peak(&l[..n]), n);
            if let Some(r) = r.as_deref() {
                self.out_peak[1].block(peak(&r[..n]), n);
            }
            return;
        }
        if self.on_v == 0.0 {
            // switching on from fully off: start from a clean state (masked by the fade-in)
            self.clear();
        }
        let nch = if r.is_some() { 2 } else { 1 };
        let dc = self.det_c;
        let mix = (self.params.get(pos::MIX).clamp(0.0, 100.0) / 100.0) as f64;
        let solo = self.params.index(pos::SOLO).min(BANDS);
        let mut bp = [0.0f32; BANDS];
        let mut out_pk = [0.0f32; 2];
        for i in 0..n {
            if self.phase == 0 {
                self.control();
            }
            self.phase = (self.phase + 1) % CTRL;
            if self.on_v != self.on_target {
                self.on_v = if self.on_v < self.on_target {
                    (self.on_v + self.on_step).min(self.on_target)
                } else {
                    (self.on_v - self.on_step).max(self.on_target)
                };
            }
            for b in &mut self.bands {
                b.gain += b.step;
            }
            #[allow(clippy::needless_range_loop)] // ch indexes the splitters, detectors and outputs
            for ch in 0..nch {
                let x = if ch == 0 {
                    l[i]
                } else {
                    r.as_deref().map_or(0.0, |r| r[i])
                };
                let mut bands = [0.0f32; MAX_BANDS];
                self.split[ch].split(x, &mut bands);
                let (mut wet, mut dry) = (0.0f64, 0.0f64);
                for (b, st) in self.bands.iter_mut().enumerate() {
                    let v = bands[b] as f64;
                    st.ms[ch] = v * v + dc * (st.ms[ch] - v * v);
                    dry += v;
                    let y = v * st.gain;
                    bp[b] = bp[b].max(y.abs() as f32);
                    if solo == 0 || solo == b + 1 {
                        wet += y;
                    }
                }
                let y = dry + mix * (wet - dry);
                let y = x as f64 + self.on_v * (y - x as f64);
                let y = y as f32;
                out_pk[ch] = out_pk[ch].max(y.abs());
                if ch == 0 {
                    l[i] = y;
                } else if let Some(r) = r.as_deref_mut() {
                    r[i] = y;
                }
            }
        }
        for b in &mut self.bands {
            for v in &mut b.ms {
                if *v < 1e-30 {
                    *v = 0.0;
                }
            }
        }
        for (b, p) in self.band_peak.iter_mut().enumerate() {
            p.block(bp[b], n);
            self.bands[b].peak = p.value();
        }
        for (p, &v) in self.out_peak.iter_mut().zip(&out_pk).take(nch) {
            p.block(v, n);
        }
    }

    fn clear(&mut self) {
        for s in &mut self.split {
            s.reset();
        }
        for b in 0..BANDS {
            let g = db_to_lin_f64(self.band_gain_db(b));
            self.bands[b] = Band {
                gain: g,
                ..Band::default()
            };
        }
        self.phase = 0;
        self.gr_max = 0.0;
    }

    fn words(&self, ch: usize) -> HalfWords {
        let sel = self.params.index(pos::METER_SEL);
        let m14 = core::array::from_fn(|b| {
            let st = &self.bands[b];
            match sel {
                1 => st.peak,
                2 => db_to_lin_f64(st.sbc_db) as f32,
                _ => db_to_lin_f64(-st.gr) as f32,
            }
        });
        HalfWords {
            m10: [
                db_to_lin_f64(-(self.gr_max as f64)) as f32,
                self.out_peak[ch].value(),
            ],
            m14,
        }
    }
}

impl FxModel for Combinator {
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
        self.clear();
        self.on_v = self.on_target;
        self.band_peak.iter_mut().for_each(|p| p.reset());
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
        if self.bypassed() {
            0.0
        } else {
            self.gr_max
        }
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        if self.channels == 1 {
            self.words(0).write(None, out)
        } else {
            self.words(0).write(Some(&self.words(1)), out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_encodings() {
        let spec = TypeSpec::by_token("CMB").unwrap();
        assert_eq!(spec.len(), NPAR);
        assert_eq!(spec.pos("Thr1"), Some(pos::thr(0)));
        assert_eq!(spec.pos("Lock5"), Some(pos::lock(4)));
        assert_eq!(spec.pos("MeterSel"), Some(pos::METER_SEL));
        // Slope default 48, Ratio default "3"
        assert_eq!(slope_order(spec.default(pos::SLOPE)), 8);
        assert_eq!(ratio_of(spec.default(pos::RATIO)), 3.0);
        let slope = spec.param(pos::SLOPE).unwrap();
        let v: Vec<usize> = slope.values(4).map(slope_order).collect();
        assert_eq!(v, [2, 8]);
        let ratio = spec.param(pos::RATIO).unwrap();
        let v: Vec<f64> = ratio.values(20).map(ratio_of).collect();
        assert_eq!(v, RATIOS);
    }

    #[test]
    fn crossover_law() {
        let f = crossovers(0.0);
        for (a, b) in f.iter().zip([79.6, 317.0, 1262.0, 5024.0]) {
            assert!((a / b - 1.0).abs() < 0.003, "{a} vs {b}");
        }
        let lo = crossovers(-50.0);
        assert!((lo[1] / lo[0] - 2.0).abs() < 0.01);
        let hi = crossovers(50.0);
        assert!(hi[3] < 15_000.0 && hi[0] > 25.0);
    }
}
