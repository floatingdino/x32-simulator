//! `PIT` (Stereo Pitch Shifter) and `PIT2` (Dual Pitch Shifter). Forked from wing-simulator
//! wing-blocks `models/fx_pitch.rs` `PITCH` / `D-PITCH` @ 957b406; the voice engine is
//! `x32_dsp::pitch` (dual-head delay-line shifter with correlated splice points, sine shift within
//! 1 cent: X030).
//!
//! `PIT` positions: 0 `Semi` -12..+12, 1 `Cent` -50..+50, 2 `Delay` 1..500 ms (log), 3 `LoCut`
//! 10..500 Hz, 4 `HiCut` 2..20 kHz, 5 `Mix` 0..100 %. Both channels share one head schedule
//! (splices are correlated on the mono sum, so the image stays coherent); LO/HI CUT 12 dB/oct on
//! the wet path; `Mix` dry/wet.
//!
//! `PIT2` positions: 0 `Semi1`, 1 `Cent1`, 2 `Delay1`, 3 `Gain1` 0..100 %, 4 `Pan1` -100..+100,
//! 5 `Mix`, 6 `Semi2`, 7 `Cent2`, 8 `Delay2`, 9 `Gain2`, 10 `Pan2`, 11 `HiCut` 2..20 kHz. Two voices
//! from the mono sum, each with its own ratio, delay, linear gain and constant-power pan (-3 dB at
//! centre); `HiCut` (12 dB/oct) on the wet sum; `Mix` dry/wet [I: X32 manual "gain compensation"
//! not modelled].
//!
//! Ratio `2^((Semi + Cent/100)/12)`. The wet voice is delayed by `Delay` plus the shifter window
//! (between `Delay` and `Delay + ~31 ms`; at unison exactly `Delay`, min 2 samples): part of the
//! effect, the dry signal is not delayed, so `latency() = 0` ([`StereoPitch::wet_delay_range`]).
//!
//! Memory: the delay lines (500 ms + window each) live in an [`ArenaStorage`] (PIT: L and R lines,
//! the splice analysis reads their mean; PIT2: one mono line), shared with the slot's other
//! arena users in the FX rack (fx-framework.md 6). `Mix` 0 is bit-exact dry.

use x32_dsp::delay::{LineRead, Ring, RingView};
use x32_dsp::pitch::{grain_step, ratio, start_delay, ShiftCfg, Shifter, DMIN};
use x32_dsp::svf::{Svf, SvfMode};

use super::{hz, Lag, GLIDE_S, Q_BW};
use crate::fx::{ArenaStorage, FxModel, ParamBank, SlotArena, TypeSpec};

/// Longest `Delay` (ms).
pub const MAX_DELAY_MS: f64 = 500.0;

/// Mean of two ring views (the splice analysis signal of `PIT`).
struct MeanView<'a>(RingView<'a>, RingView<'a>);

impl LineRead for MeanView<'_> {
    #[inline]
    fn read_int(&self, d: usize) -> f32 {
        0.5 * (self.0.read_int(d) + self.1.read_int(d))
    }
    #[inline]
    fn read_lagrange3(&self, d: f32) -> f32 {
        0.5 * (self.0.read_lagrange3(d) + self.1.read_lagrange3(d))
    }
}

/// Ring for a voice with the longest `Delay` at `fs`.
fn ring_for(cfg: &ShiftCfg, fs: f64) -> Ring {
    Ring::new((MAX_DELAY_MS * 1e-3 * fs).ceil() as usize + cfg.span())
}

/// `Delay` (ms) in samples, at least [`DMIN`].
fn delay_samples(ms: f32, fs: f64) -> f64 {
    (ms.clamp(1.0, MAX_DELAY_MS as f32) as f64 * 1e-3 * fs).max(DMIN)
}

/// Constant-power pan, `p` in -100..100: (left, right) gains, -3 dB each at centre.
fn pan_gains(p: f32) -> (f32, f32) {
    let th = (p.clamp(-100.0, 100.0) * 0.01 + 1.0) * core::f32::consts::FRAC_PI_4;
    (th.cos(), th.sin())
}

// ---- PIT -----------------------------------------------------------------------------------------

/// `PIT` positions.
pub mod pit_pos {
    pub const SEMI: u16 = 0;
    pub const CENT: u16 = 1;
    pub const DELAY: u16 = 2;
    pub const LO_CUT: u16 = 3;
    pub const HI_CUT: u16 = 4;
    pub const MIX: u16 = 5;
}

/// Stereo Pitch Shifter.
pub struct StereoPitch {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    /// `[L ring memory | R ring memory]`.
    store: ArenaStorage,
    rings: [Ring; 2],
    seg: usize,
    cfg: ShiftCfg,
    sh: Shifter,
    ratio: f64,
    lo: f64,
    mix: Lag,
    lc: [Svf; 2],
    hc: [Svf; 2],
}

impl StereoPitch {
    /// At `fs`, defaults applied. Allocates its lines (control thread).
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("PIT").expect("PIT type");
        let cfg = ShiftCfg::harmonizer(fs);
        let ring = ring_for(&cfg, fs);
        let seg = Ring::mem_len(ring.max_delay());
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            fresh: true,
            store: ArenaStorage::new(2 * seg),
            rings: [ring; 2],
            seg,
            cfg,
            sh: Shifter::default(),
            ratio: 1.0,
            lo: DMIN,
            mix: Lag::new(1.0),
            lc: [Svf::default(); 2],
            hc: [Svf::default(); 2],
        };
        m.mix.set_tau(GLIDE_S, fs);
        m.reset();
        m
    }

    /// Delay range (samples) of the shifted voice for the current settings: `[Delay, Delay + window]`.
    pub fn wet_delay_range(&self) -> (f64, f64) {
        (self.lo, self.lo + self.cfg.win)
    }

    /// Active head delay (samples).
    pub fn head_delay(&self) -> f64 {
        self.sh.delay()
    }

    /// Current pitch ratio.
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        self.ratio = ratio(
            p.get(pit_pos::SEMI).clamp(-12.0, 12.0),
            p.get(pit_pos::CENT).clamp(-50.0, 50.0),
        );
        self.lo = delay_samples(p.get(pit_pos::DELAY), fs);
        self.mix.t = p.get(pit_pos::MIX).clamp(0.0, 100.0) * 0.01;
        let lc = hz(p.get(pit_pos::LO_CUT), 10.0, 500.0, fs);
        let hc = hz(p.get(pit_pos::HI_CUT), 2000.0, 20_000.0, fs);
        for k in 0..2 {
            self.lc[k].set(SvfMode::Highpass, fs, lc, Q_BW, 0.0);
            self.hc[k].set(SvfMode::Lowpass, fs, hc, Q_BW, 0.0);
        }
        if self.fresh {
            self.mix.snap();
            self.sh.reset(start_delay(&self.cfg, self.ratio, self.lo));
        }
    }

    fn clear(&mut self) {
        self.store.clear();
        for s in self.lc.iter_mut().chain(self.hc.iter_mut()) {
            s.reset();
        }
        self.sh.reset(start_delay(&self.cfg, self.ratio, self.lo));
    }

    fn run(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        if l.is_empty() {
            return;
        }
        if self.store.claim() {
            // the slot arena was used by another type since we last ran: start clean
            self.clear();
        }
        let (ra, lo, seg) = (self.ratio, self.lo, self.seg);
        let mem = self.store.slice();
        let (ml, mr) = mem.split_at_mut(seg);
        let mut r = r;
        for i in 0..l.len() {
            let xl = l[i];
            let xr = r.as_ref().map_or(xl, |r| r[i]);
            self.rings[0].push(ml, xl);
            self.rings[1].push(mr, xr);
            let (vl, vr) = (self.rings[0].view(ml), self.rings[1].view(mr));
            // one head schedule for both sides, splice points chosen on the mean
            grain_step(&mut self.sh, &self.cfg, &MeanView(vl, vr), ra, lo);
            let mut y = [self.sh.read(&vl), self.sh.read(&vr)];
            self.sh.advance(ra);
            for ((yk, lc), hc) in y.iter_mut().zip(&mut self.lc).zip(&mut self.hc) {
                *yk = hc.process(lc.process(*yk));
            }
            let m = self.mix.tick();
            l[i] = xl + m * (y[0] - xl);
            if let Some(r) = r.as_mut() {
                r[i] = xr + m * (y[1] - xr);
            }
        }
        self.fresh = false;
        for s in self.lc.iter_mut().chain(self.hc.iter_mut()) {
            s.flush_denormals();
        }
        self.mix.settle();
    }
}

impl FxModel for StereoPitch {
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
        if self.params.take_dirty() != 0 {
            self.apply();
        }
    }
    fn reset(&mut self) {
        self.fresh = true;
        self.apply();
        self.clear();
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, Some(r));
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x, None);
    }
    fn arena_len(&self) -> usize {
        self.store.len()
    }
    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the arena at a time).
        unsafe { self.store.attach(arena) }
    }
}

// ---- PIT2 ----------------------------------------------------------------------------------------

/// `PIT2` positions.
pub mod pit2_pos {
    pub const SEMI1: u16 = 0;
    pub const CENT1: u16 = 1;
    pub const DELAY1: u16 = 2;
    pub const GAIN1: u16 = 3;
    pub const PAN1: u16 = 4;
    pub const MIX: u16 = 5;
    pub const SEMI2: u16 = 6;
    pub const CENT2: u16 = 7;
    pub const DELAY2: u16 = 8;
    pub const GAIN2: u16 = 9;
    pub const PAN2: u16 = 10;
    pub const HI_CUT: u16 = 11;
    /// First position of voice `k` (0, 1): Semi, Cent, Delay, Gain, Pan follow.
    pub const VOICE: [u16; 2] = [SEMI1, SEMI2];
}

/// Dual Pitch Shifter (two voices, one stereo instance).
pub struct DualPitch {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    store: ArenaStorage,
    ring: Ring,
    cfg: ShiftCfg,
    sh: [Shifter; 2],
    ratio: [f64; 2],
    lo: [f64; 2],
    gl: [Lag; 2],
    gr: [Lag; 2],
    mix: Lag,
    hc: [Svf; 2],
}

impl DualPitch {
    /// At `fs`, defaults applied. Allocates its line (control thread).
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("PIT2").expect("PIT2 type");
        let cfg = ShiftCfg::harmonizer(fs);
        let ring = ring_for(&cfg, fs);
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            fresh: true,
            store: ArenaStorage::new(Ring::mem_len(ring.max_delay())),
            ring,
            cfg,
            sh: [Shifter::default(); 2],
            ratio: [1.0; 2],
            lo: [DMIN; 2],
            gl: [Lag::new(0.0); 2],
            gr: [Lag::new(0.0); 2],
            mix: Lag::new(1.0),
            hc: [Svf::default(); 2],
        };
        for l in m.gl.iter_mut().chain(m.gr.iter_mut()) {
            l.set_tau(GLIDE_S, fs);
        }
        m.mix.set_tau(GLIDE_S, fs);
        m.reset();
        m
    }

    /// Ratio of voice `k`.
    pub fn ratio(&self, k: usize) -> f64 {
        self.ratio[k]
    }

    /// Delay range (samples) of voice `k`'s shifted signal.
    pub fn wet_delay_range(&self, k: usize) -> (f64, f64) {
        (self.lo[k], self.lo[k] + self.cfg.win)
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        for k in 0..2 {
            let b = pit2_pos::VOICE[k];
            self.ratio[k] = ratio(
                p.get(b).clamp(-12.0, 12.0),
                p.get(b + 1).clamp(-50.0, 50.0),
            );
            self.lo[k] = delay_samples(p.get(b + 2), fs);
            let g = p.get(b + 3).clamp(0.0, 100.0) * 0.01;
            let (l, r) = pan_gains(p.get(b + 4));
            self.gl[k].t = g * l;
            self.gr[k].t = g * r;
        }
        self.mix.t = p.get(pit2_pos::MIX).clamp(0.0, 100.0) * 0.01;
        let hc = hz(p.get(pit2_pos::HI_CUT), 2000.0, 20_000.0, fs);
        for s in &mut self.hc {
            s.set(SvfMode::Lowpass, fs, hc, Q_BW, 0.0);
        }
        if self.fresh {
            self.mix.snap();
            for k in 0..2 {
                self.gl[k].snap();
                self.gr[k].snap();
                self.sh[k].reset(start_delay(&self.cfg, self.ratio[k], self.lo[k]));
            }
        }
    }

    fn clear(&mut self) {
        self.store.clear();
        for s in &mut self.hc {
            s.reset();
        }
        for k in 0..2 {
            self.sh[k].reset(start_delay(&self.cfg, self.ratio[k], self.lo[k]));
        }
    }

    fn run(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        if l.is_empty() {
            return;
        }
        if self.store.claim() {
            self.clear();
        }
        let mem = self.store.slice();
        let mut r = r;
        for i in 0..l.len() {
            let xl = l[i];
            let xr = r.as_ref().map_or(xl, |r| r[i]);
            self.ring.push(mem, 0.5 * (xl + xr));
            let v = self.ring.view(mem);
            let mut y = [0.0f32; 2];
            for k in 0..2 {
                grain_step(&mut self.sh[k], &self.cfg, &v, self.ratio[k], self.lo[k]);
                let s = self.sh[k].read(&v);
                self.sh[k].advance(self.ratio[k]);
                y[0] += self.gl[k].tick() * s;
                y[1] += self.gr[k].tick() * s;
            }
            let (yl, yr) = (self.hc[0].process(y[0]), self.hc[1].process(y[1]));
            let m = self.mix.tick();
            l[i] = xl + m * (yl - xl);
            if let Some(r) = r.as_mut() {
                r[i] = xr + m * (yr - xr);
            }
        }
        self.fresh = false;
        for s in &mut self.hc {
            s.flush_denormals();
        }
        for g in self.gl.iter_mut().chain(self.gr.iter_mut()) {
            g.settle();
        }
        self.mix.settle();
    }
}

impl FxModel for DualPitch {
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
        if self.params.take_dirty() != 0 {
            self.apply();
        }
    }
    fn reset(&mut self) {
        self.fresh = true;
        self.apply();
        self.clear();
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, Some(r));
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x, None);
    }
    fn arena_len(&self) -> usize {
        self.store.len()
    }
    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the arena at a time).
        unsafe { self.store.attach(arena) }
    }
}
