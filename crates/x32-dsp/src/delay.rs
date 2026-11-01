//! Fractional delay line with preallocated maximum length.
//!
//! Write one sample with [`DelayLine::push`], then read at a delay of `d` samples, where `d = 0` returns the
//! sample just pushed. Readers:
//! - [`DelayLine::read_int`]: integer delay.
//! - [`DelayLine::read_linear`]: 2-point linear interpolation. Error for a unit sine at `w` rad/sample is
//!   bounded by `w^2/8`.
//! - [`DelayLine::read_lagrange3`]: 4-point (3rd-order) Lagrange. Error bounded by `w^4 * (9/16) / 24`.
//! - [`AllpassReader`]: 1st-order Thiran allpass interpolation (flat magnitude, approximate phase; state per
//!   reader, delay must change slowly). Error for a unit sine is bounded by `0.06 * w^3` (measured). Fractional part kept in [0.5, 1.5) for a well-placed pole.
//!
//! Helpers (forked from wing-simulator wing-blocks `models/fx_delay.rs` `XfadeHead`, `fx_reverb/core.rs`
//! `XfadeTap` and `fx_enhance.rs` `Lat` @ 957b406):
//! - [`CrossfadeTap`]: a read position that changes by cross-fading two reads instead of gliding (a jump of a
//!   long delay time would otherwise read the line at many times normal speed: pitch sweep, aliasing). Used
//!   by digital delays, reverb echo taps and the channel delay.
//! - [`FixedDelay`]: small inline power-of-two delay for dry-path latency alignment (no heap).
//!
//! Valid delays: `0..=max_delay` (linear), `1..=max_delay` (Lagrange needs one future/past neighbour on each
//! side, `d >= 1`), `0.5..=max_delay` (allpass). Out-of-range delays are clamped.

/// Preallocated power-of-two ring buffer delay line.
pub struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    write: usize,
    max_delay: usize,
}

impl DelayLine {
    /// Allocate for delays up to `max_delay` samples (plus interpolation headroom).
    pub fn new(max_delay: usize) -> Self {
        let size = (max_delay + 4).next_power_of_two();
        Self {
            buf: vec![0.0; size],
            mask: size - 1,
            write: 0,
            max_delay,
        }
    }

    pub fn max_delay(&self) -> usize {
        self.max_delay
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = 0.0);
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        self.write = (self.write + 1) & self.mask;
        self.buf[self.write] = x;
    }

    #[inline(always)]
    fn at(&self, d: usize) -> f32 {
        self.buf[self.write.wrapping_sub(d) & self.mask]
    }

    #[inline]
    pub fn read_int(&self, d: usize) -> f32 {
        self.at(d.min(self.max_delay))
    }

    #[inline]
    pub fn read_linear(&self, d: f32) -> f32 {
        let d = d.clamp(0.0, self.max_delay as f32);
        let i = d as usize;
        let f = d - i as f32;
        let a = self.at(i);
        let b = self.at(i + 1);
        a + (b - a) * f
    }

    /// 3rd-order Lagrange through samples at delays i-1, i, i+1, i+2 (i = floor(d)).
    #[inline]
    pub fn read_lagrange3(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, self.max_delay as f32);
        let i = d as usize;
        let f = d - i as f32;
        let ym1 = self.at(i - 1);
        let y0 = self.at(i);
        let y1 = self.at(i + 1);
        let y2 = self.at(i + 2);
        // Nodes at t = -1, 0, 1, 2; evaluate at t = f.
        let fm1 = f + 1.0;
        let f1 = f - 1.0;
        let f2 = f - 2.0;
        -ym1 * f * f1 * f2 * (1.0 / 6.0) + y0 * fm1 * f1 * f2 * 0.5 - y1 * fm1 * f * f2 * 0.5
            + y2 * fm1 * f * f1 * (1.0 / 6.0)
    }

    /// Allpass-interpolated read using `r`'s state (see [`AllpassReader`]).
    #[inline]
    pub fn read_allpass(&self, r: &mut AllpassReader, d: f32) -> f32 {
        let d = d.clamp(0.5, self.max_delay as f32 - 1.0);
        let m = (d - 0.5) as usize; // integer part, so frac in [0.5, 1.5)
        let frac = d - m as f32;
        let eta = (1.0 - frac) / (1.0 + frac);
        let x0 = self.at(m);
        let x1 = self.at(m + 1);
        let y = eta * x0 + x1 - eta * r.y1;
        r.y1 = y;
        y
    }
}

/// State for one allpass-interpolated tap.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllpassReader {
    y1: f32,
}

impl AllpassReader {
    pub fn reset(&mut self) {
        self.y1 = 0.0;
    }
}

/// Read access to a delay line (integer and 3rd-order Lagrange reads, `d = 0` = newest sample), so
/// readers such as [`crate::pitch`] work on an owned [`DelayLine`] and on a [`RingView`] of borrowed
/// memory (a model whose lines live in a shared per-slot arena, X041f) alike.
pub trait LineRead {
    fn read_int(&self, d: usize) -> f32;
    fn read_lagrange3(&self, d: f32) -> f32;
}

impl LineRead for DelayLine {
    #[inline]
    fn read_int(&self, d: usize) -> f32 {
        DelayLine::read_int(self, d)
    }
    #[inline]
    fn read_lagrange3(&self, d: f32) -> f32 {
        DelayLine::read_lagrange3(self, d)
    }
}

/// Write cursor of a power-of-two ring on caller-owned memory (the memory itself is passed to each
/// call: e.g. a slice of an arena). Same read semantics as [`DelayLine`].
#[derive(Clone, Copy, Debug)]
pub struct Ring {
    mask: usize,
    write: usize,
    max_delay: usize,
}

impl Ring {
    /// Samples of memory a ring for delays up to `max_delay` needs (a power of two).
    pub fn mem_len(max_delay: usize) -> usize {
        (max_delay + 4).next_power_of_two()
    }

    /// A ring for delays up to `max_delay` on [`Ring::mem_len`] samples.
    pub fn new(max_delay: usize) -> Self {
        Self {
            mask: Self::mem_len(max_delay) - 1,
            write: 0,
            max_delay,
        }
    }

    pub fn max_delay(&self) -> usize {
        self.max_delay
    }

    /// Write one sample into `buf` (at least [`Ring::mem_len`] long).
    #[inline]
    pub fn push(&mut self, buf: &mut [f32], x: f32) {
        self.write = (self.write + 1) & self.mask;
        buf[self.write] = x;
    }

    /// Reader over `buf` at the current write position.
    #[inline]
    pub fn view<'a>(&self, buf: &'a [f32]) -> RingView<'a> {
        RingView {
            buf: &buf[..=self.mask],
            mask: self.mask,
            write: self.write,
            max_delay: self.max_delay,
        }
    }
}

/// Read-only view of a [`Ring`] on its memory.
#[derive(Clone, Copy, Debug)]
pub struct RingView<'a> {
    buf: &'a [f32],
    mask: usize,
    write: usize,
    max_delay: usize,
}

impl RingView<'_> {
    #[inline(always)]
    fn at(&self, d: usize) -> f32 {
        self.buf[self.write.wrapping_sub(d) & self.mask]
    }
}

impl LineRead for RingView<'_> {
    #[inline]
    fn read_int(&self, d: usize) -> f32 {
        self.at(d.min(self.max_delay))
    }

    #[inline]
    fn read_lagrange3(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, self.max_delay as f32);
        let i = d as usize;
        lagrange3(
            self.at(i - 1),
            self.at(i),
            self.at(i + 1),
            self.at(i + 2),
            d - i as f32,
        )
    }
}

/// 3rd-order Lagrange through samples at delays `i-1, i, i+1, i+2`, evaluated at `i + f`.
#[inline(always)]
pub fn lagrange3(ym1: f32, y0: f32, y1: f32, y2: f32, f: f32) -> f32 {
    let fm1 = f + 1.0;
    let f1 = f - 1.0;
    let f2 = f - 2.0;
    -ym1 * f * f1 * f2 * (1.0 / 6.0) + y0 * fm1 * f1 * f2 * 0.5 - y1 * fm1 * f * f2 * 0.5
        + y2 * fm1 * f * f1 * (1.0 / 6.0)
}

/// Interpolation used by [`CrossfadeTap::read`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interp {
    Linear,
    Lagrange3,
}

/// Cross-fading read head: a target change starts a linear cross-fade from the current delay to the new one
/// over `1 / inc` samples; a change during a fade is taken up when that fade ends.
#[derive(Clone, Copy, Debug)]
pub struct CrossfadeTap {
    cur: f32,
    next: f32,
    g: f32,
    fading: bool,
}

impl Default for CrossfadeTap {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl CrossfadeTap {
    pub fn new(d: f32) -> Self {
        Self {
            cur: d,
            next: d,
            g: 0.0,
            fading: false,
        }
    }

    /// Jump to `d` without a fade (reset / prepare).
    pub fn jump(&mut self, d: f32) {
        *self = Self::new(d);
    }

    /// Cross-fade increment per sample for a fade of `fade_s` seconds.
    pub fn inc_for(fade_s: f64, fs: f64) -> f32 {
        (1.0 / (fade_s * fs).max(1.0)) as f32
    }

    /// Delay currently read (the old one while fading).
    pub fn delay(&self) -> f32 {
        self.cur
    }

    pub fn is_fading(&self) -> bool {
        self.fading
    }

    /// Read `line` at the head's delay, moving towards `target` (samples; `d = 0` = newest sample).
    #[inline]
    pub fn read(&mut self, line: &DelayLine, target: f32, inc: f32, interp: Interp) -> f32 {
        if !self.fading && target != self.cur {
            self.next = target;
            self.fading = true;
            self.g = 0.0;
        }
        let rd = |d: f32| match interp {
            Interp::Linear => line.read_linear(d),
            Interp::Lagrange3 => line.read_lagrange3(d),
        };
        let a = rd(self.cur);
        if !self.fading {
            return a;
        }
        let b = rd(self.next);
        let y = a + (b - a) * self.g;
        self.g += inc;
        if self.g >= 1.0 {
            self.cur = self.next;
            self.fading = false;
        }
        y
    }
}

/// Inline delay of up to `N - 1` samples (`N` a power of two), for latency alignment of a dry path.
#[derive(Clone, Copy, Debug)]
pub struct FixedDelay<const N: usize> {
    buf: [f32; N],
    pos: usize,
    d: usize,
}

impl<const N: usize> FixedDelay<N> {
    pub fn new(d: usize) -> Self {
        assert!(
            N.is_power_of_two(),
            "FixedDelay size must be a power of two"
        );
        Self {
            buf: [0.0; N],
            pos: 0,
            d: d.min(N - 1),
        }
    }

    pub fn set_delay(&mut self, d: usize) {
        self.d = d.min(N - 1);
    }

    pub fn delay(&self) -> usize {
        self.d
    }

    pub fn reset(&mut self) {
        self.buf = [0.0; N];
    }

    #[inline(always)]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.pos = (self.pos + 1) & (N - 1);
        self.buf[self.pos] = x;
        self.buf[self.pos.wrapping_sub(self.d) & (N - 1)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_on_borrowed_memory_reads_like_delay_line() {
        let mut dl = DelayLine::new(100);
        let mut ring = Ring::new(100);
        let mut mem = vec![0.0f32; Ring::mem_len(100)];
        for n in 0..1000 {
            let x = (n as f32 * 0.037).sin() + 0.1 * (n % 7) as f32;
            dl.push(x);
            ring.push(&mut mem, x);
            let v = ring.view(&mem);
            for d in [0usize, 1, 17, 99, 100, 150] {
                assert_eq!(LineRead::read_int(&v, d), dl.read_int(d));
            }
            for d in [1.0f32, 2.25, 37.5, 99.9] {
                assert_eq!(LineRead::read_lagrange3(&v, d), dl.read_lagrange3(d));
            }
        }
    }

    fn run(w: f64, d: f32, read: impl Fn(&DelayLine, &mut AllpassReader) -> f32) -> f64 {
        let mut dl = DelayLine::new(64);
        let mut ap = AllpassReader::default();
        let mut worst = 0.0f64;
        for n in 0..4000 {
            dl.push((w * n as f64).sin() as f32);
            let y = read(&dl, &mut ap) as f64;
            if n > 2000 {
                let want = (w * (n as f64 - d as f64)).sin();
                worst = worst.max((y - want).abs());
            }
        }
        worst
    }

    #[test]
    fn integer_delay_exact() {
        let mut dl = DelayLine::new(10);
        for i in 0..20 {
            dl.push(i as f32);
        }
        assert_eq!(dl.read_int(0), 19.0);
        assert_eq!(dl.read_int(7), 12.0);
        assert_eq!(dl.read_int(100), 9.0); // clamped to max
    }

    #[test]
    fn interpolation_error_bounds() {
        for &f_hz in &[100.0, 1000.0, 4000.0] {
            let w = 2.0 * core::f64::consts::PI * f_hz / 48_000.0;
            for &d in &[3.25f32, 10.5, 17.9] {
                let lin = run(w, d, |dl, _| dl.read_linear(d));
                let lin_bound = w * w / 8.0 + 1e-6;
                assert!(
                    lin <= lin_bound,
                    "linear f={f_hz} d={d}: {lin} > {lin_bound}"
                );
                let lag = run(w, d, |dl, _| dl.read_lagrange3(d));
                let lag_bound = w.powi(4) * (9.0 / 16.0) / 24.0 + 1e-6;
                assert!(
                    lag <= lag_bound,
                    "lagrange f={f_hz} d={d}: {lag} > {lag_bound}"
                );
                assert!(lag <= lin + 1e-6);
                // Thiran phase-delay error grows ~w^3; bound measured: < 2e-3 up to 4 kHz.
                let ap = run(w, d, |dl, r| dl.read_allpass(r, d));
                // Thiran phase-delay error grows ~w^3 (measured max ratio 0.056).
                let ap_bound = 0.06 * w.powi(3) + 1e-6;
                assert!(ap <= ap_bound, "allpass f={f_hz} d={d}: {ap} > {ap_bound}");
            }
        }
    }

    #[test]
    fn crossfade_tap_switches_without_jump() {
        let mut dl = DelayLine::new(1000);
        let mut tap = CrossfadeTap::new(100.0);
        let inc = CrossfadeTap::inc_for(0.001, 48_000.0); // 48 samples
        let w = 2.0 * core::f64::consts::PI * 200.0 / 48_000.0;
        let mut prev = 0.0f32;
        let mut max_step = 0.0f32;
        for n in 0..3000 {
            dl.push((w * n as f64).sin() as f32);
            let target = if n < 1500 { 100.0 } else { 700.0 };
            let y = tap.read(&dl, target, inc, Interp::Lagrange3);
            if n > 1000 {
                max_step = max_step.max((y - prev).abs());
            }
            prev = y;
            if n == 1520 {
                assert!(tap.is_fading());
            }
        }
        // a hard switch would step by up to 2; the fade keeps steps near the signal slope (w)
        assert!(max_step < 0.1, "{max_step}");
        assert_eq!(tap.delay(), 700.0);
        assert!(!tap.is_fading());
        // settled read equals the integer delay exactly
        let mut dl = DelayLine::new(16);
        for i in 0..20 {
            dl.push(i as f32);
        }
        let mut t = CrossfadeTap::default();
        t.jump(5.0);
        assert_eq!(t.read(&dl, 5.0, 0.1, Interp::Linear), 14.0);
    }

    #[test]
    fn fixed_delay() {
        let mut d = FixedDelay::<8>::new(3);
        let out: Vec<f32> = (1..=6).map(|i| d.tick(i as f32)).collect();
        assert_eq!(out, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        d.set_delay(100);
        assert_eq!(d.delay(), 7);
        d.reset();
        assert_eq!(d.tick(9.0), 0.0);
    }
}
