//! `WAVD` (Wave Designer) halves: a differential-envelope transient designer after the SPL
//! Transient Designer. Forked from wing-simulator wing-blocks `models/dyn_special.rs` (`WAVE`) @
//! 957b406.
//!
//! Parameters (schema, 0-based): `WAVD` 0 `AttackA` -100..+100 %, 1 `SustainA` -100..+100 %,
//! 2 `OutGainA` -24..+24 dB, 3..5 the same for B (`HalfMap::Split(3)`; a half has positions 0..3).
//!
//! ```text
//! |x| -> fast peak follower (0.3 / 40 ms) --> slow follower of the fast one (15 / 300 ms)
//!        d = fast_dB - slow_dB
//! d > 1 dB  -> onset weight  wa = ramp((d - 1) / 8)       (attack region)
//! d < -1 dB -> decay weight  ws = ramp((-d - 1) / 4)      (sustain / tail region)
//! gain_dB = (A * wa + S * ws) * presence(fast_dB) -> 0.5 ms smoother -> VCA -> OUT GAIN (10 ms ramp)
//! ```
//!
//! * Level independent: the control signal is a difference of two dB envelopes; a steady tone has
//!   `d = 0` and passes at unity (times OUT GAIN).
//! * Knob law \[I]: `A = Attack / 100 * 15 dB`, `S = Sustain / 100 * 24 dB` (the WING WAVE ranges, whose
//!   knobs are in dB; X32 shows percent).
//! * After [`FxModel::reset`] both followers start at the first block's peak level, so a type
//!   switch onto a running signal is not mistaken for an onset (a real onset after silence is).
//! * Every time constant is an assumption (SPL publishes none); see the WING list.
//! * Attack 0, Sustain 0, OUT GAIN 0 dB pass audio bit-exact.

use x32_dsp::gain::{db_to_lin_fast, lin_to_db_fast};
use x32_dsp::smooth::one_pole_coeff;

use super::{peak, HalfWords, PeakHold};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Fast follower attack / release (s).
pub const FAST_ATT_S: f64 = 0.0003;
/// Fast follower release (s).
pub const FAST_REL_S: f64 = 0.040;
/// Slow follower attack (s).
pub const SLOW_ATT_S: f64 = 0.015;
/// Slow follower release (s).
pub const SLOW_REL_S: f64 = 0.300;
/// Dead zone of the envelope difference (dB).
pub const DEAD_DB: f32 = 1.0;
/// Difference (dB) at which the attack weight reaches 1.
pub const ATTACK_FULL_DB: f32 = 9.0;
/// Difference (dB) at which the sustain weight reaches 1.
pub const SUSTAIN_FULL_DB: f32 = 5.0;
/// No shaping below this fast-follower level (dBFS) ...
pub const FLOOR_DB: f32 = -80.0;
/// ... full shaping this many dB above it.
pub const FLOOR_RAMP_DB: f32 = 20.0;
/// Smoothing of the shaping gain (s).
pub const GAIN_SMOOTH_S: f64 = 0.0005;
/// OUT GAIN smoothing (s).
pub const OUT_SMOOTH_S: f64 = 0.010;
/// Attack knob at +-100 % (dB) \[I].
pub const ATTACK_DB: f32 = 15.0;
/// Sustain knob at +-100 % (dB) \[I].
pub const SUSTAIN_DB: f32 = 24.0;

#[inline]
fn ramp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// One `WAVD` half (one channel).
pub struct Wave {
    params: ParamBank,
    fast_att: f32,
    fast_rel: f32,
    slow_att: f32,
    slow_rel: f32,
    gain_c: f64,
    out_c: f64,
    att_db: f32,
    sust_db: f32,
    out: f64,
    out_target: f64,
    ef: f32,
    es: f32,
    g_db: f64,
    primed: bool,
    gr: f32,
    out_peak: PeakHold,
}

impl Wave {
    /// A half at `fs`.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("WAVD").expect("WAVD type");
        let c = |tau: f64| one_pole_coeff(tau, fs) as f32;
        let mut m = Self {
            params: ParamBank::half(spec),
            fast_att: c(FAST_ATT_S),
            fast_rel: c(FAST_REL_S),
            slow_att: c(SLOW_ATT_S),
            slow_rel: c(SLOW_REL_S),
            gain_c: one_pole_coeff(GAIN_SMOOTH_S, fs),
            out_c: one_pole_coeff(OUT_SMOOTH_S, fs),
            att_db: 0.0,
            sust_db: 0.0,
            out: 1.0,
            out_target: 1.0,
            ef: 0.0,
            es: 0.0,
            g_db: 0.0,
            primed: false,
            gr: 0.0,
            out_peak: PeakHold::new(fs),
        };
        m.apply();
        m.out = m.out_target;
        m
    }

    /// Current shaping gain (dB, before OUT GAIN).
    pub fn gain_db(&self) -> f32 {
        self.g_db as f32
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        self.att_db = self.params.get(0).clamp(-100.0, 100.0) / 100.0 * ATTACK_DB;
        self.sust_db = self.params.get(1).clamp(-100.0, 100.0) / 100.0 * SUSTAIN_DB;
        let g = self.params.get(2).clamp(-24.0, 24.0);
        self.out_target = if g == 0.0 {
            1.0
        } else {
            x32_dsp::gain::db_to_lin_f64(g as f64)
        };
    }

    fn run(&mut self, x: &mut [f32]) {
        let (att, sust) = (self.att_db, self.sust_db);
        let off = att == 0.0 && sust == 0.0;
        if !self.primed {
            // start both followers at the first block's level (no false onset after a reset)
            let p = peak(x);
            self.ef = p;
            self.es = p;
            self.primed = true;
        }
        if off && self.g_db == 0.0 && self.out == self.out_target && self.out == 1.0 {
            // bit-exact bypass; keep the followers tracking for a later switch-on
            for &v in x.iter() {
                self.follow(v.abs());
            }
            self.gr = 0.0;
            self.out_peak.block(peak(x), x.len());
            return;
        }
        let inv_ramp = 1.0 / FLOOR_RAMP_DB;
        let ia = 1.0 / (ATTACK_FULL_DB - DEAD_DB);
        let is = 1.0 / (SUSTAIN_FULL_DB - DEAD_DB);
        let (gc, oc, ot) = (self.gain_c, self.out_c, self.out_target);
        let mut min_g = 0.0f64;
        for v in x.iter_mut() {
            self.follow(v.abs());
            let target = if off {
                0.0
            } else {
                let ef_db = lin_to_db_fast(self.ef);
                let d = ef_db - lin_to_db_fast(self.es);
                let wa = ramp01((d - DEAD_DB) * ia);
                let ws = ramp01((-d - DEAD_DB) * is);
                let presence = ramp01((ef_db - FLOOR_DB) * inv_ramp);
                (att * wa + sust * ws) * presence
            };
            self.g_db = target as f64 + gc * (self.g_db - target as f64);
            self.out = ot + oc * (self.out - ot);
            let g = db_to_lin_fast(self.g_db as f32) as f64 * self.out;
            *v = (*v as f64 * g) as f32;
            min_g = min_g.min(self.g_db);
        }
        if (self.out - ot).abs() < 1e-7 {
            self.out = ot;
        }
        if off && self.g_db.abs() < 1e-6 {
            self.g_db = 0.0;
        }
        if self.ef < 1e-20 {
            self.ef = 0.0;
        }
        if self.es < 1e-20 {
            self.es = 0.0;
        }
        self.gr = (-min_g) as f32;
        self.out_peak.block(peak(x), x.len());
    }

    #[inline]
    fn follow(&mut self, k: f32) {
        self.ef = if k > self.ef {
            k + self.fast_att * (self.ef - k)
        } else {
            k + self.fast_rel * (self.ef - k)
        };
        // the slow follower smooths the fast one: equal for a steady signal (d = 0)
        let ef = self.ef;
        self.es = if ef > self.es {
            ef + self.slow_att * (self.es - ef)
        } else {
            ef + self.slow_rel * (self.es - ef)
        };
    }
}

impl FxModel for Wave {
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
        self.ef = 0.0;
        self.es = 0.0;
        self.g_db = 0.0;
        self.out = self.out_target;
        self.primed = false;
        self.gr = 0.0;
        self.out_peak.reset();
    }
    fn process(&mut self, l: &mut [f32], _r: &mut [f32]) {
        self.run(l);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        self.run(x);
    }
    fn gain_reduction_db(&self) -> f32 {
        self.gr.max(0.0)
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        HalfWords {
            m10: [
                x32_dsp::gain::db_to_lin_f64(self.g_db) as f32,
                self.out_peak.value(),
            ],
            m14: [0.0; 5],
        }
        .write(None, out)
    }
}
