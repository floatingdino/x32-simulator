//! Strip input stage (X031, [`x32_engine::strip::Slot::Input`]): headamp gain + trim, polarity,
//! phantom (control-only), channel delay and low cut (models.md §2, signal-flow.md §3).
//!
//! Adapted from wing-simulator wing-blocks `input.rs` @ 957b406 (gain/polarity smoothing, delay
//! line) and `filter.rs` (low cut, here [`crate::lowcut`]).
//!
//! # Signal path
//!
//! `x * g(headamp + trim, polarity)` -> delay -> low cut -> (IN/LC tap, key publication). Gain,
//! trim and polarity fold into one linear factor that follows a 5 ms one-pole, so a polarity flip
//! crosses through zero instead of clicking. The delay sits inside the Input slot, so `IN/LC` and
//! the gate key include it [I: signal-flow.md open question 2; delay and low cut commute, the
//! position only matters relative to the gate/dyn]. The same block serves every strip kind: the
//! control layer only sends what the strip has (ch: all; aux in: trim + invert; matrix: invert;
//! busses: nothing, the block then only publishes the bus key).
//!
//! * **Headamp gain** (`/headamp/NNN/gain` -12..+60 dB) belongs to the *source*, not the
//!   channel: the control layer (X023 routing) sends [`param::HEADAMP_GAIN`] to every strip whose
//!   source is that headamp, and 0 dB for card (DAW) and other digital sources. In the simulator
//!   it is a pure digital gain. `phantom` is accepted and ignored.
//! * **Delay** (`/ch/xx/delay {on, time 0.3..500 ms}`): fractional read (3rd-order Lagrange) of a
//!   preallocated 500 ms line. A time change cross-fades from the old to the new read position
//!   over [`DELAY_FADE_S`] (no pitch sweep, X030 `CrossfadeTap` pattern); `on` OFF cross-fades to
//!   a zero delay and then passes the input straight through (the line keeps being written, so
//!   switching on never reads stale audio).
//! * **Low cut**: [`crate::lowcut::LowCut`].
//!
//! Everything is allocated in [`InputBlock::new`]; `process` / `set_param` are allocation-, lock-
//! and syscall-free.

use x32_dsp::gain::db_to_lin;
use x32_dsp::{DelayLine, OnePoleSmoother};
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::ProcessCtx;
use x32_model::{ParamId, Schema, Value};

use crate::key::KeyOut;
use crate::lowcut::{LowCut, Slope};

/// Longest channel delay (ms).
pub const MAX_DELAY_MS: f32 = 500.0;
/// Shortest channel delay (ms) when on.
pub const MIN_DELAY_MS: f32 = 0.3;
/// Cross-fade time of a delay change (s).
pub const DELAY_FADE_S: f64 = 0.02;
const GAIN_TAU_S: f64 = 0.005;

/// Parameter numbers of the Input slot (values in engineering units).
pub mod param {
    /// Source headamp gain, dB (-12..+60).
    pub const HEADAMP_GAIN: u16 = 0;
    /// `preamp/trim`, dB (-18..+18).
    pub const TRIM: u16 = 1;
    /// `preamp/invert`, 0/1.
    pub const INVERT: u16 = 2;
    /// `preamp/hpon`, 0/1.
    pub const HP_ON: u16 = 3;
    /// `preamp/hpslope`, enum index (0 = 12, 1 = 18, 2 = 24 dB/oct).
    pub const HP_SLOPE: u16 = 4;
    /// `preamp/hpf`, Hz (20..400).
    pub const HPF: u16 = 5;
    /// `delay/on`, 0/1.
    pub const DELAY_ON: u16 = 6;
    /// `delay/time`, ms (0.3..500).
    pub const DELAY_TIME: u16 = 7;
    /// `/headamp/NNN/phantom`, 0/1 (control-only, ignored).
    pub const PHANTOM: u16 = 8;
}

/// Construction options.
#[derive(Clone, Copy, Debug)]
pub struct InputConfig {
    /// Sample rate (Hz).
    pub fs: f64,
    /// Channels processed (1 mono strips, 2 main LR).
    pub channels: usize,
    /// Allocate the channel delay line (input channels only).
    pub delay: bool,
}

impl InputConfig {
    /// An input channel (`/ch/xx`): mono, with delay.
    pub fn channel(fs: f64) -> Self {
        Self {
            fs,
            channels: 1,
            delay: true,
        }
    }

    /// Any other strip: no delay line.
    pub fn plain(fs: f64, channels: usize) -> Self {
        Self {
            fs,
            channels,
            delay: false,
        }
    }
}

/// Channel delay with cross-faded time changes.
struct Delay {
    lines: [DelayLine; 2],
    fs: f64,
    /// Target delay (samples; 0 = off).
    target: f32,
    cur: f32,
    next: f32,
    fade: f32,
    inc: f32,
    fading: bool,
}

impl Delay {
    fn new(fs: f64, channels: usize) -> Self {
        let max = (MAX_DELAY_MS as f64 * 1e-3 * fs).ceil() as usize + 4;
        Self {
            lines: [
                DelayLine::new(max),
                DelayLine::new(if channels > 1 { max } else { 1 }),
            ],
            fs,
            target: 0.0,
            cur: 0.0,
            next: 0.0,
            fade: 0.0,
            inc: (1.0 / (DELAY_FADE_S * fs).max(1.0)) as f32,
            fading: false,
        }
    }

    fn set(&mut self, on: bool, ms: f32) {
        self.target = if on {
            let ms = ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS) as f64;
            ((ms * 1e-3 * self.fs) as f32).min(self.lines[0].max_delay() as f32 - 2.0)
        } else {
            0.0
        };
    }

    fn reset(&mut self) {
        self.cur = self.target;
        self.next = self.target;
        self.fading = false;
        for l in &mut self.lines {
            l.reset();
        }
    }

    #[inline]
    fn read(line: &DelayLine, d: f32) -> f32 {
        if d < 1.0 {
            line.read_linear(d)
        } else {
            line.read_lagrange3(d)
        }
    }

    /// Delay `bufs` in place.
    fn process(&mut self, bufs: &mut [&mut [f32]]) {
        let n = bufs.first().map_or(0, |b| b.len());
        if !self.fading && self.target == self.cur && self.cur == 0.0 {
            // Off and settled: keep the line primed, pass through.
            for (l, b) in self.lines.iter_mut().zip(bufs.iter_mut()) {
                for &x in b.iter() {
                    l.push(x);
                }
            }
            return;
        }
        for i in 0..n {
            if !self.fading && self.target != self.cur {
                self.next = self.target;
                self.fading = true;
                self.fade = 0.0;
            }
            for (l, b) in self.lines.iter_mut().zip(bufs.iter_mut()) {
                l.push(b[i]);
                let a = Self::read(l, self.cur);
                b[i] = if self.fading {
                    a + (Self::read(l, self.next) - a) * self.fade
                } else {
                    a
                };
            }
            if self.fading {
                self.fade += self.inc;
                if self.fade >= 1.0 {
                    self.cur = self.next;
                    self.fading = false;
                }
            }
        }
    }
}

/// The Input slot block.
pub struct InputBlock {
    channels: usize,
    headamp_db: f32,
    trim_db: f32,
    invert: bool,
    gain: OnePoleSmoother,
    delay: Option<Delay>,
    delay_on: bool,
    delay_ms: f32,
    lowcut: LowCut,
    key: Option<KeyOut>,
}

impl InputBlock {
    /// A block for `cfg` (allocates the delay line when `cfg.delay`). `key`: publish the output
    /// as this strip's key ([`crate::key`]).
    pub fn new(cfg: InputConfig, key: Option<KeyOut>) -> Self {
        let channels = cfg.channels.clamp(1, 2);
        Self {
            channels,
            headamp_db: 0.0,
            trim_db: 0.0,
            invert: false,
            gain: OnePoleSmoother::new(1.0, GAIN_TAU_S, cfg.fs),
            delay: cfg.delay.then(|| Delay::new(cfg.fs, channels)),
            delay_on: false,
            delay_ms: MIN_DELAY_MS,
            lowcut: LowCut::new(cfg.fs),
            key,
        }
    }

    fn update_gain(&mut self) {
        let g = db_to_lin(self.headamp_db + self.trim_db);
        self.gain.set_target(if self.invert { -g } else { g });
    }

    /// Current linear gain target (incl. polarity).
    pub fn gain_target(&self) -> f32 {
        self.gain.target()
    }

    /// Delay target in samples (0 = off or no delay line).
    pub fn delay_samples(&self) -> f32 {
        self.delay.as_ref().map_or(0.0, |d| d.target)
    }

    /// The low cut (for inspection).
    pub fn lowcut(&self) -> &LowCut {
        &self.lowcut
    }
}

impl StripBlock for InputBlock {
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        let (l, r) = audio.split();
        let mut bufs: [&mut [f32]; 2] = match r {
            Some(r) if self.channels > 1 => [l, r],
            _ => [l, &mut []],
        };
        let nch = if bufs[1].is_empty() { 1 } else { 2 };
        let bufs = &mut bufs[..nch];
        // gain + polarity
        if self.gain.is_settled(1e-7) {
            let g = self.gain.target();
            self.gain.reset(g);
            if g != 1.0 {
                for b in bufs.iter_mut() {
                    b.iter_mut().for_each(|x| *x *= g);
                }
            }
        } else {
            let start = self.gain;
            for b in bufs.iter_mut() {
                self.gain = start;
                for x in b.iter_mut() {
                    *x *= self.gain.tick();
                }
            }
        }
        if let Some(d) = self.delay.as_mut() {
            d.process(bufs);
        }
        self.lowcut.process(bufs);
        if let Some(k) = &self.key {
            k.publish(ctx.cycle, &bufs[0][..]);
        }
    }

    fn set_param(&mut self, p: u16, v: f32) {
        if !v.is_finite() {
            return;
        }
        match p {
            param::HEADAMP_GAIN => {
                self.headamp_db = v.clamp(-12.0, 60.0);
                self.update_gain();
            }
            param::TRIM => {
                self.trim_db = v.clamp(-18.0, 18.0);
                self.update_gain();
            }
            param::INVERT => {
                self.invert = v >= 0.5;
                self.update_gain();
            }
            param::HP_ON => self.lowcut.set_on(v >= 0.5),
            param::HP_SLOPE => {
                if let Some(s) = Slope::from_index(v.max(0.0) as u32) {
                    self.lowcut.set_slope(s);
                }
            }
            param::HPF => self.lowcut.set_freq(v),
            param::DELAY_ON | param::DELAY_TIME => {
                if p == param::DELAY_ON {
                    self.delay_on = v >= 0.5;
                } else {
                    self.delay_ms = v;
                }
                let (on, ms) = (self.delay_on, self.delay_ms);
                if let Some(d) = self.delay.as_mut() {
                    d.set(on, ms);
                }
            }
            _ => {} // PHANTOM and unknown: ignored
        }
    }

    fn reset(&mut self) {
        self.gain.reset(self.gain.target());
        if let Some(d) = self.delay.as_mut() {
            d.reset();
        }
        self.lowcut.reset();
    }
}

/// Engineering value of a decoded model value as carried by `ParamMsg::Set` (enum index, int,
/// 0/1, or the float's unit value). `None` for strings.
pub fn value_f32(v: Value) -> Option<f32> {
    match v {
        Value::Enum(i) => Some(i as f32),
        Value::Int(i) => Some(i as f32),
        Value::Bitset(b) => Some(b as f32),
        Value::Float(f) => Some(f),
        Value::Str => None,
    }
}

/// Input-slot parameter number of a model parameter: `/ch/xx/preamp/{trim, invert, hpon, hpslope,
/// hpf}`, `/ch/xx/delay/{on, time}`, `/auxin/xx/preamp/{trim, invert}`, `/mtx/xx/preamp/invert`
/// and `/headamp/NNN/{gain, phantom}` (the latter go to every strip fed by that headamp, see the
/// module doc). Other parameters -> `None`.
pub fn map_param(schema: &Schema, id: ParamId) -> Option<u16> {
    let pat = schema.pattern(schema.param_node(id)).pattern;
    let field = schema.field_name(id);
    Some(match (pat, field) {
        ("/headamp/[000-127]", "gain") => param::HEADAMP_GAIN,
        ("/headamp/[000-127]", "phantom") => param::PHANTOM,
        ("/ch/[01-32]/preamp" | "/auxin/[01-08]/preamp", "trim") => param::TRIM,
        ("/ch/[01-32]/preamp" | "/auxin/[01-08]/preamp" | "/mtx/[01-06]/preamp", "invert") => {
            param::INVERT
        }
        ("/ch/[01-32]/preamp", "hpon") => param::HP_ON,
        ("/ch/[01-32]/preamp", "hpslope") => param::HP_SLOPE,
        ("/ch/[01-32]/preamp", "hpf") => param::HPF,
        ("/ch/[01-32]/delay", "on") => param::DELAY_ON,
        ("/ch/[01-32]/delay", "time") => param::DELAY_TIME,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn ctx(n: usize) -> ProcessCtx {
        ProcessCtx {
            cycle: 1,
            block_size: n,
            sample_rate: FS as f32,
        }
    }

    fn run(b: &mut InputBlock, x: &mut [f32]) {
        let n = x.len();
        b.process(&ctx(n), &mut StripAudio::mono(x));
    }

    #[test]
    fn headamp_trim_polarity() {
        let mut b = InputBlock::new(InputConfig::channel(FS), None);
        b.set_param(param::HEADAMP_GAIN, 30.0);
        b.set_param(param::TRIM, -6.0);
        b.set_param(param::INVERT, 1.0);
        b.set_param(param::PHANTOM, 1.0);
        b.reset();
        let mut x = [0.01f32; 64];
        run(&mut b, &mut x);
        let want = -0.01 * db_to_lin(24.0);
        assert!((x[63] - want).abs() < 1e-6, "{}", x[63]);
        // clamps
        b.set_param(param::HEADAMP_GAIN, 99.0);
        b.set_param(param::TRIM, -99.0);
        b.set_param(param::INVERT, 0.0);
        assert!((b.gain_target() - db_to_lin(42.0)).abs() < 1e-3);
    }

    #[test]
    fn polarity_flip_is_smoothed() {
        let mut b = InputBlock::new(InputConfig::channel(FS), None);
        b.set_param(param::INVERT, 1.0);
        let mut x = [1.0f32; 2400];
        run(&mut b, &mut x);
        let step = x
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.01, "step {step}");
        assert!(x[2399] < -0.99);
    }

    #[test]
    fn delay_is_exact_and_ranged() {
        let mut b = InputBlock::new(InputConfig::channel(FS), None);
        b.set_param(param::DELAY_ON, 1.0);
        b.set_param(param::DELAY_TIME, 10.0);
        b.reset();
        assert_eq!(b.delay_samples(), 480.0);
        let mut x = vec![0.0f32; 1024];
        x[3] = 1.0;
        run(&mut b, &mut x);
        assert!((x[483] - 1.0).abs() < 1e-6);
        assert_eq!(x.iter().filter(|v| v.abs() > 1e-6).count(), 1);
        b.set_param(param::DELAY_TIME, 0.1);
        assert!((b.delay_samples() - 14.4).abs() < 1e-3, "0.3 ms minimum");
        b.set_param(param::DELAY_TIME, 900.0);
        assert_eq!(b.delay_samples(), 24_000.0);
        b.reset();
        let mut x = vec![0.0f32; 24_064];
        x[0] = 1.0;
        run(&mut b, &mut x);
        assert!((x[24_000] - 1.0).abs() < 1e-6);
        b.set_param(param::DELAY_ON, 0.0);
        assert_eq!(b.delay_samples(), 0.0);
        // no delay line on other strips
        let mut p = InputBlock::new(InputConfig::plain(FS, 2), None);
        p.set_param(param::DELAY_ON, 1.0);
        assert_eq!(p.delay_samples(), 0.0);
    }

    #[test]
    fn delay_change_crossfades() {
        let mut b = InputBlock::new(InputConfig::channel(FS), None);
        let sine = |i: usize| (i as f32 * 0.05).sin();
        let mut x: Vec<f32> = (0..4800).map(sine).collect();
        run(&mut b, &mut x); // off: pass-through
        assert_eq!(x[100], sine(100));
        b.set_param(param::DELAY_ON, 1.0);
        b.set_param(param::DELAY_TIME, 50.0);
        let mut y: Vec<f32> = (4800..14_400).map(sine).collect();
        run(&mut b, &mut y);
        // continuous: no step bigger than the signal slope allows (0.05/sample) plus fade slope
        let step = y
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.1, "step {step}");
        // settled after the fade: exact 2400-sample delay
        assert!((y[9000] - sine(4800 + 9000 - 2400)).abs() < 1e-4);
    }

    #[test]
    fn stereo_and_lowcut() {
        let mut b = InputBlock::new(InputConfig::plain(FS, 2), None);
        b.set_param(param::HP_ON, 1.0);
        b.set_param(param::HP_SLOPE, 0.0);
        b.set_param(param::HPF, 400.0);
        b.reset();
        assert_eq!(b.lowcut().slope(), Slope::Db12);
        let mut l = [1.0f32; 4800];
        let mut r = [-1.0f32; 4800];
        b.process(&ctx(4800), &mut StripAudio::stereo(&mut l, &mut r));
        assert!(
            l[4799].abs() < 1e-3 && r[4799].abs() < 1e-3,
            "DC removed on both"
        );
    }

    #[test]
    fn schema_mapping() {
        let s = Schema::get();
        let id = |p: &str| s.lookup_param(p).unwrap();
        assert_eq!(map_param(s, id("/ch/05/preamp/hpf")), Some(param::HPF));
        assert_eq!(
            map_param(s, id("/ch/05/preamp/hpslope")),
            Some(param::HP_SLOPE)
        );
        assert_eq!(
            map_param(s, id("/ch/32/delay/time")),
            Some(param::DELAY_TIME)
        );
        assert_eq!(map_param(s, id("/auxin/02/preamp/trim")), Some(param::TRIM));
        assert_eq!(
            map_param(s, id("/mtx/02/preamp/invert")),
            Some(param::INVERT)
        );
        assert_eq!(
            map_param(s, id("/headamp/127/gain")),
            Some(param::HEADAMP_GAIN)
        );
        assert_eq!(map_param(s, id("/ch/01/gate/thr")), None);
        // every field of the input nodes maps
        for node in [
            "/ch/01/preamp",
            "/ch/01/delay",
            "/headamp/000",
            "/auxin/01/preamp",
        ] {
            let n = s.lookup_node(node).unwrap();
            for p in s.params_of(n) {
                assert!(map_param(s, p).is_some(), "{node}/{}", s.field_name(p));
            }
        }
        assert_eq!(value_f32(Value::Enum(2)), Some(2.0));
        assert_eq!(value_f32(Value::Str), None);
    }
}
