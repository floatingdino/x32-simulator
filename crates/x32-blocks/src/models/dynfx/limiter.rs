//! `LIM` (Precision Limiter): look-ahead brickwall peak limiter with an inter-sample-peak estimate.
//! Forked from wing-simulator wing-blocks `models/fx_eqdyn/limiter.rs` (`LIMITER`, same parameter
//! set plus the X32 `STLink`) @ 957b406.
//!
//! Parameters (schema, 0-based): 0 `InGain` 0..18 dB, 1 `OutGain` -18..0 dB (the ceiling), 2
//! `Squeeze` 0..100 %, 3 `Knee` 0..10 dB, 4 `Attack` 0.05..1 ms (log), 5 `Release` 20..2000 ms (log),
//! 6 `STLink` OFF/ON, 7 `AutoGain` OFF/ON. `Rivers.scn`: `6.0 -1.0 20 3 0.07 458 ON ON`.
//!
//! ```text
//! in * InGain --> look-ahead delay LA --------------------------------------------> * g --> * makeup --> out
//!             \-> |peak| of a segment (2 samples + 4 BS.1770 interpolated points) -> required gain (soft knee)
//!                 -> req ring -> running min over the A + 1 samples around the output sample
//!                 -> A-sample moving average (the attack ramp) -> min with the running min
//!                 -> release (one-pole up, instant down) -> g
//! ```
//!
//! * **Brickwall**: the gain applied to output sample `s` is at most the running minimum of the
//!   required gains of samples `s-1 .. s+A-1`, which includes `s` itself (and the segment on each side
//!   of it), so `|out| <= ceiling` for every sample (tested exactly, for every attack / link change
//!   too: the running minimum is rebuilt from the required-gain history when either changes).
//! * **Latency** is constant: `LA` = 1 ms + [`ISP_AHEAD`] samples (64 at 48 kHz) whatever `Attack`
//!   ([`Limiter::latency`] = [`FxModel::max_latency`]).
//! * **Inter-sample peaks** \[I]: the detector runs the BS.1770-4 4x polyphase interpolator
//!   ([`TruePeakMeter`], 128 taps; its group delay is the extra look-ahead) and limits every
//!   interpolated point, so the output's true peak stays at the ceiling (tested with the same meter;
//!   the WING fork used a 4-point Catmull-Rom estimate, which let 3 kHz content over by ~0.8 dB).
//! * **Knee** \[I]: soft-knee width (dB) centred so the curve meets the ceiling `Knee/2` above it and
//!   never exceeds it ([`x32_dsp::dynamics::limiter_gain`]).
//! * **Squeeze** \[I] (WING): programme-dependent release, the release rate times `1 + 9 Squeeze/100`
//!   while the gain reduction is under 3 dB (quick recovery from short peaks, a denser result).
//! * **Auto Gain** \[I] (WING `again`): ON = maximiser, `InGain` drives the signal into the ceiling;
//!   OFF = the output is compensated by `-InGain`, so material below the threshold passes at unity
//!   (the ceiling then sits at `OutGain - InGain`). Either way `OutGain` is never exceeded.
//! * **STLink** (X32): ON = one gain for both channels (the louder one's requirement), OFF = each
//!   channel limited on its own.
//! * After [`FxModel::reset`] the output fades in over [`WARMUP`] samples once the delay line has
//!   filled (the rack switches types onto running signals; the delay would otherwise start the wet
//!   signal with a step).

use x32_dsp::dynamics::{limiter_gain, MovingAverage, SlidingMax};
use x32_dsp::loudness::TruePeakMeter;

use super::{peak, HalfWords, PeakHold};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Longest attack (s): the look-ahead.
pub const MAX_ATTACK_S: f64 = 0.001;
/// Extra look-ahead for the inter-sample interpolator: its points sit between the samples 16 and
/// 15 behind the newest.
pub const ISP_AHEAD: usize = 16;
/// Output fade-in after a reset (samples, after the look-ahead has filled).
pub const WARMUP: usize = 256;
/// Gain-reduction bound under which squeeze speeds up the release (linear, -3 dB).
const SQUEEZE_BELOW: f64 = 0.7079;

/// Positions.
pub mod pos {
    pub const IN_GAIN: u16 = 0;
    pub const OUT_GAIN: u16 = 1;
    pub const SQUEEZE: u16 = 2;
    pub const KNEE: u16 = 3;
    pub const ATTACK: u16 = 4;
    pub const RELEASE: u16 = 5;
    pub const ST_LINK: u16 = 6;
    pub const AUTO_GAIN: u16 = 7;
}

/// Fixed ring of f64 (newest at offset 0).
struct Ring {
    buf: Vec<f64>,
    pos: usize,
}

impl Ring {
    fn new(n: usize, v: f64) -> Self {
        Self {
            buf: vec![v; n.max(1)],
            pos: 0,
        }
    }
    #[inline]
    fn push(&mut self, v: f64) {
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        self.buf[self.pos] = v;
    }
    /// `d = 0` = newest (`d < len`).
    #[inline]
    fn get(&self, d: usize) -> f64 {
        let n = self.buf.len();
        let i = self.pos + n - d;
        self.buf[if i >= n { i - n } else { i }]
    }
    fn fill(&mut self, v: f64) {
        self.buf.iter_mut().for_each(|x| *x = v);
    }
}

/// Gain path of one channel (or of both, linked).
struct GainPath {
    /// Required gain of each detected sample (newest = sample `t - ISP_AHEAD`).
    req: Ring,
    min: SlidingMax,
    avg: MovingAverage,
    g: f64,
}

/// The Precision Limiter.
pub struct Limiter {
    params: ParamBank,
    fs: f64,
    amax: usize,
    la: usize,
    // derived
    gin: f64,
    makeup: f64,
    ceil: f64,
    knee: f64,
    attack: usize,
    rel_c: f64,
    sqz: f64,
    link: bool,
    // state
    x: [Ring; 2],
    tp: [TruePeakMeter; 2],
    path: [GainPath; 2],
    warm: usize,
    gr_db: [f32; 2],
    in_peak: [PeakHold; 2],
    out_peak: [PeakHold; 2],
}

impl Limiter {
    /// A limiter at `fs` (allocates the look-ahead for the longest attack).
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("LIM").expect("LIM type");
        let amax = ((MAX_ATTACK_S * fs).round() as usize).max(1);
        let la = amax + ISP_AHEAD;
        let path = || GainPath {
            req: Ring::new(la + 4, 1.0),
            min: SlidingMax::new(amax + 2, 2),
            avg: MovingAverage::new(amax + 1, 1, 1.0),
            g: 1.0,
        };
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            amax,
            la,
            gin: 1.0,
            makeup: 1.0,
            ceil: 1.0,
            knee: 0.0,
            attack: 0,
            rel_c: 0.0,
            sqz: 0.0,
            link: true,
            x: [Ring::new(la + 4, 0.0), Ring::new(la + 4, 0.0)],
            tp: [TruePeakMeter::new(1), TruePeakMeter::new(1)],
            path: [path(), path()],
            warm: 0,
            gr_db: [0.0; 2],
            in_peak: [PeakHold::new(fs); 2],
            out_peak: [PeakHold::new(fs); 2],
        };
        m.apply();
        m.reset();
        m
    }

    /// Output ceiling (linear) of the committed settings.
    pub fn ceiling(&self) -> f64 {
        self.ceil * self.makeup
    }

    /// Attack (look-ahead ramp) in samples.
    pub fn attack_samples(&self) -> usize {
        self.attack
    }

    /// Current gain reduction per channel (dB, >= 0).
    pub fn gain_reduction(&self) -> [f32; 2] {
        self.gr_db
    }

    fn apply(&mut self) {
        let dirty = self.params.take_dirty();
        let p = |m: &Self, k: u16| m.params.get(k) as f64;
        self.gin = x32_dsp::gain::db_to_lin_f64(p(self, pos::IN_GAIN).clamp(0.0, 18.0));
        self.ceil = x32_dsp::gain::db_to_lin_f64(p(self, pos::OUT_GAIN).clamp(-18.0, 0.0));
        self.makeup = if self.params.on(pos::AUTO_GAIN) {
            1.0
        } else {
            1.0 / self.gin
        };
        self.knee = p(self, pos::KNEE).clamp(0.0, 10.0);
        self.sqz = p(self, pos::SQUEEZE).clamp(0.0, 100.0) / 100.0;
        let rel = p(self, pos::RELEASE).clamp(20.0, 2000.0);
        self.rel_c = 1.0 - (-1.0 / (rel * 1e-3 * self.fs)).exp();
        let a = ((p(self, pos::ATTACK).clamp(0.05, 1.0) * 1e-3 * self.fs).round() as usize)
            .clamp(1, self.amax);
        let link = self.params.on(pos::ST_LINK);
        if a != self.attack || link != self.link || dirty & (1 << pos::ST_LINK) != 0 {
            self.attack = a;
            self.link = link;
            self.rebuild();
        }
    }

    /// Delay (in the req ring) of the newest required gain the running minimum needs.
    #[inline]
    fn feed_delay(&self) -> usize {
        self.amax - self.attack + 1
    }

    /// Rebuild both running minima (window `A + 1`) and moving averages from the required-gain
    /// history after an attack or link change, so the brickwall holds across the change.
    fn rebuild(&mut self) {
        let (a, d, link) = (self.attack, self.feed_delay(), self.link);
        for ch in 0..2 {
            let mut m = 1.0f64;
            self.path[ch].min.set_window(a + 1);
            self.path[ch].min.reset();
            for k in (d..=d + a).rev() {
                let r = if link {
                    self.path[0].req.get(k).min(self.path[1].req.get(k))
                } else {
                    self.path[ch].req.get(k)
                };
                m = -(self.path[ch].min.push(-(r as f32)) as f64);
            }
            self.path[ch].avg.set_window(a);
            self.path[ch].avg.reset(m as f32);
            self.path[ch].g = self.path[ch].g.min(m);
        }
    }

    #[inline]
    fn gain_step(p: &mut GainPath, m: f64, rel_c: f64, sqz: f64) -> f64 {
        let avg = p.avg.push(m as f32) as f64;
        let target = avg.min(m).min(1.0);
        if target < p.g {
            p.g = target;
        } else {
            let fast = if p.g > SQUEEZE_BELOW {
                1.0 + 9.0 * sqz
            } else {
                1.0
            };
            p.g += (target - p.g) * (rel_c * fast).min(1.0);
            p.g = p.g.min(target);
        }
        p.g
    }
}

impl FxModel for Limiter {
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
        for x in &mut self.x {
            x.fill(0.0);
        }
        for t in &mut self.tp {
            t.reset();
        }
        for p in &mut self.path {
            p.req.fill(1.0);
            p.g = 1.0;
        }
        self.rebuild();
        for p in &mut self.path {
            p.g = 1.0;
        }
        self.warm = 0;
        self.gr_db = [0.0; 2];
        self.in_peak.iter_mut().for_each(|p| p.reset());
        self.out_peak.iter_mut().for_each(|p| p.reset());
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let (la, d) = (self.la, self.feed_delay());
        let (thr, knee, gin, mk) = (self.ceil, self.knee, self.gin, self.makeup);
        let (rel_c, sqz, link) = (self.rel_c, self.sqz, self.link);
        let mut gmin = [1.0f64; 2];
        let mut in_pk = [0.0f64; 2];
        let warm_end = la + WARMUP;
        for i in 0..n {
            let xs = [l[i] as f64 * gin, r[i] as f64 * gin];
            let mut req = [1.0f64; 2];
            for ch in 0..2 {
                in_pk[ch] = in_pk[ch].max(xs[ch].abs());
                let ring = &mut self.x[ch];
                ring.push(xs[ch]);
                // segment between samples t-16 and t-15: both samples and the 4 interpolated points
                let isp = self.tp[ch].push_frame(&[xs[ch] as f32]) as f64;
                let pk = isp
                    .max(ring.get(ISP_AHEAD).abs())
                    .max(ring.get(ISP_AHEAD - 1).abs());
                req[ch] = limiter_gain(pk, thr, knee);
            }
            if link {
                let m = req[0].min(req[1]);
                req = [m, m];
            }
            let mut g = [1.0f64; 2];
            for ch in 0..2 {
                let p = &mut self.path[ch];
                p.req.push(req[ch]);
                let m = -(p.min.push(-(p.req.get(d) as f32)) as f64);
                g[ch] = Self::gain_step(p, m, rel_c, sqz);
                gmin[ch] = gmin[ch].min(g[ch]);
            }
            let mut w = mk;
            if self.warm < warm_end {
                self.warm += 1;
                w *= (self.warm.saturating_sub(la) as f64 / WARMUP as f64).min(1.0);
            }
            l[i] = (self.x[0].get(la) * g[0] * w) as f32;
            r[i] = (self.x[1].get(la) * g[1] * w) as f32;
        }
        for ch in 0..2 {
            self.gr_db[ch] = (-20.0 * gmin[ch].max(1e-9).log10()) as f32;
            self.in_peak[ch].block(in_pk[ch] as f32, n);
        }
        self.out_peak[0].block(peak(&l[..n]), n);
        self.out_peak[1].block(peak(&r[..n]), n);
    }

    fn latency(&self) -> usize {
        self.la
    }

    fn max_latency(&self) -> usize {
        self.la
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_db[0].max(self.gr_db[1])
    }

    fn meter_words(&self, out: &mut [f32]) -> usize {
        let half = |ch: usize| HalfWords {
            m10: [
                x32_dsp::gain::db_to_lin(-self.gr_db[ch]),
                self.out_peak[ch].value(),
            ],
            m14: [self.in_peak[ch].value(), 0.0, 0.0, 0.0, 0.0],
        };
        half(0).write(Some(&half(1)), out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_is_constant() {
        let mut m = Limiter::new(48_000.0);
        let la = m.latency();
        assert_eq!(la, 64);
        for a in [0.05f32, 0.3, 1.0] {
            m.set_param(pos::ATTACK, a);
            m.commit();
            assert_eq!(m.latency(), la);
        }
        assert_eq!(m.max_latency(), la);
    }
}
