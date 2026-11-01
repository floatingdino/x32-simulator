//! `PAN` (Tremolo / Panner). Forked from wing-simulator wing-blocks `models/fx_mod.rs` `PANNER` @
//! 957b406 (same control set; X32 positions and ranges from the schema).
//!
//! Positions: 0 `Speed` 0.05..5 Hz (log), 1 `Phase` 0..180 deg, 2 `Wave` -50..+50, 3 `Depth`
//! 0..100 %, 4 `EnvSpd` 0..100 %, 5 `EnvDepth` 0..100 %, 6 `Attack` 10..1000 ms, 7 `Hold`
//! 1..2000 ms, 8 `Release` 10..1000 ms.
//!
//! Gain per side `g = 1 - depth * (1 - w)`, `w` = unipolar skewed triangle of the LFO phase
//! (`Wave` -50 = falling saw, 0 = triangle, +50 = rising saw: `duty = 0.5 + Wave/100`; models.md
//! calls the axis "triangle <-> square", \[I]), the right LFO offset by `Phase` (0 = tremolo,
//! 180 = auto-pan: the two gains sum to `2 - depth`). The attack / hold / release envelope of
//! `max(|L|, |R|)` (full at -6 dBFS) speeds the LFO up (`EnvSpd`: up to 4x at full envelope) and
//! scales the depth (`EnvDepth` 100 %: depth follows the envelope) \[I]. Gains glide over 1 ms
//! (no zipper on the square-ish shapes), depth over 20 ms. `Depth` 0 is bit-exact dry.

use x32_dsp::detector::AhrEnvelope;
use x32_dsp::lfo::{wave, Lfo};

use super::{wrap, Lag, GLIDE_S};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions.
pub mod pos {
    pub const SPEED: u16 = 0;
    pub const PHASE: u16 = 1;
    pub const WAVE: u16 = 2;
    pub const DEPTH: u16 = 3;
    pub const ENV_SPD: u16 = 4;
    pub const ENV_DEPTH: u16 = 5;
    pub const ATTACK: u16 = 6;
    pub const HOLD: u16 = 7;
    pub const RELEASE: u16 = 8;
}

/// `EnvSpd` 100 % at full envelope multiplies the LFO rate by `1 + ENV_SPEED` \[I].
pub const ENV_SPEED: f32 = 3.0;
/// Envelope level (linear peak) that counts as full envelope (-6 dBFS) \[I].
pub const ENV_REF: f32 = 0.5;
/// Gain glide (s).
const GAIN_GLIDE_S: f64 = 0.001;

/// Tremolo / Panner.
pub struct Panner {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    lfo: Lfo,
    phase_off: f64,
    duty: f32,
    env: AhrEnvelope,
    espd: f32,
    edep: f32,
    depth: Lag,
    gain: [Lag; 2],
    primed: bool,
}

impl Panner {
    /// At `fs`, defaults applied. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("PAN").expect("PAN type");
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            fresh: true,
            lfo: Lfo::default(),
            phase_off: 0.5,
            duty: 0.5,
            env: AhrEnvelope::default(),
            espd: 0.0,
            edep: 0.0,
            depth: Lag::new(1.0),
            gain: [Lag::new(1.0); 2],
            primed: false,
        };
        m.depth.set_tau(GLIDE_S, fs);
        for g in &mut m.gain {
            g.set_tau(GAIN_GLIDE_S, fs);
        }
        m.reset();
        m
    }

    /// Current gains (L, R).
    pub fn gains(&self) -> (f32, f32) {
        (self.gain[0].v, self.gain[1].v)
    }

    /// LFO rate (Hz) without envelope speed-up.
    pub fn rate_hz(&self) -> f64 {
        self.lfo.increment() * self.fs
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        self.lfo
            .set_rate(p.get(pos::SPEED).clamp(0.05, 5.0) as f64, self.fs);
        self.phase_off = wrap((p.get(pos::PHASE).clamp(0.0, 180.0) / 360.0) as f64);
        self.duty = 0.5 + p.get(pos::WAVE).clamp(-50.0, 50.0) * 0.01;
        self.env.set_times(
            p.get(pos::ATTACK).clamp(10.0, 1000.0),
            p.get(pos::HOLD).clamp(1.0, 2000.0),
            p.get(pos::RELEASE).clamp(10.0, 1000.0),
            self.fs,
        );
        self.espd = p.get(pos::ENV_SPD).clamp(0.0, 100.0) * 0.01;
        self.edep = p.get(pos::ENV_DEPTH).clamp(0.0, 100.0) * 0.01;
        self.depth.t = p.get(pos::DEPTH).clamp(0.0, 100.0) * 0.01;
        if self.fresh {
            self.depth.snap();
        }
    }

    fn run(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        let base_inc = self.lfo.increment();
        let (espd, edep, duty) = (self.espd, self.edep, self.duty);
        let mut r = r;
        for i in 0..l.len() {
            let xl = l[i];
            let xr = r.as_ref().map_or(xl, |r| r[i]);
            self.env.tick(xl.abs().max(xr.abs()));
            let en = self.env.normalized(ENV_REF);
            let inc = base_inc * (1.0 + (ENV_SPEED * espd * en) as f64);
            let u = self.lfo.tick_with(inc);
            let dep = self.depth.tick() * ((1.0 - edep) + edep * en);
            for (k, uk) in [(0usize, u), (1, wrap(u + self.phase_off))] {
                let w = wave::unipolar(wave::skew(uk as f32, duty));
                self.gain[k].t = 1.0 - dep * (1.0 - w);
            }
            if !self.primed {
                self.primed = true;
                self.gain[0].snap();
                self.gain[1].snap();
            }
            let gl = self.gain[0].tick();
            let gr = self.gain[1].tick();
            l[i] = xl * gl;
            if let Some(r) = r.as_mut() {
                r[i] = xr * gr;
            }
        }
        // restore the base rate (tick_with overwrote it)
        self.lfo.set_rate(base_inc * self.fs, self.fs);
        if !l.is_empty() {
            self.fresh = false;
        }
        self.env.flush_denormals();
        self.depth.settle();
        for g in &mut self.gain {
            g.settle();
        }
    }
}

impl FxModel for Panner {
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
        self.primed = false;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, Some(r));
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x, None);
    }
}
