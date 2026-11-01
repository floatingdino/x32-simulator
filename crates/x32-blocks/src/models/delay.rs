//! FX family F4, delays (X041d): `DLY` Stereo Delay, `3TAP` 3-Tap Delay, `4TAP` Rhythm Delay.
//!
//! Forked from wing-simulator wing-blocks `models/fx_delay.rs` @ 957b406 (`ST-DL`: mode ST/X/M,
//! per-side time, feedback with 1-pole LC/HC in the loop; `XfadeHead`: time changes crossfade the
//! read position instead of gliding it). The tap delays are new on the same primitives (WING's
//! `TAP-DL` is an UltraTap and differs).
//!
//! # Parameters (schema `data/schema/x32.json`, positions 0-based)
//!
//! Factor enums (`FactorL/R/A/B/C`) arrive as their index into [`FACTORS`]
//! (`1/4 3/8 1/2 2/3 1 4/3 3/2 2 3`); ST/X/M and OFF/ON as indices; the rest in their unit.
//!
//! | type | positions |
//! |---|---|
//! | `DLY` | 0 Mix %, 1 Time ms, 2 Mode ST/X/M, 3 FactorL, 4 FactorR, 5 Offset ms, 6 LC Hz, 7 HC Hz, 8 FeedLC Hz, 9 FeedL %, 10 FeedR %, 11 FeedHC Hz |
//! | `3TAP` | 0 Time, 1 GainT %, 2 PanT, 3 Feedback %, 4 LC, 5 HC, 6 FactorA, 7 GainA, 8 PanA, 9 FactorB, 10 GainB, 11 PanB, 12 X-Feed, 13 Mono, 14 Dry |
//! | `4TAP` | 0 Time, 1 Gain %, 2 Feedback %, 3 LC, 4 HC, 5 Spread 0..6, 6 FactorA, 7 GainA, 8 FactorB, 9 GainB, 10 FactorC, 11 GainC, 12 X-Feed, 13 Mono, 14 Dry |
//!
//! # DSP
//!
//! ```text
//! DLY   in L/R --(M: (L+R)/2 to both)--> LC/HC (12 dB/oct) --> + --> line L/R ------+--> wet
//!                                                              ^                   |
//!                                   FeedL/R * FeedLC (HP1) * FeedHC (LP1) <--------+   (X: L <- R, R <- L)
//!       out = (1 - Mix) * dry + Mix * wet
//!       L = Time * FactorL (+ |Offset| if Offset < 0), R = Time * FactorR (+ Offset if Offset > 0)
//!
//! 3TAP/4TAP  in L/R --(Mono: (L+R)/2)--> + --> LC/HC --> line L/R --> taps at Time (base) and
//!                                        ^                            Time * Factor{A,B,C}
//!                                        +-- Feedback * base tap (X-Feed: L <- R, R <- L)
//!       out = sum over taps of gain * balance(pan) * tap  (+ dry when Dry = ON)
//! ```
//!
//! * Tap times are whole samples, `round(ms * fs / 1000)`, at least 1: a digital delay with no
//!   interpolation filter in the feedback loop (tested exact to the sample).
//! * Time changes crossfade the old read position into the new one over [`XFADE_S`] (no pitch
//!   sweep, no click); a change during a fade starts when that fade ends. Gains, pans, mix and
//!   feedback are one-pole smoothed ([`SMOOTH_S`]); filter coefficients change at commit.
//! * Delay lines hold the whole parameter range (`3000 ms * 3 + 100 ms` per side, 3.5 MB for
//!   both at 48 kHz) in an [`ArenaStorage`]: own zeroed memory standalone, the FX slot's shared
//!   arena in the rack (X060; before, each of the three types carried its own 4.2 MB in every
//!   FX 1-4 slot). `reset` clears them in O(1): reads older than the last reset return 0
//!   (`Line::filled`), so a rack type switch never sweeps megabytes on the RT thread; `process`
//!   resets first when the arena changed hands (`ArenaStorage::claim`).
//!
//! Inferred behaviour (\[I], no hardware capture yet; verify with tools/verify-hardware):
//! * Factors multiply TIME for the whole range (up to 9 s); X32 may clamp the product.
//! * DLY: a positive Offset delays R, a negative one L (WING ST-DL convention); LC/HC are 2nd-order
//!   Butterworth on the delayed signal only (applied before the loop: equivalent for an LTI loop),
//!   FeedLC/FeedHC 1st-order in the loop (-3 dB exactly at the setting); Mix is a linear
//!   dry/wet crossfade; FeedL scales what enters the left line (X: from the right output).
//! * 3TAP/4TAP: the base tap (TIME) feeds back; LC/HC (2nd order) sit in the line input after
//!   the feedback sum, so repeats darken cumulatively; pan is a balance on the stereo tap (centre
//!   0 dB both sides, hard left = the left line only); 4TAP Spread `s` places the four taps (base,
//!   A, B, C) at pans `w * (-1, -1/3, 1/3, 1)` with `w = s / 6`; gains are linear (100 % = 0 dB).
//! * Loop gain is clamped to [`MAX_FEED`] (100 % stays just below self-oscillation).
//! * LC at its minimum (10 Hz) and HC at its maximum (20 kHz) bypass the filter.
//!
//! Real-time: constructors allocate; every `FxModel` method is allocation-free
//! (`tests/fx_delay.rs`). Latency 0. Owner: X041d.

use x32_dsp::biquad::{Biquad, Coeffs};
use x32_dsp::smooth::one_pole_coeff;

use crate::fx::{ArenaStorage, Build, FxModel, ModelEntry, ParamBank, SlotArena, TypeSpec};

use core::f64::consts::FRAC_1_SQRT_2;

/// Tempo factors of every `Factor*` enum, in schema order.
pub const FACTORS: [f64; 9] = [0.25, 0.375, 0.5, 2.0 / 3.0, 1.0, 4.0 / 3.0, 1.5, 2.0, 3.0];
/// Longest TIME (ms).
pub const MAX_TIME_MS: f64 = 3000.0;
/// Largest |Offset| of `DLY` (ms).
pub const MAX_OFFSET_MS: f64 = 100.0;
/// Crossfade of a time change (s) \[I].
pub const XFADE_S: f64 = 0.03;
/// Gain / pan / mix / feedback smoothing time constant (s).
pub const SMOOTH_S: f64 = 0.02;
/// Largest loop gain (FEED / Feedback 100 %).
pub const MAX_FEED: f32 = 0.99;
/// Lowest LC setting: bypass at or below.
const LC_OFF_HZ: f32 = 10.01;
/// Highest HC setting: bypass at or above.
const HC_OFF_HZ: f32 = 19_999.0;

/// Registry entry of `DLY`.
pub const DLY: ModelEntry = ModelEntry {
    token: "DLY",
    build: Build::Stereo(|fs, _| Box::new(StereoDelay::new(fs))),
};

/// Registry entry of `3TAP`.
pub const THREE_TAP: ModelEntry = ModelEntry {
    token: "3TAP",
    build: Build::Stereo(|fs, _| Box::new(TapDelay::three(fs))),
};

/// Registry entry of `4TAP`.
pub const FOUR_TAP: ModelEntry = ModelEntry {
    token: "4TAP",
    build: Build::Stereo(|fs, _| Box::new(TapDelay::four(fs))),
};

/// Longest delay any of the family's taps can reach (samples at `fs`).
pub fn max_delay_samples(fs: f64) -> usize {
    ms_to_samples(MAX_TIME_MS * FACTORS[FACTORS.len() - 1] + MAX_OFFSET_MS, fs)
}

/// `ms` as a whole number of samples at `fs` (at least 1).
pub fn ms_to_samples(ms: f64, fs: f64) -> usize {
    (ms * 0.001 * fs).round().max(1.0) as usize
}

/// Factor of enum index `v` (clamped).
pub fn factor(v: f32) -> f64 {
    FACTORS[(v.max(0.0) as usize).min(FACTORS.len() - 1)]
}

/// Balance law of a stereo tap at pan `p` (-1..1): (left gain, right gain), 0 dB both at centre.
pub fn balance(p: f32) -> (f32, f32) {
    let p = p.clamp(-1.0, 1.0);
    ((1.0 - p).min(1.0), (1.0 + p).min(1.0))
}

// ---------------------------------------------------------------------------------------------
// primitives
// ---------------------------------------------------------------------------------------------

/// A delay memory the crossfading read head ([`Head`]) can read: the input `d >= 1` samples
/// before the one about to be pushed (X041g: the combination effects keep their lines in the
/// slot arena and read them through this trait).
pub(crate) trait Ring {
    fn read(&self, d: usize) -> f32;
}

/// Write cursor of one delay line whose samples live in the model's [`ArenaStorage`] (X060: the
/// lines moved into the FX slot arena, `fx/pool.rs`). A ring of `len` samples with an O(1)
/// clear: samples written before the last [`Line::clear`] read as 0.
struct Line {
    len: usize,
    w: usize,
    /// Samples pushed since the last clear (saturates at `len`).
    filled: usize,
}

impl Line {
    /// A line for delays `1..=max` samples (`max + 1` samples of storage).
    fn new(max: usize) -> Self {
        Self {
            len: max + 1,
            w: 0,
            filled: 0,
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.filled = 0;
    }

    #[inline(always)]
    fn push(&mut self, buf: &mut [f32], x: f32) {
        self.w += 1;
        if self.w == self.len {
            self.w = 0;
        }
        buf[self.w] = x;
        if self.filled < self.len {
            self.filled += 1;
        }
    }

    /// The input `d >= 1` samples before the one about to be pushed.
    #[inline(always)]
    fn read(&self, buf: &[f32], d: usize) -> f32 {
        let k = d - 1;
        if k < self.filled {
            let i = if self.w >= k {
                self.w - k
            } else {
                self.w + self.len - k
            };
            buf[i]
        } else {
            0.0
        }
    }

    /// The line over its memory, for [`Head`].
    #[inline(always)]
    fn view<'a>(&'a self, buf: &'a [f32]) -> View<'a> {
        View { buf, c: self }
    }
}

/// A [`Line`] over its memory.
struct View<'a> {
    buf: &'a [f32],
    c: &'a Line,
}

impl Ring for View<'_> {
    #[inline(always)]
    fn read(&self, d: usize) -> f32 {
        self.c.read(self.buf, d)
    }
}

/// Crossfading read position (forked from WING `XfadeHead`, integer delays).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Head {
    cur: usize,
    next: usize,
    g: f32,
    fading: bool,
}

impl Head {
    pub(crate) const fn new(d: usize) -> Self {
        Self {
            cur: d,
            next: d,
            g: 0.0,
            fading: false,
        }
    }

    #[inline(always)]
    fn begin(&mut self, target: usize) {
        if !self.fading && target != self.cur {
            self.next = target;
            self.fading = true;
            self.g = 0.0;
        }
    }

    #[inline(always)]
    fn end(&mut self, inc: f32) {
        if self.fading {
            self.g += inc;
            if self.g >= 1.0 {
                self.cur = self.next;
                self.fading = false;
                self.g = 0.0;
            }
        }
    }

    /// Read one line, moving towards `target`.
    #[inline(always)]
    pub(crate) fn read<R: Ring>(&mut self, line: &R, target: usize, inc: f32) -> f32 {
        self.begin(target);
        let a = line.read(self.cur);
        let y = if self.fading {
            a + (line.read(self.next) - a) * self.g
        } else {
            a
        };
        self.end(inc);
        y
    }

    /// Read both lines at the same position.
    #[inline(always)]
    pub(crate) fn read_pair<R: Ring>(
        &mut self,
        l: &R,
        r: &R,
        target: usize,
        inc: f32,
    ) -> (f32, f32) {
        self.begin(target);
        let (al, ar) = (l.read(self.cur), r.read(self.cur));
        let y = if self.fading {
            let g = self.g;
            (
                al + (l.read(self.next) - al) * g,
                ar + (r.read(self.next) - ar) * g,
            )
        } else {
            (al, ar)
        };
        self.end(inc);
        y
    }
}

/// One-pole smoothed value that snaps to its target when within 1e-6.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Smooth {
    pub(crate) v: f32,
    pub(crate) t: f32,
}

impl Smooth {
    #[inline(always)]
    pub(crate) fn tick(&mut self, c: f32) -> f32 {
        if self.v != self.t {
            self.v += c * (self.t - self.v);
            if (self.t - self.v).abs() < 1e-6 {
                self.v = self.t;
            }
        }
        self.v
    }

    pub(crate) fn settle(&mut self) {
        self.v = self.t;
    }

    fn silent(&self) -> bool {
        self.v == 0.0 && self.t == 0.0
    }
}

/// Low cut + high cut of one channel, each bypassed at its range end.
#[derive(Clone, Copy, Default)]
pub(crate) struct Cut {
    hp: Biquad,
    lp: Biquad,
    hp_on: bool,
    lp_on: bool,
}

impl Cut {
    /// 2nd-order Butterworth (`second`) or 1st-order sections at `lc` / `hc` Hz.
    pub(crate) fn set(&mut self, fs: f64, lc: f32, hc: f32, second: bool) {
        let hp_on = lc > LC_OFF_HZ;
        let lp_on = hc < HC_OFF_HZ && (hc as f64) < fs * 0.45;
        if hp_on {
            let f = lc as f64;
            self.hp.set_coeffs(if second {
                Coeffs::highpass(fs, f, FRAC_1_SQRT_2)
            } else {
                Coeffs::highpass1(fs, f)
            });
        }
        if lp_on {
            let f = (hc as f64).max(1.0);
            self.lp.set_coeffs(if second {
                Coeffs::lowpass(fs, f, FRAC_1_SQRT_2)
            } else {
                Coeffs::lowpass1(fs, f)
            });
        }
        if hp_on && !self.hp_on {
            self.hp.reset();
        }
        if lp_on && !self.lp_on {
            self.lp.reset();
        }
        self.hp_on = hp_on;
        self.lp_on = lp_on;
    }

    #[inline(always)]
    pub(crate) fn tick(&mut self, x: f32) -> f32 {
        let mut y = x;
        if self.hp_on {
            y = self.hp.tick(y);
        }
        if self.lp_on {
            y = self.lp.tick(y);
        }
        y
    }

    pub(crate) fn reset(&mut self) {
        self.hp.reset();
        self.lp.reset();
    }

    pub(crate) fn flush(&mut self) {
        self.hp.flush_denormals();
        self.lp.flush_denormals();
    }
}

pub(crate) fn loop_gain(pct: f32) -> f32 {
    (pct.clamp(0.0, 100.0) * 0.01).min(MAX_FEED)
}

// ---------------------------------------------------------------------------------------------
// DLY
// ---------------------------------------------------------------------------------------------

/// `DLY` positions.
pub mod dly {
    pub const MIX: u16 = 0;
    pub const TIME: u16 = 1;
    pub const MODE: u16 = 2;
    pub const FACTOR_L: u16 = 3;
    pub const FACTOR_R: u16 = 4;
    pub const OFFSET: u16 = 5;
    pub const LC: u16 = 6;
    pub const HC: u16 = 7;
    pub const FEED_LC: u16 = 8;
    pub const FEED_L: u16 = 9;
    pub const FEED_R: u16 = 10;
    pub const FEED_HC: u16 = 11;
}

/// `DLY` Mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Two independent lines.
    Stereo,
    /// Cross feedback (ping-pong).
    Cross,
    /// Mono input sum into both lines.
    Mono,
}

impl Mode {
    fn from_index(v: f32) -> Self {
        match v.max(0.0) as usize {
            0 => Self::Stereo,
            1 => Self::Cross,
            _ => Self::Mono,
        }
    }
}

/// `DLY` Stereo Delay (module doc).
pub struct StereoDelay {
    params: ParamBank,
    fs: f64,
    lines: [Line; 2],
    /// Both lines' samples, `[L | R]` (in the slot arena once attached).
    store: ArenaStorage,
    heads: [Head; 2],
    target: [usize; 2],
    xf_inc: f32,
    sm: f32,
    mode: Mode,
    mix: Smooth,
    feed: [Smooth; 2],
    in_cut: [Cut; 2],
    fb_cut: [Cut; 2],
}

impl StereoDelay {
    /// A `DLY` at `fs` at its defaults (allocates the lines).
    pub fn new(fs: f64) -> Self {
        let n = max_delay_samples(fs);
        let mut m = Self {
            params: ParamBank::new(TypeSpec::by_token("DLY").expect("DLY type")),
            fs,
            lines: [Line::new(n), Line::new(n)],
            store: ArenaStorage::new(2 * (n + 1)),
            heads: [Head::new(1); 2],
            target: [1; 2],
            xf_inc: (1.0 / (XFADE_S * fs).max(1.0)) as f32,
            sm: (1.0 - one_pole_coeff(SMOOTH_S, fs)) as f32,
            mode: Mode::Stereo,
            mix: Smooth::default(),
            feed: [Smooth::default(); 2],
            in_cut: [Cut::default(); 2],
            fb_cut: [Cut::default(); 2],
        };
        m.apply();
        m.reset();
        m
    }

    /// Committed (L, R) delays in samples.
    pub fn delay_samples(&self) -> (usize, usize) {
        (self.target[0], self.target[1])
    }

    /// (L, R) delays in ms for the staged parameters (before rounding to samples).
    pub fn delays_ms(&self) -> (f64, f64) {
        let p = &self.params;
        let t = (p.get(dly::TIME) as f64).clamp(1.0, MAX_TIME_MS);
        let off = (p.get(dly::OFFSET) as f64).clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS);
        let l = t * factor(p.get(dly::FACTOR_L)) + (-off).max(0.0);
        let r = t * factor(p.get(dly::FACTOR_R)) + off.max(0.0);
        (l, r)
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let fs = self.fs;
        let (l, r) = self.delays_ms();
        let max = self.lines[0].len - 1;
        self.target = [ms_to_samples(l, fs).min(max), ms_to_samples(r, fs).min(max)];
        let p = &self.params;
        self.mode = Mode::from_index(p.get(dly::MODE));
        self.mix.t = p.get(dly::MIX).clamp(0.0, 100.0) * 0.01;
        self.feed[0].t = loop_gain(p.get(dly::FEED_L));
        self.feed[1].t = loop_gain(p.get(dly::FEED_R));
        let (lc, hc) = (p.get(dly::LC), p.get(dly::HC));
        let (flc, fhc) = (p.get(dly::FEED_LC), p.get(dly::FEED_HC));
        for k in 0..2 {
            self.in_cut[k].set(fs, lc, hc, true);
            self.fb_cut[k].set(fs, flc, fhc, false);
        }
    }
}

impl FxModel for StereoDelay {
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
        self.store.claim();
        for k in 0..2 {
            self.lines[k].clear();
            self.heads[k] = Head::new(self.target[k]);
            self.in_cut[k].reset();
            self.fb_cut[k].reset();
            self.feed[k].settle();
        }
        self.mix.settle();
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.store.claim() {
            // the slot arena was used by another type since we last ran: start clean
            self.reset();
        }
        let (inc, c, mode) = (self.xf_inc, self.sm, self.mode);
        let [tl, tr] = self.target;
        let [line_l, line_r] = &mut self.lines;
        let (buf_l, buf_r) = self.store.slice().split_at_mut(line_l.len);
        let [head_l, head_r] = &mut self.heads;
        let [in_l, in_r] = &mut self.in_cut;
        let [fb_l, fb_r] = &mut self.fb_cut;
        let [feed_l, feed_r] = &mut self.feed;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let (il, ir) = match mode {
                Mode::Mono => {
                    let m = 0.5 * (*xl + *xr);
                    (m, m)
                }
                _ => (*xl, *xr),
            };
            let yl = head_l.read(&line_l.view(buf_l), tl, inc);
            let yr = head_r.read(&line_r.view(buf_r), tr, inc);
            let fl = fb_l.tick(yl);
            let fr = fb_r.tick(yr);
            let (gl, gr) = (feed_l.tick(c), feed_r.tick(c));
            let (pl, pr) = match mode {
                Mode::Cross => (gl * fr, gr * fl),
                _ => (gl * fl, gr * fr),
            };
            line_l.push(buf_l, in_l.tick(il) + pl);
            line_r.push(buf_r, in_r.tick(ir) + pr);
            let m = self.mix.tick(c);
            *xl = *xl * (1.0 - m) + yl * m;
            *xr = *xr * (1.0 - m) + yr * m;
        }
        for k in 0..2 {
            self.in_cut[k].flush();
            self.fb_cut[k].flush();
        }
    }

    fn arena_len(&self) -> usize {
        self.store.len()
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the slot arena at a time).
        unsafe { self.store.attach(arena) }
    }
}

// ---------------------------------------------------------------------------------------------
// 3TAP / 4TAP
// ---------------------------------------------------------------------------------------------

/// Positions of one tap.
#[derive(Clone, Copy, Debug)]
pub struct TapPos {
    /// Factor enum (None: the base tap at TIME).
    pub factor: Option<u16>,
    /// Gain %.
    pub gain: u16,
    /// Pan (None: from Spread).
    pub pan: Option<u16>,
}

/// Parameter layout of a tap delay type.
#[derive(Clone, Copy, Debug)]
pub struct TapLayout {
    pub token: &'static str,
    pub time: u16,
    pub feedback: u16,
    pub lc: u16,
    pub hc: u16,
    /// 4TAP Spread (0..6).
    pub spread: Option<u16>,
    pub taps: &'static [TapPos],
    pub xfeed: u16,
    pub mono: u16,
    pub dry: u16,
}

/// `3TAP` positions.
pub const LAYOUT_3TAP: TapLayout = TapLayout {
    token: "3TAP",
    time: 0,
    feedback: 3,
    lc: 4,
    hc: 5,
    spread: None,
    taps: &[
        TapPos {
            factor: None,
            gain: 1,
            pan: Some(2),
        },
        TapPos {
            factor: Some(6),
            gain: 7,
            pan: Some(8),
        },
        TapPos {
            factor: Some(9),
            gain: 10,
            pan: Some(11),
        },
    ],
    xfeed: 12,
    mono: 13,
    dry: 14,
};

/// `4TAP` positions.
pub const LAYOUT_4TAP: TapLayout = TapLayout {
    token: "4TAP",
    time: 0,
    feedback: 2,
    lc: 3,
    hc: 4,
    spread: Some(5),
    taps: &[
        TapPos {
            factor: None,
            gain: 1,
            pan: None,
        },
        TapPos {
            factor: Some(6),
            gain: 7,
            pan: None,
        },
        TapPos {
            factor: Some(8),
            gain: 9,
            pan: None,
        },
        TapPos {
            factor: Some(10),
            gain: 11,
            pan: None,
        },
    ],
    xfeed: 12,
    mono: 13,
    dry: 14,
};

/// Most taps of a tap delay.
const MAX_TAPS: usize = 4;

/// 4TAP pan of tap `k` of `n` at Spread `s` (0..6) \[I].
pub fn spread_pan(k: usize, n: usize, s: f32) -> f32 {
    let w = (s / 6.0).clamp(0.0, 1.0);
    if n < 2 {
        return 0.0;
    }
    w * (-1.0 + 2.0 * k as f32 / (n - 1) as f32)
}

/// `3TAP` / `4TAP` (module doc).
pub struct TapDelay {
    layout: &'static TapLayout,
    params: ParamBank,
    fs: f64,
    lines: [Line; 2],
    /// Both lines' samples, `[L | R]` (in the slot arena once attached).
    store: ArenaStorage,
    heads: [Head; MAX_TAPS],
    target: [usize; MAX_TAPS],
    /// Per tap (left, right) output gains.
    gains: [[Smooth; 2]; MAX_TAPS],
    fb: Smooth,
    xf_inc: f32,
    sm: f32,
    xfeed: bool,
    mono: bool,
    dry: bool,
    cut: [Cut; 2],
}

impl TapDelay {
    /// A `3TAP` at `fs`.
    pub fn three(fs: f64) -> Self {
        Self::new(&LAYOUT_3TAP, fs)
    }

    /// A `4TAP` at `fs`.
    pub fn four(fs: f64) -> Self {
        Self::new(&LAYOUT_4TAP, fs)
    }

    /// A tap delay of `layout` at `fs` at its defaults (allocates the lines).
    pub fn new(layout: &'static TapLayout, fs: f64) -> Self {
        let n = max_delay_samples(fs);
        let mut m = Self {
            layout,
            params: ParamBank::new(TypeSpec::by_token(layout.token).expect("tap delay type")),
            fs,
            lines: [Line::new(n), Line::new(n)],
            store: ArenaStorage::new(2 * (n + 1)),
            heads: [Head::new(1); MAX_TAPS],
            target: [1; MAX_TAPS],
            gains: [[Smooth::default(); 2]; MAX_TAPS],
            fb: Smooth::default(),
            xf_inc: (1.0 / (XFADE_S * fs).max(1.0)) as f32,
            sm: (1.0 - one_pole_coeff(SMOOTH_S, fs)) as f32,
            xfeed: false,
            mono: false,
            dry: false,
            cut: [Cut::default(); 2],
        };
        m.apply();
        m.reset();
        m
    }

    /// Number of taps.
    pub fn taps(&self) -> usize {
        self.layout.taps.len()
    }

    /// Committed tap delays in samples (base first).
    pub fn delay_samples(&self) -> &[usize] {
        &self.target[..self.taps()]
    }

    /// Committed (left, right) gain targets of tap `k`.
    pub fn tap_gains(&self, k: usize) -> (f32, f32) {
        (self.gains[k][0].t, self.gains[k][1].t)
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let (lay, fs) = (self.layout, self.fs);
        let p = &self.params;
        let time = (p.get(lay.time) as f64).clamp(1.0, MAX_TIME_MS);
        let max = self.lines[0].len - 1;
        let n = lay.taps.len();
        let spread = lay.spread.map(|s| p.get(s));
        for (k, tap) in lay.taps.iter().enumerate() {
            let f = tap.factor.map_or(1.0, |pos| factor(p.get(pos)));
            self.target[k] = ms_to_samples(time * f, fs).min(max);
            let g = p.get(tap.gain).clamp(0.0, 100.0) * 0.01;
            let pan = match (tap.pan, spread) {
                (Some(pos), _) => p.get(pos) * 0.01,
                (None, Some(s)) => spread_pan(k, n, s),
                (None, None) => 0.0,
            };
            let (bl, br) = balance(pan);
            self.gains[k][0].t = g * bl;
            self.gains[k][1].t = g * br;
        }
        self.fb.t = loop_gain(p.get(lay.feedback));
        self.xfeed = p.on(lay.xfeed);
        self.mono = p.on(lay.mono);
        self.dry = p.on(lay.dry);
        let (lc, hc) = (p.get(lay.lc), p.get(lay.hc));
        for c in &mut self.cut {
            c.set(fs, lc, hc, true);
        }
    }

    #[inline(always)]
    fn run<const N: usize>(&mut self, l: &mut [f32], r: &mut [f32]) {
        let (inc, c) = (self.xf_inc, self.sm);
        let (xfeed, mono, dry) = (self.xfeed, self.mono, self.dry);
        let wet_on = self.gains[..N].iter().flatten().any(|g| !g.silent());
        let target = self.target;
        let [line_l, line_r] = &mut self.lines;
        let (buf_l, buf_r) = self.store.slice().split_at_mut(line_l.len);
        let [cut_l, cut_r] = &mut self.cut;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let (il, ir) = if mono {
                let m = 0.5 * (*xl + *xr);
                (m, m)
            } else {
                (*xl, *xr)
            };
            let mut taps = [(0.0f32, 0.0f32); N];
            for (k, t) in taps.iter_mut().enumerate() {
                *t = self.heads[k].read_pair(
                    &line_l.view(buf_l),
                    &line_r.view(buf_r),
                    target[k],
                    inc,
                );
            }
            let g = self.fb.tick(c);
            let (bl, br) = taps[0];
            let (fl, fr) = if xfeed { (br, bl) } else { (bl, br) };
            line_l.push(buf_l, cut_l.tick(il + g * fl));
            line_r.push(buf_r, cut_r.tick(ir + g * fr));
            let (dl, dr) = if dry { (*xl, *xr) } else { (0.0, 0.0) };
            if wet_on {
                let (mut wl, mut wr) = (0.0f32, 0.0f32);
                for (k, &(tl, tr)) in taps.iter().enumerate() {
                    wl += self.gains[k][0].tick(c) * tl;
                    wr += self.gains[k][1].tick(c) * tr;
                }
                *xl = dl + wl;
                *xr = dr + wr;
            } else {
                *xl = dl;
                *xr = dr;
            }
        }
        cut_l.flush();
        cut_r.flush();
    }
}

impl FxModel for TapDelay {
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
        self.store.claim();
        for line in &mut self.lines {
            line.clear();
        }
        for c in &mut self.cut {
            c.reset();
        }
        for k in 0..MAX_TAPS {
            self.heads[k] = Head::new(self.target[k]);
            for g in &mut self.gains[k] {
                g.settle();
            }
        }
        self.fb.settle();
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.store.claim() {
            // the slot arena was used by another type since we last ran: start clean
            self.reset();
        }
        match self.taps() {
            3 => self.run::<3>(l, r),
            _ => self.run::<4>(l, r),
        }
    }

    fn arena_len(&self) -> usize {
        self.store.len()
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the slot arena at a time).
        unsafe { self.store.attach(arena) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_reads_and_lazy_clear() {
        let mut line = Line::new(7);
        let mut buf = vec![0.0f32; line.len];
        for i in 1..=5 {
            line.push(&mut buf, i as f32);
        }
        assert_eq!(line.read(&buf, 1), 5.0);
        assert_eq!(line.read(&buf, 5), 1.0);
        assert_eq!(line.read(&buf, 6), 0.0, "never written");
        line.clear();
        assert_eq!(line.read(&buf, 1), 0.0, "cleared in O(1)");
        line.push(&mut buf, 9.0);
        assert_eq!((line.read(&buf, 1), line.read(&buf, 2)), (9.0, 0.0));
        // wraps: filled saturates at the ring size
        for i in 0..100 {
            line.push(&mut buf, i as f32);
        }
        assert_eq!(line.read(&buf, 8), 92.0);
    }

    #[test]
    fn lines_live_in_the_slot_arena() {
        let mut d = StereoDelay::new(48_000.0);
        let mut t = TapDelay::four(48_000.0);
        let n = max_delay_samples(48_000.0) + 1;
        assert_eq!((d.arena_len(), t.arena_len()), (2 * n, 2 * n));
        let arena = SlotArena::new(2 * n);
        // SAFETY: one model runs at a time in this test.
        unsafe {
            d.attach_arena(arena.clone());
            t.attach_arena(arena.clone());
        }
        assert_eq!(arena.holders(), 3);
        let run = |m: &mut dyn FxModel, x: f32| {
            let mut peak = 0.0f32;
            for _ in 0..400 {
                let (mut l, mut r) = ([x; 64], [x; 64]);
                m.process(&mut l, &mut r);
                peak = l.iter().chain(&r).fold(peak, |p, v| p.max(v.abs()));
            }
            peak
        };
        d.set_param(dly::MIX, 100.0);
        d.commit();
        assert!(run(&mut d, 0.5) > 0.1, "DLY echoes through the arena");
        // the tap delay fills the shared memory, then DLY must start clean on silence
        assert!(run(&mut t, 0.5) > 0.1);
        assert_eq!(
            run(&mut d, 0.0),
            0.0,
            "arena changed hands: DLY reset itself"
        );
    }

    #[test]
    fn factors_and_sizes() {
        assert_eq!(factor(0.0), 0.25);
        assert_eq!(factor(4.0), 1.0);
        assert_eq!(factor(8.0), 3.0);
        assert_eq!(factor(99.0), 3.0);
        assert_eq!(max_delay_samples(48_000.0), 436_800);
        assert_eq!(ms_to_samples(0.0, 48_000.0), 1);
        assert_eq!(balance(0.0), (1.0, 1.0));
        assert_eq!(balance(-1.0), (1.0, 0.0));
        assert_eq!(balance(0.5), (0.5, 1.0));
        assert_eq!(spread_pan(0, 4, 6.0), -1.0);
        assert_eq!(spread_pan(3, 4, 3.0), 0.5);
    }

    #[test]
    fn defaults_commit_times() {
        let d = StereoDelay::new(48_000.0);
        // 223 ms, factors 1/1, offset +13 ms delays R
        assert_eq!(d.delay_samples(), (10_704, 11_328));
        let t = TapDelay::three(48_000.0);
        // 200 ms, 4/3, 3/2
        assert_eq!(t.delay_samples(), &[9_600, 12_800, 14_400]);
        let f = TapDelay::four(48_000.0);
        assert_eq!(f.delay_samples(), &[9_600, 12_800, 9_600, 14_400]);
    }
}
