//! `SUB` (Sub Octaver) halves: Boss OC-2-style analog octave divider \[H]. Forked from wing-simulator
//! wing-blocks `models/fx_pitch.rs` `SUB` @ 957b406 (WING SUB has one channel and no dry / on
//! controls; the X32 type is dual with per-channel `On` and `Dry`).
//!
//! Positions of a half (schema `SUB` 0..4 = A, 5..9 = B, `HalfMap::Split(5)`): 0 `On` OFF/ON,
//! 1 `Range` LO/MID/HI, 2 `Dry` 0..100 %, 3 `Oct1` 0..100 % (one octave down), 4 `Oct2` 0..100 %
//! (two octaves down).
//!
//! DSP: the input is band-limited for tracking (25 Hz high-pass, 4th-order Butterworth low-pass at
//! the `Range` frequency: LO / MID / HI = 200 / 400 / 800 Hz \[I]); a Schmitt trigger (hysteresis
//! 10 % of the tracked envelope) clocks a flip-flop (/2) that clocks a second one (/4). As in the
//! OC-2, each square switches the polarity of the filtered signal, so the sub voices follow the
//! playing dynamics and gate themselves. Sub outputs are low-passed at the range frequency (12 dB)
//! and mixed: `y = Dry * x + Oct1 * sub1 + Oct2 * sub2` (100 % = unity) \[I]. Levels and `On` glide
//! over 20 ms; `On` OFF (settled) is bit-exact dry, as is `Dry` 100 / `Oct1` 0 / `Oct2` 0.
//! Latency 0 (filters only).

use x32_dsp::svf::{Svf, SvfMode};

use super::{Lag, GLIDE_S, Q_BW};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions of one half.
pub mod pos {
    pub const ON: u16 = 0;
    pub const RANGE: u16 = 1;
    pub const DRY: u16 = 2;
    pub const OCT1: u16 = 3;
    pub const OCT2: u16 = 4;
}

/// Positions per half.
pub const NPAR: u16 = 5;
/// Tracking / output filter frequency for `Range` LO / MID / HI \[I].
pub const RANGE_HZ: [f64; 3] = [200.0, 400.0, 800.0];
const HP_HZ: f64 = 25.0;
const HYST: f32 = 0.1;

/// One `SUB` half (one channel).
pub struct SubOctaver {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    hp: Svf,
    track: [Svf; 2],
    out1: [Svf; 2],
    out2: [Svf; 2],
    env: f32,
    env_att: f32,
    env_rel: f32,
    high: bool,
    sq1: f32,
    sq2: f32,
    on: Lag,
    dry: Lag,
    g1: Lag,
    g2: Lag,
}

impl SubOctaver {
    /// A half at `fs`, defaults applied. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("SUB").expect("SUB type");
        let c = |tau: f64| (1.0 - (-1.0 / (tau * fs)).exp()) as f32;
        let mut m = Self {
            params: ParamBank::half(spec),
            fs,
            fresh: true,
            hp: Svf::new(SvfMode::Highpass, fs, HP_HZ, Q_BW, 0.0),
            track: [Svf::default(); 2],
            out1: [Svf::default(); 2],
            out2: [Svf::default(); 2],
            env: 0.0,
            env_att: c(1e-3),
            env_rel: c(0.08),
            high: false,
            sq1: 1.0,
            sq2: 1.0,
            on: Lag::new(1.0),
            dry: Lag::new(1.0),
            g1: Lag::new(0.0),
            g2: Lag::new(0.0),
        };
        for l in [&mut m.on, &mut m.dry, &mut m.g1, &mut m.g2] {
            l.set_tau(GLIDE_S, fs);
        }
        m.reset();
        m
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        let f = RANGE_HZ[p.index(pos::RANGE).min(2)].min(fs * 0.45);
        // 4th-order Butterworth: Q 0.541, 1.307
        for (s, q) in self.track.iter_mut().zip([0.541, 1.307]) {
            s.set(SvfMode::Lowpass, fs, f, q, 0.0);
        }
        for s in self.out1.iter_mut().chain(self.out2.iter_mut()) {
            s.set(SvfMode::Lowpass, fs, f, Q_BW, 0.0);
        }
        self.on.t = if p.on(pos::ON) { 1.0 } else { 0.0 };
        self.dry.t = p.get(pos::DRY).clamp(0.0, 100.0) * 0.01;
        self.g1.t = p.get(pos::OCT1).clamp(0.0, 100.0) * 0.01;
        self.g2.t = p.get(pos::OCT2).clamp(0.0, 100.0) * 0.01;
        if self.fresh {
            for l in [&mut self.on, &mut self.dry, &mut self.g1, &mut self.g2] {
                l.snap();
            }
        }
    }

    fn clear(&mut self) {
        self.hp.reset();
        for s in self
            .track
            .iter_mut()
            .chain(self.out1.iter_mut())
            .chain(self.out2.iter_mut())
        {
            s.reset();
        }
        self.env = 0.0;
        self.high = false;
        self.sq1 = 1.0;
        self.sq2 = 1.0;
    }

    fn run(&mut self, x: &mut [f32]) {
        if !x.is_empty() {
            self.fresh = false;
        }
        if self.on.v == 0.0 && self.on.t == 0.0 {
            // off: bit-exact dry; restart the divider clean when switched on again
            if self.env != 0.0 {
                self.clear();
            }
            return;
        }
        for v in x.iter_mut() {
            let input = *v;
            let f = {
                let h = self.hp.process(input);
                let y = self.track[0].process(h);
                self.track[1].process(y)
            };
            let a = f.abs();
            let c = if a > self.env {
                self.env_att
            } else {
                self.env_rel
            };
            self.env += c * (a - self.env);
            let h = HYST * self.env + 1e-6;
            if !self.high && f > h {
                self.high = true;
                self.sq1 = -self.sq1;
                if self.sq1 > 0.0 {
                    self.sq2 = -self.sq2;
                }
            } else if self.high && f < -h {
                self.high = false;
            }
            let s1 = {
                let y = self.out1[0].process(f * self.sq1);
                self.out1[1].process(y)
            };
            let s2 = {
                let y = self.out2[0].process(f * self.sq2);
                self.out2[1].process(y)
            };
            let on = self.on.tick();
            let wet = (self.dry.tick() - 1.0) * input + self.g1.tick() * s1 + self.g2.tick() * s2;
            *v = input + on * wet;
        }
        if self.env < 1e-12 {
            self.env = 0.0;
        }
        self.hp.flush_denormals();
        for s in self
            .track
            .iter_mut()
            .chain(self.out1.iter_mut())
            .chain(self.out2.iter_mut())
        {
            s.flush_denormals();
        }
        for l in [&mut self.on, &mut self.dry, &mut self.g1, &mut self.g2] {
            l.settle();
        }
    }
}

impl FxModel for SubOctaver {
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
    fn process(&mut self, l: &mut [f32], _r: &mut [f32]) {
        self.run(l);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x);
    }
}
