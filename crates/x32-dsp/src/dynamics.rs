//! Dynamics building blocks: static gain computers (soft knee), sliding-window max / mean for look-ahead
//! limiters, and a cheap inter-sample-peak estimate.
//!
//! Generic laws only. The X32 channel gate/compressor laws (X032/X034) and the vintage compressor curves
//! (X041j) are model code; these functions are what de-esser, limiter, combinator and wave-designer models
//! (X041h) and the hold/look-ahead parts of X032/X034 share. Forked from wing-simulator wing-blocks
//! `models/comp_opto.rs` (`knee`), `models/fx_eqdyn/limiter.rs` (`static_gain`, `isp_peak`, ring) @ 957b406;
//! [`SlidingMax`] / [`MovingAverage`] are new (O(1) amortised replacements for the Wing running-min loop).
//!
//! Gain computers (Giannoulis, Massberg, Reiss, JAES 2012, quadratic knee of width `W` dB centred on the
//! threshold):
//! - [`soft_knee`]: `0` below `-W/2`, identity above `W/2`, `(x + W/2)^2 / (2W)` in between.
//! - [`compressor_gain_db`]: `-(1 - 1/R) * soft_knee(L - T, W)` (<= 0).
//! - [`expander_gain_db`]: downward expander `-(R - 1) * soft_knee(T - L, W)` floored at `-range`.
//! - [`limiter_gain`]: linear gain that keeps a peak at or below a ceiling with a soft knee that never
//!   exceeds the ceiling.

/// Quadratic soft knee centred on 0 with width `w` (dB): 0 below `-w/2`, identity above `w/2`.
#[inline]
pub fn soft_knee(over: f32, w: f32) -> f32 {
    if w <= 0.0 {
        over.max(0.0)
    } else if over <= -0.5 * w {
        0.0
    } else if over >= 0.5 * w {
        over
    } else {
        let t = over + 0.5 * w;
        t * t / (2.0 * w)
    }
}

/// Compressor gain (dB, <= 0) for a detected level `level_db`, threshold `thr_db`, ratio `ratio` (>= 1) and
/// knee width `knee_db`.
#[inline]
pub fn compressor_gain_db(level_db: f32, thr_db: f32, ratio: f32, knee_db: f32) -> f32 {
    -(1.0 - 1.0 / ratio.max(1.0)) * soft_knee(level_db - thr_db, knee_db)
}

/// Downward expander gain (dB, <= 0, >= `-range_db`): below the threshold the level falls `ratio` times as
/// fast (`ratio` 2 = 1:2 expander; a very large ratio is a gate).
#[inline]
pub fn expander_gain_db(
    level_db: f32,
    thr_db: f32,
    ratio: f32,
    knee_db: f32,
    range_db: f32,
) -> f32 {
    (-(ratio.max(1.0) - 1.0) * soft_knee(thr_db - level_db, knee_db)).max(-range_db.abs())
}

/// Static gain (linear, <= 1) that keeps a peak `x` (linear, >= 0) at or below the ceiling `t` (linear) with a
/// soft knee of `knee_db` dB: the knee spans `[T - W/2, T + W/2]` and meets the ceiling at its top, so the
/// output never exceeds `t`.
#[inline]
pub fn limiter_gain(x: f64, t: f64, knee_db: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    if knee_db <= 0.0 {
        return if x > t { t / x } else { 1.0 };
    }
    let l = 20.0 * x.log10();
    let td = 20.0 * t.log10();
    let w = knee_db * 0.5;
    let lo = td - w;
    if l <= lo {
        return 1.0;
    }
    let out = if l < td + w {
        l - (l - lo) * (l - lo) / (4.0 * w)
    } else {
        td
    };
    10f64.powf((out - l) / 20.0)
}

/// Peak of `|x|` between `h[1]` and `h[2]` (Catmull-Rom through `h[0..4]`, oldest first) at 1/4, 1/2, 3/4,
/// together with `|h[2]|`: a cheap inter-sample-peak estimate (catches most reconstructed overs; use
/// [`crate::loudness::TruePeakMeter`] for metering to BS.1770).
#[inline]
pub fn isp_peak(h: &[f64; 4]) -> f64 {
    let (p0, p1, p2, p3) = (h[0], h[1], h[2], h[3]);
    let a = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
    let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
    let c = -0.5 * p0 + 0.5 * p2;
    let mut m = p2.abs();
    for t in [0.25, 0.5, 0.75] {
        let y = ((a * t + b) * t + c) * t + p1;
        m = m.max(y.abs());
    }
    m
}

/// Sliding-window maximum over the last `window` values (monotonic deque in a preallocated ring; O(1)
/// amortised per sample). For a running *minimum* push negated values.
pub struct SlidingMax {
    /// (value, index) pairs, values strictly decreasing from head to tail.
    val: Vec<f32>,
    idx: Vec<u64>,
    head: usize,
    len: usize,
    n: u64,
    window: usize,
}

impl SlidingMax {
    /// Allocate for windows up to `max_window` samples.
    pub fn new(max_window: usize, window: usize) -> Self {
        let cap = max_window.max(1) + 1;
        Self {
            val: vec![0.0; cap],
            idx: vec![0; cap],
            head: 0,
            len: 0,
            n: 0,
            window: window.clamp(1, cap - 1),
        }
    }

    /// Change the window (<= `max_window`); takes effect for the following samples.
    pub fn set_window(&mut self, window: usize) {
        self.window = window.clamp(1, self.val.len() - 1);
    }

    pub fn window(&self) -> usize {
        self.window
    }

    pub fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
        self.n = 0;
    }

    #[inline(always)]
    fn slot(&self, k: usize) -> usize {
        let i = self.head + k;
        if i >= self.val.len() {
            i - self.val.len()
        } else {
            i
        }
    }

    /// Push `x`; returns the maximum of the last `window` values (including `x`).
    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        // drop smaller-or-equal values from the tail
        while self.len > 0 && self.val[self.slot(self.len - 1)] <= x {
            self.len -= 1;
        }
        // drop expired values from the head
        let oldest = self.n.saturating_sub(self.window as u64 - 1);
        while self.len > 0 && self.idx[self.head] < oldest {
            self.head = self.slot(1);
            self.len -= 1;
        }
        if self.len == self.val.len() {
            // cannot happen with window < capacity; keep the invariant anyway
            self.head = self.slot(1);
            self.len -= 1;
        }
        let s = self.slot(self.len);
        self.val[s] = x;
        self.idx[s] = self.n;
        self.len += 1;
        self.n += 1;
        self.val[self.head]
    }
}

/// Moving average over the last `window` values (preallocated ring, f64 running sum re-anchored every
/// window to bound rounding drift).
pub struct MovingAverage {
    buf: Vec<f32>,
    pos: usize,
    window: usize,
    sum: f64,
    since: usize,
}

impl MovingAverage {
    pub fn new(max_window: usize, window: usize, initial: f32) -> Self {
        let cap = max_window.max(1);
        let mut m = Self {
            buf: vec![initial; cap],
            pos: 0,
            window: window.clamp(1, cap),
            sum: 0.0,
            since: 0,
        };
        m.resum();
        m
    }

    fn resum(&mut self) {
        let cap = self.buf.len();
        self.sum = (0..self.window)
            .map(|k| self.buf[(self.pos + cap - k) % cap] as f64)
            .sum();
        self.since = 0;
    }

    pub fn set_window(&mut self, window: usize) {
        self.window = window.clamp(1, self.buf.len());
        self.resum();
    }

    /// Fill the history with `v`.
    pub fn reset(&mut self, v: f32) {
        self.buf.iter_mut().for_each(|x| *x = v);
        self.resum();
    }

    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        let cap = self.buf.len();
        self.pos = if self.pos + 1 == cap { 0 } else { self.pos + 1 };
        let out = self.buf[(self.pos + cap - self.window) % cap];
        self.buf[self.pos] = x;
        self.sum += x as f64 - out as f64;
        self.since += 1;
        if self.since >= self.window.max(1024) {
            self.resum();
        }
        (self.sum / self.window as f64) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knee_and_compressor_curves() {
        assert_eq!(soft_knee(-5.0, 6.0), 0.0);
        assert_eq!(soft_knee(5.0, 6.0), 5.0);
        assert!((soft_knee(0.0, 6.0) - 0.75).abs() < 1e-6);
        assert_eq!(soft_knee(-1.0, 0.0), 0.0);
        // hard knee 4:1: 12 dB over -> 9 dB GR
        assert!((compressor_gain_db(-8.0, -20.0, 4.0, 0.0) + 9.0).abs() < 1e-5);
        // soft knee continuity at both edges
        for w in [2.0f32, 10.0] {
            let lo = compressor_gain_db(-20.0 - w / 2.0, -20.0, 4.0, w);
            let hi = compressor_gain_db(-20.0 + w / 2.0, -20.0, 4.0, w);
            assert!(lo.abs() < 1e-6);
            assert!((hi + 0.75 * w / 2.0).abs() < 1e-5);
        }
        // ratio 1 = no compression
        assert_eq!(compressor_gain_db(0.0, -40.0, 1.0, 0.0), 0.0);
    }

    #[test]
    fn expander_curve_and_range() {
        // 1:2 expander, 10 dB under -> -10 dB gain
        assert!((expander_gain_db(-50.0, -40.0, 2.0, 0.0, 60.0) + 10.0).abs() < 1e-5);
        // floored at range
        assert_eq!(expander_gain_db(-120.0, -40.0, 4.0, 0.0, 30.0), -30.0);
        assert_eq!(expander_gain_db(-10.0, -40.0, 4.0, 0.0, 30.0), 0.0);
    }

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let t = 10f64.powf(-1.0 / 20.0);
        for knee in [0.0, 3.0, 10.0] {
            for i in 0..400 {
                let x = 10f64.powf((i as f64 * 0.1 - 20.0) / 20.0);
                let y = x * limiter_gain(x, t, knee);
                assert!(y <= t * (1.0 + 1e-12), "{knee} {x}");
                if 20.0 * x.log10() < -1.0 - knee / 2.0 {
                    assert!((limiter_gain(x, t, knee) - 1.0).abs() < 1e-12);
                }
            }
        }
        assert_eq!(limiter_gain(0.0, t, 3.0), 1.0);
    }

    #[test]
    fn isp_estimate_catches_intersample_peak() {
        // fs/4 sine at 45 deg: samples are +-0.707, true peak 1.0
        let s = core::f64::consts::FRAC_1_SQRT_2;
        let h = [-s, s, s, -s];
        let p = isp_peak(&h);
        // Catmull-Rom recovers 1.25 * 0.707 = 0.884 here (vs 0.707 sample peak)
        assert!(p > 0.88 && p <= 1.0, "{p}");
    }

    #[test]
    fn sliding_max_matches_brute_force() {
        let mut m = SlidingMax::new(64, 17);
        let mut r = crate::lfo::Rng::new(3);
        let mut hist = vec![];
        for i in 0..5000 {
            if i == 2500 {
                m.set_window(5);
            }
            let x = r.bipolar();
            hist.push(x);
            let w = m.window();
            let lo = hist.len().saturating_sub(w);
            let want = hist[lo..].iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            assert_eq!(m.push(x), want, "{i}");
        }
        m.reset();
        assert_eq!(m.push(-3.0), -3.0);
    }

    #[test]
    fn moving_average_matches_brute_force() {
        let mut m = MovingAverage::new(100, 10, 0.0);
        let mut hist = vec![0.0f32; 100];
        let mut r = crate::lfo::Rng::new(9);
        for i in 0..5000 {
            if i == 3000 {
                m.set_window(37);
            }
            let x = r.bipolar();
            hist.push(x);
            let w = if i >= 3000 { 37 } else { 10 };
            let want: f32 = hist[hist.len() - w..].iter().sum::<f32>() / w as f32;
            assert!((m.push(x) - want).abs() < 1e-5, "{i}");
        }
        m.reset(1.0);
        assert!((m.push(1.0) - 1.0).abs() < 1e-7);
    }
}
