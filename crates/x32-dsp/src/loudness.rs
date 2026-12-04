//! Loudness and programme meters: ITU-R BS.1770-4 / EBU R128 loudness (momentary, short-term, integrated,
//! loudness range), BS.1770 true peak, and stereo phase correlation. All RT-safe: allocation only in `new`.
//!
//! K-weighting and the gating rules are forked from wing-simulator `apps/wing-render/src/loudness.rs` @
//! 957b406 (offline, `Vec`-growing); this version keeps fixed-size state so it can run on the audio thread
//! (X056 main-bus meters, X039, X050 render reports, X062 fidelity checks):
//!
//! - K-weighting: the two BS.1770 biquads (high shelf ~+4 dB above 1.5 kHz, then the RLB high-pass at 38 Hz),
//!   coefficients derived for any `fs` from the analogue prototypes (libebur128's formulation; at 48 kHz they
//!   equal the tabulated BS.1770 coefficients to ~1e-8). f64 state.
//! - Mean square per 100 ms sub-block summed over channels with per-channel weights (1.0 for L/R/C, 1.41 for
//!   surrounds, 0 for LFE). Momentary = last 4 sub-blocks (400 ms), short-term = last 30 (3 s).
//! - Integrated: 400 ms blocks with 75 % overlap, absolute gate -70 LUFS, relative gate -10 LU. Blocks are
//!   accumulated in a fixed histogram of 0.01 LU bins (-70..+10 LUFS) holding the count and the *exact*
//!   energy sum per bin, so the result equals the list-based computation except for blocks within 0.01 LU
//!   of the relative gate.
//! - Loudness range (EBU Tech 3342): short-term values every 100 ms, absolute gate -70, relative gate -20 LU,
//!   10th..95th percentile, from a count histogram (0.01 LU resolution).
//! - [`TruePeakMeter`]: 4x polyphase windowed-sinc interpolation (BS.1770-4 Annex 2 method; 128 taps, Kaiser
//!   beta 7, cut-off at the input Nyquist: within -0.4..+0.2 dB of the true peak for sines up to 18 kHz at
//!   48 kHz, EBU Tech 3341 tolerance), peak of `|x|` over all phases.
//! - [`CorrelationMeter`]: `E[LR] / sqrt(E[L^2] E[R^2])` with one-pole averaging (-1..+1).
//!
//! `integrated_lufs` / `loudness_range` scan the histogram (8000 bins): call them at control rate.

use crate::biquad::{BiquadF64, Coeffs};

/// Absolute gate (LUFS).
pub const ABS_GATE: f64 = -70.0;
const HIST_MIN: f64 = -70.0;
const HIST_MAX: f64 = 10.0;
const HIST_RES: f64 = 0.01;
const HIST_BINS: usize = ((HIST_MAX - HIST_MIN) / HIST_RES) as usize;
const SHORT_SUBS: usize = 30;

#[inline]
fn lufs(energy: f64) -> f64 {
    -0.691 + 10.0 * energy.log10()
}

#[inline]
fn energy_of(l: f64) -> f64 {
    10f64.powf((l + 0.691) / 10.0)
}

/// K-weighting filter pair (shelf, RLB high-pass) for `fs`.
pub fn k_weighting(fs: f64) -> [Coeffs; 2] {
    use core::f64::consts::PI;
    let f0 = 1_681.974_450_955_533;
    let g = 3.999_843_853_973_347;
    let q = 0.707_175_236_955_419_6;
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Coeffs {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    };
    let f0 = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Coeffs {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    };
    [shelf, hp]
}

fn bin_of(l: f64) -> usize {
    (((l - HIST_MIN) / HIST_RES) as isize).clamp(0, HIST_BINS as isize - 1) as usize
}

fn bin_lufs(i: usize) -> f64 {
    HIST_MIN + (i as f64 + 0.5) * HIST_RES
}

/// Streaming BS.1770-4 loudness meter for up to `channels` channels.
pub struct LoudnessMeter {
    filters: Vec<[BiquadF64; 2]>,
    weights: Vec<f64>,
    sub_len: usize,
    sub_fill: usize,
    sub_energy: f64,
    /// Ring of the last 30 sub-block energies.
    subs: [f64; SHORT_SUBS],
    sub_pos: usize,
    sub_count: u64,
    /// Integrated: per-bin block count and exact energy sum.
    hist_n: Vec<u32>,
    hist_e: Vec<f64>,
    /// LRA: per-bin short-term count.
    st_n: Vec<u32>,
    m_max: f64,
    s_max: f64,
}

impl LoudnessMeter {
    /// `channels` with weight 1.0 each (mono / stereo / LCR).
    pub fn new(channels: usize, fs: f64) -> Self {
        Self::with_weights(&vec![1.0; channels.max(1)], fs)
    }

    /// Explicit per-channel weights (BS.1770: 1.0 front, 1.41 surround, 0 LFE).
    pub fn with_weights(weights: &[f64], fs: f64) -> Self {
        let k = k_weighting(fs);
        Self {
            filters: vec![[BiquadF64::new(k[0]), BiquadF64::new(k[1])]; weights.len()],
            weights: weights.to_vec(),
            sub_len: ((fs / 10.0).round() as usize).max(1),
            sub_fill: 0,
            sub_energy: 0.0,
            subs: [0.0; SHORT_SUBS],
            sub_pos: 0,
            sub_count: 0,
            hist_n: vec![0; HIST_BINS],
            hist_e: vec![0.0; HIST_BINS],
            st_n: vec![0; HIST_BINS],
            m_max: f64::NEG_INFINITY,
            s_max: f64::NEG_INFINITY,
        }
    }

    pub fn channels(&self) -> usize {
        self.weights.len()
    }

    pub fn reset(&mut self) {
        for f in &mut self.filters {
            f[0].reset();
            f[1].reset();
        }
        self.sub_fill = 0;
        self.sub_energy = 0.0;
        self.subs = [0.0; SHORT_SUBS];
        self.sub_pos = 0;
        self.sub_count = 0;
        self.hist_n.iter_mut().for_each(|x| *x = 0);
        self.hist_e.iter_mut().for_each(|x| *x = 0.0);
        self.st_n.iter_mut().for_each(|x| *x = 0);
        self.m_max = f64::NEG_INFINITY;
        self.s_max = f64::NEG_INFINITY;
    }

    /// Feed one frame (one sample per channel).
    #[inline]
    pub fn push_frame(&mut self, frame: &[f32]) {
        for ((x, f), w) in frame.iter().zip(self.filters.iter_mut()).zip(&self.weights) {
            let s = f[0].process_f64(*x as f64);
            let y = f[1].process_f64(s);
            self.sub_energy += w * y * y;
        }
        self.sub_fill += 1;
        if self.sub_fill == self.sub_len {
            self.end_sub();
        }
    }

    /// Feed interleaved frames.
    pub fn push_interleaved(&mut self, data: &[f32]) {
        let c = self.channels();
        for frame in data.chunks_exact(c) {
            self.push_frame(frame);
        }
    }

    /// Feed planar channel buffers of equal length.
    pub fn push_planar(&mut self, chans: &[&[f32]]) {
        let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
        let c = chans.len().min(self.channels());
        let mut frame = [0.0f32; 16];
        for i in 0..n {
            for (k, ch) in chans.iter().take(c.min(16)).enumerate() {
                frame[k] = ch[i];
            }
            self.push_frame(&frame[..c.min(16)]);
        }
    }

    fn mean_last(&self, k: usize) -> f64 {
        let mut s = 0.0;
        for j in 0..k {
            s += self.subs[(self.sub_pos + SHORT_SUBS - 1 - j) % SHORT_SUBS];
        }
        s / k as f64
    }

    fn end_sub(&mut self) {
        self.subs[self.sub_pos] = self.sub_energy / self.sub_len as f64;
        self.sub_pos = (self.sub_pos + 1) % SHORT_SUBS;
        self.sub_count += 1;
        self.sub_fill = 0;
        self.sub_energy = 0.0;
        if self.sub_count >= 4 {
            let e = self.mean_last(4);
            let l = lufs(e);
            self.m_max = self.m_max.max(l);
            if l > ABS_GATE {
                let b = bin_of(l);
                self.hist_n[b] += 1;
                self.hist_e[b] += e;
            }
        }
        if self.sub_count >= SHORT_SUBS as u64 {
            let l = lufs(self.mean_last(SHORT_SUBS));
            self.s_max = self.s_max.max(l);
            if l > ABS_GATE {
                self.st_n[bin_of(l)] += 1;
            }
        }
    }

    /// Momentary loudness (last 400 ms), LUFS; `-inf` until 400 ms have been measured.
    pub fn momentary(&self) -> f64 {
        if self.sub_count < 4 {
            return f64::NEG_INFINITY;
        }
        lufs(self.mean_last(4))
    }

    /// Short-term loudness (last 3 s), LUFS; `-inf` until 3 s have been measured.
    pub fn short_term(&self) -> f64 {
        if self.sub_count < SHORT_SUBS as u64 {
            return f64::NEG_INFINITY;
        }
        lufs(self.mean_last(SHORT_SUBS))
    }

    pub fn momentary_max(&self) -> f64 {
        self.m_max
    }

    pub fn short_term_max(&self) -> f64 {
        self.s_max
    }

    /// Integrated loudness (LUFS); `None` when no 400 ms block passes the gates.
    pub fn integrated_lufs(&self) -> Option<f64> {
        let (n, e) = self
            .hist_n
            .iter()
            .zip(&self.hist_e)
            .fold((0u64, 0.0f64), |(n, s), (&c, &e)| (n + c as u64, s + e));
        if n == 0 {
            return None;
        }
        let rel = lufs(e / n as f64) - 10.0;
        let start = bin_of(rel);
        // bins wholly above the relative gate, plus the gate bin's blocks if its centre is above the gate
        let first = if bin_lufs(start) > rel {
            start
        } else {
            start + 1
        };
        let (mut gn, mut ge) = (0u64, 0.0f64);
        for i in first..HIST_BINS {
            gn += self.hist_n[i] as u64;
            ge += self.hist_e[i];
        }
        if gn == 0 {
            return None;
        }
        Some(lufs(ge / gn as f64))
    }

    /// Loudness range (LU, EBU Tech 3342); `None` with fewer than two gated short-term values.
    pub fn loudness_range(&self) -> Option<f64> {
        let (mut n, mut e) = (0u64, 0.0f64);
        for (i, &c) in self.st_n.iter().enumerate() {
            n += c as u64;
            e += c as f64 * energy_of(bin_lufs(i));
        }
        if n < 2 {
            return None;
        }
        let rel = lufs(e / n as f64) - 20.0;
        let first = bin_of(rel);
        let gated: u64 = self.st_n[first..].iter().map(|&c| c as u64).sum();
        if gated < 2 {
            return None;
        }
        let pct = |p: f64| {
            let target = ((gated - 1) as f64 * p).round() as u64;
            let mut acc = 0u64;
            for (i, &n) in self.st_n.iter().enumerate().take(HIST_BINS).skip(first) {
                acc += n as u64;
                if acc > target {
                    return bin_lufs(i);
                }
            }
            bin_lufs(HIST_BINS - 1)
        };
        Some(pct(0.95) - pct(0.10))
    }
}

/// Oversampling factor of [`TruePeakMeter`].
pub const TP_FACTOR: usize = 4;
const TP_TAPS_PER_PHASE: usize = 32;

/// BS.1770-4 Annex 2 style true-peak meter (4x polyphase interpolation, max `|x|`).
pub struct TruePeakMeter {
    /// `[phase][tap]`.
    h: [[f32; TP_TAPS_PER_PHASE]; TP_FACTOR],
    /// Per channel: doubled ring of the last inputs (contiguous window reads).
    hist: Vec<[f32; 2 * TP_TAPS_PER_PHASE]>,
    pos: usize,
    peak: f32,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..50 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < 1e-17 * sum {
            break;
        }
    }
    sum
}

impl TruePeakMeter {
    pub fn new(channels: usize) -> Self {
        let n = TP_FACTOR * TP_TAPS_PER_PHASE;
        let beta = 7.0;
        let fc = 0.5 / TP_FACTOR as f64; // cycles per oversampled sample (input Nyquist)
        let mid = (n - 1) as f64 / 2.0;
        let mut proto = vec![0.0f64; n];
        for (i, p) in proto.iter_mut().enumerate() {
            let t = i as f64 - mid;
            let sinc = if t == 0.0 {
                2.0 * fc
            } else {
                (2.0 * core::f64::consts::PI * fc * t).sin() / (core::f64::consts::PI * t)
            };
            let r = t / (mid + 1.0);
            let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(beta);
            *p = sinc * w;
        }
        let mut h = [[0.0f32; TP_TAPS_PER_PHASE]; TP_FACTOR];
        for (p, row) in h.iter_mut().enumerate() {
            // normalise every phase to unity DC gain (flat interpolation of constants)
            let s: f64 = (0..TP_TAPS_PER_PHASE)
                .map(|k| proto[k * TP_FACTOR + p])
                .sum();
            for (k, v) in row.iter_mut().enumerate() {
                *v = (proto[k * TP_FACTOR + p] / s) as f32;
            }
        }
        Self {
            h,
            hist: vec![[0.0; 2 * TP_TAPS_PER_PHASE]; channels.max(1)],
            pos: 0,
            peak: 0.0,
        }
    }

    /// Group delay of the interpolator in input samples.
    pub fn latency(&self) -> f64 {
        ((TP_FACTOR * TP_TAPS_PER_PHASE - 1) as f64 / 2.0) / TP_FACTOR as f64
    }

    pub fn reset(&mut self) {
        self.hist
            .iter_mut()
            .for_each(|h| *h = [0.0; 2 * TP_TAPS_PER_PHASE]);
        self.peak = 0.0;
    }

    /// Clear the held peak only.
    pub fn reset_peak(&mut self) {
        self.peak = 0.0;
    }

    /// Feed one frame; returns the frame's true peak (linear).
    #[inline]
    pub fn push_frame(&mut self, frame: &[f32]) -> f32 {
        let n = TP_TAPS_PER_PHASE;
        self.pos = if self.pos == 0 { n - 1 } else { self.pos - 1 };
        let mut m = 0.0f32;
        for (x, hist) in frame.iter().zip(self.hist.iter_mut()) {
            hist[self.pos] = *x;
            hist[self.pos + n] = *x;
            let win = &hist[self.pos..self.pos + n];
            for ph in &self.h {
                let mut acc = 0.0f32;
                for k in 0..n {
                    acc += ph[k] * win[k];
                }
                m = m.max(acc.abs());
            }
        }
        self.peak = self.peak.max(m);
        m
    }

    /// Feed planar channel buffers of equal length (up to 16 channels).
    pub fn push_planar(&mut self, chans: &[&[f32]]) -> f32 {
        let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
        let c = chans.len().min(self.hist.len()).min(16);
        let mut frame = [0.0f32; 16];
        let mut m = 0.0f32;
        for i in 0..n {
            for (k, ch) in chans.iter().take(c).enumerate() {
                frame[k] = ch[i];
            }
            m = m.max(self.push_frame(&frame[..c]));
        }
        m
    }

    /// Held true peak (linear) since construction / [`TruePeakMeter::reset_peak`].
    pub fn peak(&self) -> f32 {
        self.peak
    }

    /// Held true peak in dBTP.
    pub fn peak_dbtp(&self) -> f64 {
        20.0 * (self.peak as f64).log10()
    }
}

/// Stereo phase-correlation meter with one-pole averaging.
#[derive(Clone, Copy, Debug)]
pub struct CorrelationMeter {
    lr: f64,
    ll: f64,
    rr: f64,
    a: f64,
}

impl CorrelationMeter {
    /// `tau_s`: averaging time constant (typ. 0.1..0.3 s).
    pub fn new(tau_s: f64, fs: f64) -> Self {
        Self {
            lr: 0.0,
            ll: 0.0,
            rr: 0.0,
            a: 1.0 - crate::smooth::one_pole_coeff(tau_s, fs),
        }
    }

    pub fn reset(&mut self) {
        self.lr = 0.0;
        self.ll = 0.0;
        self.rr = 0.0;
    }

    #[inline]
    pub fn push(&mut self, l: f32, r: f32) {
        let (l, r) = (l as f64, r as f64);
        self.lr += self.a * (l * r - self.lr);
        self.ll += self.a * (l * l - self.ll);
        self.rr += self.a * (r * r - self.rr);
    }

    pub fn push_block(&mut self, l: &[f32], r: &[f32]) {
        for (a, b) in l.iter().zip(r) {
            self.push(*a, *b);
        }
    }

    /// Correlation -1..+1 (0 for silence).
    pub fn value(&self) -> f64 {
        let d = (self.ll * self.rr).sqrt();
        if d < 1e-20 {
            0.0
        } else {
            (self.lr / d).clamp(-1.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f64::consts::PI;

    fn sine(fs: f64, secs: f64, f: f64, dbfs: f64, ch: usize) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        let n = (fs * secs) as usize;
        (0..n * ch)
            .map(|i| {
                let t = (i / ch) as f64 / fs;
                (a * (2.0 * PI * f * t).sin()) as f32
            })
            .collect()
    }

    #[test]
    fn coefficients_match_bs1770_table_at_48k() {
        let [s, h] = k_weighting(48_000.0);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-7;
        assert!(close(s.b0, 1.535_124_859_586_97));
        assert!(close(s.b1, -2.691_696_189_406_38));
        assert!(close(s.b2, 1.198_392_810_852_85));
        assert!(close(s.a1, -1.690_659_293_182_41));
        assert!(close(s.a2, 0.732_480_774_215_85));
        assert!(close(h.a1, -1.990_047_454_833_98));
        assert!(close(h.a2, 0.990_072_250_366_21));
    }

    #[test]
    fn ebu_3341_integrated_and_gating() {
        for fs in [44_100.0, 48_000.0] {
            // Case 1: stereo 1 kHz at -23 dBFS for 20 s -> -23.0 LUFS (M, S, I)
            let mut m = LoudnessMeter::new(2, fs);
            m.push_interleaved(&sine(fs, 20.0, 1000.0, -23.0, 2));
            let l = m.integrated_lufs().unwrap();
            assert!((l + 23.0).abs() < 0.1, "{fs}: {l}");
            assert!((m.momentary() + 23.0).abs() < 0.1);
            assert!((m.short_term() + 23.0).abs() < 0.1);
            assert!((m.momentary_max() + 23.0).abs() < 0.1);
            // Case 3: -36 / -23 / -36 dBFS (10 s / 60 s / 10 s) -> -23.0 (relative gate)
            let mut m = LoudnessMeter::new(2, fs);
            m.push_interleaved(&sine(fs, 10.0, 1000.0, -36.0, 2));
            m.push_interleaved(&sine(fs, 60.0, 1000.0, -23.0, 2));
            m.push_interleaved(&sine(fs, 10.0, 1000.0, -36.0, 2));
            let l = m.integrated_lufs().unwrap();
            assert!((l + 23.0).abs() < 0.1, "{fs}: {l}");
            // Case 5-like: silence around the tone is gated out (absolute gate)
            let mut m = LoudnessMeter::new(2, fs);
            m.push_interleaved(&vec![0.0; fs as usize * 20]);
            m.push_interleaved(&sine(fs, 20.0, 1000.0, -23.0, 2));
            m.push_interleaved(&vec![0.0; fs as usize * 20]);
            let l = m.integrated_lufs().unwrap();
            assert!((l + 23.0).abs() < 0.1, "{fs}: {l}");
        }
        // mono: one channel at 0 dBFS -> -3.01 LUFS
        let mut m = LoudnessMeter::new(1, 48_000.0);
        m.push_interleaved(&sine(48_000.0, 5.0, 1000.0, 0.0, 1));
        let l = m.integrated_lufs().unwrap();
        assert!((l + 3.01).abs() < 0.1, "{l}");
        // silence / too short
        let mut m = LoudnessMeter::new(2, 48_000.0);
        m.push_interleaved(&[0.0; 96_000]);
        assert_eq!(m.integrated_lufs(), None);
        assert_eq!(m.loudness_range(), None);
        m.reset();
        assert!(m.momentary().is_infinite());
    }

    #[test]
    fn loudness_range_ebu_3342() {
        // Tech 3342 case 1: 20 s at -20 dBFS then 20 s at -30 dBFS (stereo 1 kHz) -> LRA 10 LU (+-1)
        let fs = 48_000.0;
        let mut m = LoudnessMeter::new(2, fs);
        m.push_interleaved(&sine(fs, 20.0, 1000.0, -20.0, 2));
        m.push_interleaved(&sine(fs, 20.0, 1000.0, -30.0, 2));
        let lra = m.loudness_range().unwrap();
        assert!((lra - 10.0).abs() < 1.0, "{lra}");
        // case 2: -20 / -15 -> 5 LU
        let mut m = LoudnessMeter::new(2, fs);
        m.push_interleaved(&sine(fs, 20.0, 1000.0, -20.0, 2));
        m.push_interleaved(&sine(fs, 20.0, 1000.0, -15.0, 2));
        let lra = m.loudness_range().unwrap();
        assert!((lra - 5.0).abs() < 1.0, "{lra}");
    }

    #[test]
    fn planar_matches_interleaved() {
        let fs = 48_000.0;
        let x = sine(fs, 1.0, 500.0, -10.0, 2);
        let l: Vec<f32> = x.iter().step_by(2).cloned().collect();
        let r: Vec<f32> = x.iter().skip(1).step_by(2).cloned().collect();
        let mut a = LoudnessMeter::new(2, fs);
        let mut b = LoudnessMeter::new(2, fs);
        a.push_interleaved(&x);
        b.push_planar(&[&l, &r]);
        assert_eq!(a.momentary(), b.momentary());
        let mut w = LoudnessMeter::with_weights(&[1.0, 0.0], fs);
        w.push_planar(&[&l, &r]);
        // half the energy: -3.01 LU
        assert!((a.momentary() - w.momentary() - 3.01).abs() < 0.02);
    }

    #[test]
    fn true_peak_within_ebu_tolerance() {
        let fs = 48_000.0;
        // fs/4 sine at 45 deg: sample peak -3.01 dB, true peak 0 dB
        let mut tp = TruePeakMeter::new(1);
        for i in 0..4800 {
            let x = (PI / 2.0 * i as f64 + PI / 4.0).sin() as f32;
            tp.push_frame(&[x]);
            if i == 128 {
                tp.reset_peak(); // skip the start-up transient (step from silence)
            }
        }
        assert!(tp.peak_dbtp().abs() < 0.2, "{}", tp.peak_dbtp());
        // sines up to 18 kHz at various phases: reading within -0.4..+0.2 dB of 0 dBTP (EBU Tech 3341)
        for f in [997.0, 5_000.0, 11_025.0, 15_000.0, 18_000.0] {
            for ph in 0..8 {
                let mut tp = TruePeakMeter::new(2);
                let p = ph as f64 * PI / 8.0;
                for i in 0..4800 {
                    let x = (2.0 * PI * f * i as f64 / fs + p).sin() as f32;
                    tp.push_frame(&[x, 0.5 * x]);
                    if i == 128 {
                        tp.reset_peak();
                    }
                }
                let d = tp.peak_dbtp();
                assert!((-0.4..=0.2).contains(&d), "{f} Hz ph {ph}: {d}");
            }
        }
        let mut tp = TruePeakMeter::new(2);
        let l = vec![0.5f32; 256];
        let r = vec![-0.25f32; 256];
        tp.push_planar(&[&l, &r]);
        tp.reset_peak();
        assert!((tp.push_planar(&[&l[..64], &r[..64]]) - 0.5).abs() < 1e-4);
        assert!((tp.peak() - 0.5).abs() < 1e-4);
        assert!(tp.latency() > 15.0 && tp.latency() < 16.0);
        tp.reset_peak();
        assert_eq!(tp.peak(), 0.0);
        tp.reset();
    }

    #[test]
    fn correlation() {
        let fs = 48_000.0;
        let mut c = CorrelationMeter::new(0.1, fs);
        assert_eq!(c.value(), 0.0);
        let x = sine(fs, 1.0, 440.0, -6.0, 1);
        c.push_block(&x, &x);
        assert!((c.value() - 1.0).abs() < 1e-6);
        c.reset();
        let neg: Vec<f32> = x.iter().map(|v| -v).collect();
        c.push_block(&x, &neg);
        assert!((c.value() + 1.0).abs() < 1e-6);
        // quadrature: ~0
        c.reset();
        for i in 0..48_000 {
            let t = 2.0 * PI * 440.0 * i as f64 / fs;
            c.push(t.sin() as f32, t.cos() as f32);
        }
        assert!(c.value().abs() < 0.05, "{}", c.value());
    }
}
