//! `ROTA` (Rotary Speaker): Leslie 122/147 model. Forked from wing-simulator wing-blocks
//! `models/fx_mod.rs` `ROTARY` @ 957b406 (same reference; the X32 has one `Accel` for both rotors
//! and separate `Stop` / `Fast` switches instead of WING's STOP/SLOW/FAST selector).
//!
//! Positions: 0 `LoSpeed` 0.1..4 Hz (log), 1 `HiSpeed` 2..10 Hz (log), 2 `Accel` 0..100 %,
//! 3 `Distance` 0..100 %, 4 `Balance` -100 (drum only) .. +100 (horn only), 5 `Mix` 0..100 %,
//! 6 `Stop` RUN/STOP, 7 `Fast` SLOW/FAST.
//!
//! DSP: mono sum -> 800 Hz crossover (12 dB/oct) into horn (treble) and drum (bass). Each rotor has
//! its own speed with inertia: a one-pole towards the setpoint, spin-down [`DECEL`] x slower than
//! spin-up; time constants from `Accel` ([`time_constants`]: horn 0.25..2.75 s, drum 0.8..8.8 s
//! \[I]). Setpoints: `Stop` = 0 (both rotors coast to a halt), else `HiSpeed` (`Fast`) or
//! `LoSpeed` for the horn and [`DRUM_RATIO`] x that for the drum (Leslie chorale/tremolo ratios).
//! Doppler: a delay read modulated by the rotor angle (horn radius 15 cm = +-0.44 ms, drum
//! +-0.15 ms \[I]); amplitude modulation and, for the horn, a beaming low-pass that closes when the
//! horn faces away. Two mics on opposite sides give the stereo image; `Distance` reduces the AM
//! depth and narrows the image \[I]. Cabinet colour: horn driver roll-off (7 kHz), drum port bump
//! (90 Hz). `Mix` 0 is bit-exact dry.

use core::f32::consts::TAU;

use x32_dsp::delay::DelayLine;
use x32_dsp::svf::{Svf, SvfMode};

use super::{wrap, Lag, GLIDE_S, Q_BW};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions.
pub mod pos {
    pub const LO_SPEED: u16 = 0;
    pub const HI_SPEED: u16 = 1;
    pub const ACCEL: u16 = 2;
    pub const DISTANCE: u16 = 3;
    pub const BALANCE: u16 = 4;
    pub const MIX: u16 = 5;
    pub const STOP: u16 = 6;
    pub const FAST: u16 = 7;
}

/// Horn / drum crossover (Leslie 122 passive crossover).
pub const XOVER_HZ: f64 = 800.0;
/// Horn Doppler swing: 15 cm horn radius at 343 m/s.
pub const HORN_DOPPLER_MS: f32 = 0.15 / 343.0 * 1000.0;
/// Drum (rotating baffle) effective Doppler swing \[I].
pub const DRUM_DOPPLER_MS: f32 = 0.15;
/// Drum setpoint relative to the horn (Leslie chorale 0.67/0.83 Hz, tremolo 5.7/6.75 Hz).
pub const DRUM_RATIO: f64 = 0.85;
/// Spin-down is slower than spin-up by this factor \[I].
pub const DECEL: f64 = 1.6;
const BASE_MS: f32 = 1.0;

/// Spin-up time constants (horn, drum) in seconds for `Accel` 0..100 % \[I]: horn 2.75..0.25 s,
/// drum 8.8..0.8 s.
pub fn time_constants(accel_pct: f32) -> (f64, f64) {
    let a = 1.0 - accel_pct.clamp(0.0, 100.0) as f64 * 0.01;
    (0.25 + a * 2.5, 0.8 + a * 8.0)
}

/// Rotary speaker.
pub struct Rotary {
    params: ParamBank,
    fs: f64,
    fresh: bool,
    horn_line: DelayLine,
    drum_line: DelayLine,
    xo_lp: Svf,
    xo_hp: Svf,
    horn_lp: Svf,
    drum_body: Svf,
    beam: [f32; 2],
    horn_target: f64,
    horn_speed: f64,
    drum_speed: f64,
    horn_phase: f64,
    drum_phase: f64,
    /// Horn up / down, drum up / down one-pole coefficients.
    coefs: [f64; 4],
    mix: Lag,
    horn_g: Lag,
    drum_g: Lag,
    am_h: Lag,
    am_d: Lag,
    blend: Lag,
}

impl Rotary {
    /// At `fs`, defaults applied. Allocates (control thread).
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("ROTA").expect("ROTA type");
        let n = ((BASE_MS + HORN_DOPPLER_MS) as f64 * 1e-3 * fs).ceil() as usize + 8;
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            fresh: true,
            horn_line: DelayLine::new(n),
            drum_line: DelayLine::new(n),
            xo_lp: Svf::new(SvfMode::Lowpass, fs, XOVER_HZ, Q_BW, 0.0),
            xo_hp: Svf::new(SvfMode::Highpass, fs, XOVER_HZ, Q_BW, 0.0),
            horn_lp: Svf::new(SvfMode::Lowpass, fs, 7000.0f64.min(0.45 * fs), 0.9, 0.0),
            drum_body: Svf::new(SvfMode::Bell, fs, 90.0, 1.0, 2.0),
            beam: [0.0; 2],
            horn_target: 0.0,
            horn_speed: 0.0,
            drum_speed: 0.0,
            horn_phase: 0.0,
            drum_phase: 0.25,
            coefs: [1.0; 4],
            mix: Lag::new(1.0),
            horn_g: Lag::new(1.0),
            drum_g: Lag::new(1.0),
            am_h: Lag::new(0.8),
            am_d: Lag::new(0.5),
            blend: Lag::new(0.0),
        };
        m.for_lags(|l| l.set_tau(GLIDE_S, fs));
        m.reset();
        m
    }

    /// Current rotor speeds (horn, drum) in Hz.
    pub fn rotor_speeds(&self) -> (f64, f64) {
        (self.horn_speed, self.drum_speed)
    }

    /// Horn setpoint (Hz) of the staged switches.
    pub fn horn_setpoint(&self) -> f64 {
        self.horn_target
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        let (th, td) = time_constants(p.get(pos::ACCEL));
        let c = |tau: f64| 1.0 - (-1.0 / (tau * fs)).exp();
        self.coefs = [c(th), c(th * DECEL), c(td), c(td * DECEL)];
        self.horn_target = if p.on(pos::STOP) {
            0.0
        } else if p.on(pos::FAST) {
            p.get(pos::HI_SPEED).clamp(2.0, 10.0) as f64
        } else {
            p.get(pos::LO_SPEED).clamp(0.1, 4.0) as f64
        };
        let bal = p.get(pos::BALANCE).clamp(-100.0, 100.0) * 0.01;
        self.horn_g.t = (1.0 + bal).min(1.0);
        self.drum_g.t = (1.0 - bal).min(1.0);
        self.mix.t = p.get(pos::MIX).clamp(0.0, 100.0) * 0.01;
        let d = p.get(pos::DISTANCE).clamp(0.0, 100.0) * 0.01;
        self.am_h.t = 0.8 + (0.35 - 0.8) * d;
        self.am_d.t = 0.5 + (0.2 - 0.5) * d;
        self.blend.t = 0.35 * d;
        if self.fresh {
            self.for_lags(Lag::snap);
            // a freshly selected rotary starts at its setpoint
            self.horn_speed = self.horn_target;
            self.drum_speed = self.horn_target * DRUM_RATIO;
        }
    }

    fn for_lags(&mut self, f: impl Fn(&mut Lag)) {
        for l in [
            &mut self.mix,
            &mut self.horn_g,
            &mut self.drum_g,
            &mut self.am_h,
            &mut self.am_d,
            &mut self.blend,
        ] {
            f(l);
        }
    }

    fn run(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        let fs = self.fs;
        let inv_fs = 1.0 / fs;
        let ms = (fs * 1e-3) as f32;
        let base = BASE_MS * ms;
        let (hr, dr) = (HORN_DOPPLER_MS * ms, DRUM_DOPPLER_MS * ms);
        let ht = self.horn_target;
        let dt = ht * DRUM_RATIO;
        let [hu, hd, du, dd] = self.coefs;
        let w_scale = TAU / fs as f32;
        let mut r = r;
        for i in 0..l.len() {
            let xl = l[i];
            let xr = r.as_ref().map_or(xl, |r| r[i]);
            let m = 0.5 * (xl + xr);
            let lo = self.drum_body.process(self.xo_lp.process(m));
            let hi = self.horn_lp.process(self.xo_hp.process(m));
            self.horn_line.push(hi);
            self.drum_line.push(lo);
            self.horn_speed += (ht - self.horn_speed) * if ht > self.horn_speed { hu } else { hd };
            self.drum_speed += (dt - self.drum_speed) * if dt > self.drum_speed { du } else { dd };
            self.horn_phase = wrap(self.horn_phase + self.horn_speed * inv_fs);
            self.drum_phase = wrap(self.drum_phase + self.drum_speed * inv_fs);
            let ch = (TAU * self.horn_phase as f32).cos();
            let cd = (TAU * self.drum_phase as f32).cos();
            let (hg, dg) = (self.horn_g.tick(), self.drum_g.tick());
            let (amh, amd) = (self.am_h.tick(), self.am_d.tick());
            let mut wet = [0.0f32; 2];
            for (k, sgn) in [(0usize, 1.0f32), (1, -1.0)] {
                // mic k faces the rotor at angle 0 (L) / pi (R): facing = closest = shortest path
                let c = sgn * ch;
                let h = self.horn_line.read_lagrange3(base - hr * c);
                // horn beaming: brighter when the mouth faces the mic (3..12 kHz one-pole)
                let f = 3000.0 * (1.0 + 3.0 * (0.5 + 0.5 * c));
                let w = f * w_scale;
                self.beam[k] += w / (1.0 + w) * (h - self.beam[k]);
                let h = self.beam[k] * (1.0 - amh * (0.5 - 0.5 * c));
                let c = sgn * cd;
                let d =
                    self.drum_line.read_lagrange3(base - dr * c) * (1.0 - amd * (0.5 - 0.5 * c));
                wet[k] = hg * h + dg * d;
            }
            let b = self.blend.tick();
            let (wl, wr) = (
                wet[0] + b * (wet[1] - wet[0]),
                wet[1] + b * (wet[0] - wet[1]),
            );
            let mix = self.mix.tick();
            l[i] = xl + mix * (wl - xl);
            if let Some(r) = r.as_mut() {
                r[i] = xr + mix * (wr - xr);
            }
        }
        if !l.is_empty() {
            self.fresh = false;
        }
        for s in [
            &mut self.xo_lp,
            &mut self.xo_hp,
            &mut self.horn_lp,
            &mut self.drum_body,
        ] {
            s.flush_denormals();
        }
        for b in &mut self.beam {
            if b.abs() < 1e-15 {
                *b = 0.0;
            }
        }
        if self.horn_speed < 1e-9 {
            self.horn_speed = 0.0;
        }
        if self.drum_speed < 1e-9 {
            self.drum_speed = 0.0;
        }
        self.for_lags(Lag::settle);
    }
}

impl FxModel for Rotary {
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
        self.horn_line.reset();
        self.drum_line.reset();
        for s in [
            &mut self.xo_lp,
            &mut self.xo_hp,
            &mut self.horn_lp,
            &mut self.drum_body,
        ] {
            s.reset();
        }
        self.beam = [0.0; 2];
        self.horn_phase = 0.0;
        self.drum_phase = 0.25;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, Some(r));
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x, None);
    }
}
