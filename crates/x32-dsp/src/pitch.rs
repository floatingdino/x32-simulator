//! Low-latency time-domain pitch shifter: two read heads on a delay line with correlated splice points.
//!
//! Forked from wing-simulator wing-blocks `models/fx_pitch.rs` (`ShiftCfg`, `Shifter`, `search_jump`,
//! `grain_step`, `ratio`) @ 957b406. The Wing pitch *models* (PITCH, D-PITCH, DOUBLE, PCORR, SUB) stay in
//! X041f; this is only the shared voice engine.
//!
//! A head whose delay changes by `1 - ratio` per sample reads the input at `ratio` x speed, which gives the
//! exact shifted frequency between splices. When the head is about to leave its window `[lo, lo + win]` it
//! *splices*: a second head starts one jump `J` away and the two are cross-faded (raised cosine). `J` is
//! chosen by normalised cross-correlation of the signal at the two positions ([`search_jump`]: coarse search,
//! full-resolution refinement, parabolic peak), so for periodic material the new head lands a whole number of
//! periods away and the splice is phase-coherent (no comb, no pitch error). Algorithm: classic dual-head
//! delay-line shifter with correlated splice points (Lent 1989 / SOLA-style), own implementation.
//!
//! Usage per sample: `line.push(x)`, then [`GrainVoice::tick`] (which calls [`grain_step`] and reads).
//! Wet latency is between `lo` and `lo + win` (window position depends on the shift direction).
//! RT-safe: the only allocation is the caller's line: a [`crate::delay::DelayLine`], or any [`LineRead`] such as a
//! [`crate::delay::RingView`] on arena memory (X041f: the PIT / PIT2 lines live in the FX slot arena).

use crate::delay::LineRead;
use core::f64::consts::PI;

/// Pitch ratio for semitones + cents (both rounded to integers, as console parameters are).
pub fn ratio(semi: f32, cent: f32) -> f64 {
    2f64.powf((semi.round() as f64 + cent.round() as f64 / 100.0) / 12.0)
}

/// Shifter geometry in samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShiftCfg {
    /// Splice cross-fade length.
    pub fade: u32,
    /// Allowed jump range.
    pub jmin: f64,
    pub jmax: f64,
    /// Head window: delays stay within `[lo, lo + win]`.
    pub win: f64,
    /// Correlation segment length.
    pub seg: usize,
}

impl ShiftCfg {
    pub fn new(
        fs: f64,
        fade_ms: f64,
        jmin_ms: f64,
        jmax_ms: f64,
        seg_ms: f64,
        ratio_max: f64,
    ) -> Self {
        let s = fs * 1e-3;
        let fade = (fade_ms * s).round().max(1.0) as u32;
        let jmax = jmax_ms * s;
        Self {
            fade,
            jmin: jmin_ms * s,
            jmax,
            win: jmax + fade as f64 * (ratio_max - 1.0).abs() + 4.0,
            seg: (seg_ms * s).round().max(8.0) as usize,
        }
    }

    /// Harmonizer default (Wing PITCH/D-PITCH): 6 ms splice fade, jumps 12..24 ms (periods down to ~83 Hz),
    /// 8 ms correlation segment, ratios up to +1 octave + 50 cents.
    pub fn harmonizer(fs: f64) -> Self {
        Self::new(fs, 6.0, 12.0, 24.0, 8.0, 2.059_463_094_359_295)
    }

    /// Delay-line headroom needed beyond the base delay (window + correlation segment + interpolation).
    pub fn span(&self) -> usize {
        (self.win + self.seg as f64 + 8.0).ceil() as usize
    }
}

/// Two read heads with a splice cross-fade (the active head fades in, the other out).
#[derive(Clone, Copy, Debug, Default)]
pub struct Shifter {
    d: [f64; 2],
    act: usize,
    left: u32,
    len: u32,
}

impl Shifter {
    pub fn reset(&mut self, d: f64) {
        self.d = [d; 2];
        self.act = 0;
        self.left = 0;
        self.len = 0;
    }

    /// Delay (samples) of the active head.
    #[inline]
    pub fn delay(&self) -> f64 {
        self.d[self.act]
    }

    #[inline]
    pub fn fading(&self) -> bool {
        self.left > 0
    }

    /// Start a new head at delay `d`, cross-faded over `len` samples.
    pub fn splice_to(&mut self, d: f64, len: u32) {
        let n = 1 - self.act;
        self.d[n] = d;
        self.act = n;
        self.left = len.max(1);
        self.len = self.left;
    }

    /// `[(delay, gain); 2]`: active head first.
    #[inline]
    pub fn taps(&self) -> [(f32, f32); 2] {
        let (da, db) = (self.d[self.act] as f32, self.d[1 - self.act] as f32);
        if self.left == 0 {
            [(da, 1.0), (db, 0.0)]
        } else {
            let x = 1.0 - self.left as f64 / self.len as f64;
            let g = (0.5 - 0.5 * (PI * x).cos()) as f32;
            [(da, g), (db, 1.0 - g)]
        }
    }

    /// Read the (cross-faded) output from `line` (3rd-order Lagrange).
    #[inline]
    pub fn read<L: LineRead + ?Sized>(&self, line: &L) -> f32 {
        let [(da, ga), (db, gb)] = self.taps();
        let mut y = ga * line.read_lagrange3(da);
        if gb > 0.0 {
            y += gb * line.read_lagrange3(db);
        }
        y
    }

    /// Advance both heads by one output sample at `ratio`.
    #[inline]
    pub fn advance(&mut self, ratio: f64) {
        let step = 1.0 - ratio;
        self.d[0] += step;
        self.d[1] += step;
        if self.left > 0 {
            self.left -= 1;
        }
    }
}

/// Correlation of the `seg` samples behind delay `base` with those behind `base + dir * j`
/// (energy-normalised by the candidate), sampling every `step`-th sample.
fn corr_score<L: LineRead + ?Sized>(
    line: &L,
    base: usize,
    dir: f64,
    j: usize,
    seg: usize,
    step: usize,
) -> f32 {
    let (mut ab, mut bb) = (0.0f32, 1e-20f32);
    let mut n = 0;
    while n < seg {
        let a = line.read_int(base + n);
        let k = if dir > 0.0 {
            base + j + n
        } else {
            (base + n).saturating_sub(j)
        };
        let b = line.read_int(k);
        ab += a * b;
        bb += b * b;
        n += step;
    }
    ab / bb.sqrt()
}

/// Best splice jump in `[jmin, jmax]` (fractional samples) from a head at delay `d` towards larger
/// (`dir > 0`) or smaller (`dir < 0`) delays: maximum normalised cross-correlation, coarse (every 2nd lag,
/// every 4th sample) then full resolution around the coarse peak, then a parabolic peak fit. Ties prefer
/// the largest jump (fewest splices). RT-safe.
pub fn search_jump<L: LineRead + ?Sized>(
    line: &L,
    d: f64,
    dir: f64,
    jmin: f64,
    jmax: f64,
    seg: usize,
) -> f64 {
    let jmin = jmin.max(1.0);
    if jmax <= jmin + 2.0 {
        return jmax.max(1.0);
    }
    let base = d.round().max(0.0) as usize;
    let (jlo, jhi) = (jmin.ceil() as usize, jmax.floor() as usize);
    let mut best = jhi;
    let mut best_s = f32::NEG_INFINITY;
    let mut j = jhi;
    loop {
        let s = corr_score(line, base, dir, j, seg, 4);
        if s > best_s {
            best_s = s;
            best = j;
        }
        if j < jlo + 2 {
            break;
        }
        j -= 2;
    }
    let lo = best.saturating_sub(2).max(jlo);
    let hi = (best + 2).min(jhi);
    let mut s = [f32::NEG_INFINITY; 5];
    let mut k_best = 0;
    for (i, jj) in (lo..=hi).enumerate() {
        s[i] = corr_score(line, base, dir, jj, seg, 1);
        if s[i] > s[k_best] {
            k_best = i;
        }
    }
    let n = hi - lo + 1;
    let mut frac = 0.0;
    if k_best > 0 && k_best + 1 < n {
        let (a, b, c) = (s[k_best - 1], s[k_best], s[k_best + 1]);
        let den = a - 2.0 * b + c;
        if den < 0.0 {
            frac = (0.5 * (a - c) / den).clamp(-0.5, 0.5) as f64;
        }
    }
    ((lo + k_best) as f64 + frac).clamp(jmin, jmax)
}

/// Splice policy: keep the active head inside `[lo, lo + win]`. Call once per sample after pushing the input
/// and before reading.
pub fn grain_step<L: LineRead + ?Sized>(
    sh: &mut Shifter,
    cfg: &ShiftCfg,
    line: &L,
    ratio: f64,
    lo: f64,
) {
    if sh.fading() {
        return;
    }
    let hi = lo + cfg.win;
    let d = sh.delay();
    let fade = cfg.fade as f64;
    if ratio == 1.0 {
        if (d - lo).abs() > 0.5 {
            sh.splice_to(lo, cfg.fade);
        }
        return;
    }
    if d < lo - 1.0 || d > hi + 1.0 {
        // window moved (base delay / mode change): restart at the edge the head travels away from
        sh.splice_to(start_delay(cfg, ratio, lo), cfg.fade);
        return;
    }
    if ratio > 1.0 {
        if d <= lo + fade * (ratio - 1.0) + 1.0 {
            let jmax = cfg.jmax.min(hi - d);
            let j = search_jump(line, d, 1.0, cfg.jmin.min(jmax - 3.0), jmax, cfg.seg);
            sh.splice_to(d + j, cfg.fade);
        }
    } else if d >= hi - fade * (1.0 - ratio) - 1.0 {
        let jmax = cfg.jmax.min(d - lo);
        let j = search_jump(line, d, -1.0, cfg.jmin.min(jmax - 3.0), jmax, cfg.seg);
        sh.splice_to(d - j, cfg.fade);
    }
}

/// Start delay of a voice for `ratio` (the window edge the head moves away from).
pub fn start_delay(cfg: &ShiftCfg, ratio: f64, lo: f64) -> f64 {
    if ratio > 1.0 {
        lo + cfg.jmax
    } else {
        lo
    }
}

/// Minimum base delay (Lagrange reads need `d >= 1`; one sample of headroom for the head motion).
pub const DMIN: f64 = 2.0;

/// One shifter voice: [`Shifter`] + splice policy, reading a caller-owned [`crate::delay::DelayLine`] / [`LineRead`] (several voices may
/// share one line).
#[derive(Clone, Copy, Debug)]
pub struct GrainVoice {
    pub cfg: ShiftCfg,
    sh: Shifter,
}

impl GrainVoice {
    pub fn new(cfg: ShiftCfg) -> Self {
        Self {
            cfg,
            sh: Shifter::default(),
        }
    }

    /// Line length a voice with base delay up to `max_lo` samples needs.
    pub fn line_len(&self, max_lo: f64) -> usize {
        max_lo.max(DMIN).ceil() as usize + self.cfg.span()
    }

    pub fn reset(&mut self, ratio: f64, lo: f64) {
        let lo = lo.max(DMIN);
        self.sh.reset(start_delay(&self.cfg, ratio, lo));
    }

    /// Current wet delay of the active head (samples).
    pub fn delay(&self) -> f64 {
        self.sh.delay()
    }

    /// Process one sample: the caller has already pushed this sample's input into `line`.
    #[inline]
    pub fn tick<L: LineRead + ?Sized>(&mut self, line: &L, ratio: f64, lo: f64) -> f32 {
        let lo = lo.max(DMIN);
        grain_step(&mut self.sh, &self.cfg, line, ratio, lo);
        let y = self.sh.read(line);
        self.sh.advance(ratio);
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delay::DelayLine;

    /// Frequency by least-squares phase slope of the analytic-ish signal: count zero crossings with linear
    /// interpolation over a long window.
    fn freq(x: &[f32], fs: f64) -> f64 {
        let mut first = None;
        let mut last = 0.0;
        let mut count = 0;
        for i in 1..x.len() {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let t = (i - 1) as f64 + (-x[i - 1] / (x[i] - x[i - 1])) as f64;
                if first.is_none() {
                    first = Some(t);
                } else {
                    count += 1;
                }
                last = t;
            }
        }
        count as f64 * fs / (last - first.unwrap())
    }

    #[test]
    fn ratio_semitones() {
        assert!((ratio(12.0, 0.0) - 2.0).abs() < 1e-12);
        assert!((ratio(-12.0, 0.0) - 0.5).abs() < 1e-12);
        assert!((ratio(0.0, 100.0) - ratio(1.0, 0.0)).abs() < 1e-12);
    }

    #[test]
    fn shifts_sine_within_one_cent() {
        let fs = 48_000.0;
        let cfg = ShiftCfg::harmonizer(fs);
        for (semi, f0) in [
            (7.0f32, 220.0f64),
            (-5.0, 440.0),
            (12.0, 150.0),
            (-12.0, 330.0),
        ] {
            let r = ratio(semi, 0.0);
            let mut v = GrainVoice::new(cfg);
            let lo = 10.0;
            let mut line = DelayLine::new(v.line_len(lo));
            v.reset(r, lo);
            let n = 48_000;
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                line.push((2.0 * PI * f0 * i as f64 / fs).sin() as f32 * 0.5);
                out.push(v.tick(&line, r, lo));
            }
            let f = freq(&out[4800..], fs);
            let cents = 1200.0 * (f / (f0 * r)).log2();
            assert!(
                cents.abs() < 1.0,
                "{semi} st @ {f0} Hz: {f} Hz ({cents} cents)"
            );
            // amplitude stays near 0.5 (phase-coherent splices: no comb dips)
            let pk = out[4800..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((pk - 0.5).abs() < 0.05, "{pk}");
            assert!(v.delay() >= lo - 1.0 && v.delay() <= lo + cfg.win + 1.0);
        }
    }

    #[test]
    fn unison_is_pure_delay() {
        let fs = 48_000.0;
        let mut v = GrainVoice::new(ShiftCfg::harmonizer(fs));
        let lo = 50.0;
        let mut line = DelayLine::new(v.line_len(lo));
        v.reset(1.0, lo);
        let mut xs = vec![];
        for i in 0..2000 {
            let x = (i as f32 * 0.013).sin();
            xs.push(x);
            line.push(x);
            let y = v.tick(&line, 1.0, lo);
            if i > 100 {
                assert!((y - xs[i - 50]).abs() < 1e-5);
            }
        }
    }
}
