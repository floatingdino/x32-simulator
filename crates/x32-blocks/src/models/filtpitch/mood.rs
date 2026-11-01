//! `FILT` (Mood Filter): Mu-Tron / Minimoog-style envelope + LFO filter. Forked from wing-simulator
//! wing-blocks `models/fx_mod.rs` `MOOD` @ 957b406 (same reference; X32 adds side-chain mode and
//! has no hold time; positions, ranges and tapers from the schema).
//!
//! Positions: 0 `Speed` 0.05..20 Hz (log), 1 `Depth` 0..100 % (LFO), 2 `Reso` 0..100 %, 3 `Base`
//! 20..15000 Hz (log), 4 `Mode` LP/HP/BP/NO(tch), 5 `Mix` 0..100 %, 6 `Wave` TRI SIN SAW SAW- RMP
//! SQU RND, 7 `Phase` 0..180 deg (R LFO offset), 8 `EnvMod` -100..+100 %, 9 `Attack` 10..250 ms,
//! 10 `Release` 10..500 ms, 11 `Drive` 0..100 %, 12 `4-Pole` 2POL/4POL, 13 `SideChain` OFF/ON.
//!
//! DSP:
//! * TPT state-variable filter (12 dB/oct) or two cascaded (24 dB/oct; the second LP/HP stage is
//!   Butterworth-damped so the resonance is not squared), LP/HP/BP/NOTCH taps cross-faded on mode
//!   changes.
//! * Cutoff `= Base * 2^(EnvMod * 6 oct * env + Depth * 5 oct * w)`, `w` the unipolar LFO shape
//!   (TRI/SIN/SAW/SAW-/RMP (= u^2)/SQU/RND = sample & hold per cycle), `env` the attack/release
//!   follower of `max(|L|, |R|)` normalised to 1.0 at -6 dBFS \[I]. Updated every 8 samples
//!   (1.5 ms smoothing), integrator gain interpolated per sample.
//! * `Reso` -> damping `k = 2 (1 - r)^1.7 - 0.03 r^16` (`r` = Reso/100): Q 0.5 at 0 %, ~4 at the
//!   default 70 %, ~30 at 90 %, and **self-oscillation** from ~95 % (k < 0) \[I]. A nonlinear damping
//!   term `KNL * band^2` (analog-style resonance compression) bounds the oscillation (~0.4 peak) and
//!   keeps high-level resonant peaks finite.
//! * `Drive` 0..100 % -> up to +24 dB into a soft clipper before the filter, partially
//!   level-compensated (`/ sqrt(gain)`) \[I].
//! * `SideChain` ON: only L is filtered and sent to both outputs; the envelope follows the R input
//!   (models.md 8.5 \[M]).
//! * `Mix` dry/wet; `Mix` 0 is bit-exact dry.

use core::f32::consts::{LN_2, PI};

use x32_dsp::detector::AhrEnvelope;
use x32_dsp::lfo::{Lfo, Rng};
use x32_dsp::shaper::soft_clip;
use x32_dsp::svf::Svf;

use super::{wrap, Lag, GLIDE_S};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions.
pub mod pos {
    pub const SPEED: u16 = 0;
    pub const DEPTH: u16 = 1;
    pub const RESO: u16 = 2;
    pub const BASE: u16 = 3;
    pub const MODE: u16 = 4;
    pub const MIX: u16 = 5;
    pub const WAVE: u16 = 6;
    pub const PHASE: u16 = 7;
    pub const ENV_MOD: u16 = 8;
    pub const ATTACK: u16 = 9;
    pub const RELEASE: u16 = 10;
    pub const DRIVE: u16 = 11;
    pub const FOUR_POLE: u16 = 12;
    pub const SIDE_CHAIN: u16 = 13;
}

/// `EnvMod` 100 % at full envelope sweeps the cutoff this many octaves \[I].
pub const ENV_OCT: f32 = 6.0;
/// `Depth` 100 % sweeps the cutoff up to this many octaves above `Base` \[I].
pub const LFO_OCT: f32 = 5.0;
/// Maximum `Drive` gain (dB) into the soft clipper \[I].
pub const DRIVE_DB: f32 = 24.0;
/// Envelope level (linear peak) that counts as full envelope (-6 dBFS) \[I].
pub const ENV_REF: f32 = 0.5;
/// Nonlinear damping coefficient (resonance compression, bounds self-oscillation).
pub const KNL: f32 = 0.2;
/// Smallest damping used to scale the band-pass tap (the BP output stays audible when the
/// filter self-oscillates; +3 dB at 90 % `Reso`) \[I].
pub const BP_FLOOR: f32 = 0.05;
/// Control period (samples) of the cutoff computation.
const CR: u32 = 8;

/// Damping `k = 1/Q` for `Reso` 0..100 % (negative = self-oscillating) \[I].
pub fn damping(reso_pct: f32) -> f32 {
    let r = reso_pct.clamp(0.0, 100.0) * 0.01;
    2.0 * (1.0 - r).powf(1.7) - 0.03 * r.powi(16)
}

/// `Wave` index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wave {
    Tri,
    Sin,
    SawUp,
    SawDown,
    Ramp,
    Square,
    Random,
}

impl Wave {
    fn from_index(i: usize) -> Self {
        match i {
            0 => Self::Tri,
            1 => Self::Sin,
            2 => Self::SawUp,
            3 => Self::SawDown,
            4 => Self::Ramp,
            5 => Self::Square,
            _ => Self::Random,
        }
    }
}

/// Unipolar (0..1) LFO shape of phase `u`; `rnd` = the held random value for [`Wave::Random`].
pub fn wave_shape(w: Wave, u: f32, rnd: f32) -> f32 {
    match w {
        Wave::Tri => 1.0 - 2.0 * (u - 0.5).abs(),
        Wave::Sin => 0.5 - 0.5 * (2.0 * PI * u).cos(),
        Wave::SawUp => u,
        Wave::SawDown => 1.0 - u,
        Wave::Ramp => u * u,
        Wave::Square => {
            if u < 0.5 {
                1.0
            } else {
                0.0
            }
        }
        Wave::Random => rnd,
    }
}

/// Seeds of the random LFO shape (L, R), restored on `reset`.
const RNG_SEEDS: [u32; 2] = [0x1234_5678, 0x9e37_79b9];

/// Mood Filter.
pub struct MoodFilter {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    svf: [[Svf; 2]; 2],
    /// Previous band output per channel / stage (nonlinear damping).
    band: [[f32; 2]; 2],
    lfo: Lfo,
    phase_off: f64,
    wave: Wave,
    side_chain: bool,
    env: AhrEnvelope,
    rng: [Rng; 2],
    rnd: [f32; 2],
    prev_u: [f32; 2],
    oct: [f32; 2],
    oct_a: f32,
    g: [f32; 2],
    g_step: [f32; 2],
    ctr: u32,
    base: Lag,
    env_amt: Lag,
    lfo_amt: Lag,
    k: Lag,
    k2: Lag,
    cl: Lag,
    cb: Lag,
    ch: Lag,
    slope: Lag,
    mix: Lag,
    drive: Lag,
    primed: bool,
    last_freq: [f32; 2],
}

impl MoodFilter {
    /// At `fs`, defaults applied. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("FILT").expect("FILT type");
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            fresh: true,
            svf: [[Svf::default(); 2]; 2],
            band: [[0.0; 2]; 2],
            lfo: Lfo::default(),
            phase_off: 0.0,
            wave: Wave::Tri,
            side_chain: false,
            env: AhrEnvelope::default(),
            rng: [Rng::new(RNG_SEEDS[0]), Rng::new(RNG_SEEDS[1])],
            rnd: [0.5; 2],
            prev_u: [0.0; 2],
            oct: [0.0; 2],
            oct_a: (1.0 - (-(CR as f64) / (0.0015 * fs)).exp()) as f32,
            g: [0.0; 2],
            g_step: [0.0; 2],
            ctr: 0,
            base: Lag::new(100f32.ln()),
            env_amt: Lag::new(0.0),
            lfo_amt: Lag::new(0.0),
            k: Lag::new(2.0),
            k2: Lag::new(2.0),
            cl: Lag::new(1.0),
            cb: Lag::new(0.0),
            ch: Lag::new(0.0),
            slope: Lag::new(1.0),
            mix: Lag::new(1.0),
            drive: Lag::new(1.0),
            primed: false,
            last_freq: [0.0; 2],
        };
        m.for_lags(|l| l.set_tau(GLIDE_S, fs));
        for l in [&mut m.cl, &mut m.cb, &mut m.ch, &mut m.slope] {
            l.set_tau(0.005, fs);
        }
        m.reset();
        m
    }

    /// Cutoff (Hz, L/R) of the last control-rate update.
    pub fn current_cutoff(&self) -> (f32, f32) {
        (self.last_freq[0], self.last_freq[1])
    }

    /// Envelope follower value normalised to 0..1 (1 = -6 dBFS peak).
    pub fn envelope(&self) -> f32 {
        self.env.normalized(ENV_REF)
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        self.lfo
            .set_rate(p.get(pos::SPEED).clamp(0.05, 20.0) as f64, fs);
        self.phase_off = (p.get(pos::PHASE).clamp(0.0, 180.0) / 360.0) as f64;
        self.wave = Wave::from_index(p.index(pos::WAVE));
        self.side_chain = p.on(pos::SIDE_CHAIN);
        self.env.set_times(
            p.get(pos::ATTACK).clamp(10.0, 250.0),
            0.0,
            p.get(pos::RELEASE).clamp(10.0, 500.0),
            fs,
        );
        self.base.t = p.get(pos::BASE).clamp(20.0, 15_000.0).ln();
        self.env_amt.t = p.get(pos::ENV_MOD).clamp(-100.0, 100.0) * 0.01;
        self.lfo_amt.t = p.get(pos::DEPTH).clamp(0.0, 100.0) * 0.01;
        let k = damping(p.get(pos::RESO));
        self.k.t = k;
        let mode = p.index(pos::MODE).min(3);
        // second stage of the 24 dB slope: Butterworth-limited for LP/HP, as the first for BP/NO
        self.k2.t = if mode < 2 {
            k.max(core::f32::consts::SQRT_2)
        } else {
            k
        };
        let (l, b, h) = match mode {
            0 => (1.0, 0.0, 0.0),
            1 => (0.0, 0.0, 1.0),
            2 => (0.0, 1.0, 0.0),
            _ => (1.0, 0.0, 1.0),
        };
        self.cl.t = l;
        self.cb.t = b;
        self.ch.t = h;
        self.slope.t = if p.on(pos::FOUR_POLE) { 1.0 } else { 0.0 };
        self.mix.t = p.get(pos::MIX).clamp(0.0, 100.0) * 0.01;
        self.drive.t = 10f32.powf(p.get(pos::DRIVE).clamp(0.0, 100.0) * 0.01 * DRIVE_DB / 20.0);
        if self.fresh {
            self.for_lags(Lag::snap);
            self.ctr = 0;
        }
    }

    fn for_lags(&mut self, f: impl Fn(&mut Lag)) {
        for l in [
            &mut self.base,
            &mut self.env_amt,
            &mut self.lfo_amt,
            &mut self.k,
            &mut self.k2,
            &mut self.cl,
            &mut self.cb,
            &mut self.ch,
            &mut self.slope,
            &mut self.mix,
            &mut self.drive,
        ] {
            f(l);
        }
    }

    /// One control-rate update of both channels' integrator gains.
    #[inline]
    fn control(&mut self, u: f64, base: f32, ea: f32, la: f32, f_hi: f32) {
        self.ctr = CR;
        let fs = self.fs as f32;
        let en = self.env.normalized(ENV_REF);
        for k in 0..2 {
            let uk = (if k == 0 { u } else { wrap(u + self.phase_off) }) as f32;
            if uk < self.prev_u[k] {
                self.rnd[k] = self.rng[k].unipolar();
            }
            self.prev_u[k] = uk;
            let w = wave_shape(self.wave, uk, self.rnd[k]);
            let target = ea * ENV_OCT * en + la * LFO_OCT * w;
            if !self.primed {
                self.oct[k] = target;
            } else {
                self.oct[k] += self.oct_a * (target - self.oct[k]);
            }
            let f = (base + self.oct[k] * LN_2).exp().clamp(20.0, f_hi);
            self.last_freq[k] = f;
            let gt = (PI * f / fs).tan();
            if !self.primed {
                self.g[k] = gt;
            }
            self.g_step[k] = (gt - self.g[k]) / CR as f32;
        }
        self.primed = true;
    }

    fn run(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        let f_hi = (0.45 * self.fs as f32).min(20_000.0);
        let use_drive = self.drive.t > 1.0001 || self.drive.v > 1.0001;
        let sc = self.side_chain;
        let mut r = r;
        for i in 0..l.len() {
            let xl = l[i];
            let xr = r.as_ref().map_or(xl, |r| r[i]);
            // side chain: L is the signal, R the envelope key
            self.env
                .tick(if sc { xr.abs() } else { xl.abs().max(xr.abs()) });
            let u = self.lfo.tick();
            let base = self.base.tick();
            let (ea, la) = (self.env_amt.tick(), self.lfo_amt.tick());
            if self.ctr == 0 {
                self.control(u, base, ea, la, f_hi);
            }
            self.ctr -= 1;
            let kd = self.k.tick();
            let kd2 = self.k2.tick();
            let (cl, cb, ch) = (self.cl.tick(), self.cb.tick(), self.ch.tick());
            let slope = self.slope.tick();
            let mix = self.mix.tick();
            let drv = self.drive.tick();
            let x = [xl, if sc { xl } else { xr }];
            let chans = if sc || r.is_none() { 1 } else { 2 };
            let mut out = [0.0f32; 2];
            for c in 0..chans {
                self.g[c] += self.g_step[c];
                let g = self.g[c];
                let mut s = x[c];
                if use_drive {
                    s = soft_clip(s * drv) / drv.sqrt();
                }
                let [s1, s2] = &mut self.svf[c];
                let [b1, b2] = &mut self.band[c];
                s1.set_g(g, kd + KNL * *b1 * *b1);
                let o = s1.tick_all(s);
                *b1 = o.band;
                let y1 = cl * o.low + cb * kd.max(BP_FLOOR) * o.band + ch * o.high;
                let y = if slope > 0.0 {
                    s2.set_g(g, kd2 + KNL * *b2 * *b2);
                    let o = s2.tick_all(y1);
                    *b2 = o.band;
                    let y2 = cl * o.low + cb * kd2.max(BP_FLOOR) * o.band + ch * o.high;
                    y1 + slope * (y2 - y1)
                } else {
                    y1
                };
                out[c] = x[c] + mix * (y - x[c]);
            }
            if chans == 1 {
                out[1] = if sc { out[0] } else { xr };
                // the R channel's state follows L's in side-chain mode (no stale state on switch)
                self.g[1] = self.g[0];
            }
            l[i] = out[0];
            if let Some(r) = r.as_mut() {
                r[i] = out[1];
            }
        }
        if !l.is_empty() {
            self.fresh = false;
        }
        if self.slope.v == 0.0 && self.slope.t == 0.0 {
            // 2-pole: the idle second stages restart clean when 4-pole comes back
            for c in 0..2 {
                self.svf[c][1].reset();
                self.band[c][1] = 0.0;
            }
        }
        for s in self.svf.iter_mut().flatten() {
            s.flush_denormals();
        }
        for b in self.band.iter_mut().flatten() {
            if b.abs() < 1e-20 {
                *b = 0.0;
            }
        }
        self.env.flush_denormals();
        self.for_lags(Lag::settle);
    }
}

impl FxModel for MoodFilter {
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
        self.lfo.reset();
        self.env.reset();
        for s in self.svf.iter_mut().flatten() {
            s.reset();
        }
        self.band = [[0.0; 2]; 2];
        self.g = [0.0; 2];
        self.g_step = [0.0; 2];
        self.oct = [0.0; 2];
        self.prev_u = [0.0; 2];
        self.rng = [Rng::new(RNG_SEEDS[0]), Rng::new(RNG_SEEDS[1])];
        self.rnd = [0.5; 2];
        self.ctr = 0;
        self.primed = false;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, Some(r));
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x, None);
    }
}
