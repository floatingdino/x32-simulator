//! Channel gate (X032, [`x32_engine::strip::Slot::Gate`], `/ch/xx/gate` + `/ch/xx/gate/filter`):
//! EXP2 / EXP3 / EXP4 / GATE / DUCK with threshold, range, attack, hold, release, key source and
//! key filter (models.md §3).
//!
//! Adapted from wing-simulator wing-blocks `gate.rs` @ 957b406: WING's `xseries_gate` /
//! `xseries_ducker` are the X32 algorithm carried over (X006 wing-reuse.md). Differences for the
//! X32: modes EXP2/3/4 instead of a ratio enum, `range` 3..60 dB with no "infinite" step, no
//! ACCENT, DUCK engages at `key >= thr`, the X32 key filter and `keysrc` (`crate::key`).
//!
//! # Static law (exact, X007 `Cdyngraph::setGateDiag`, `data/reference-curves/gate-static.json`)
//!
//! With key level `k` (dB) and threshold `thr`: at or above `thr` the gate is open (0 dB); below,
//! EXPn: gain `max((n - 1)(k - thr), -range)` (`out = max(thr + n(in - thr), in - range)`),
//! GATE: `-range`. DUCK: `-range` at or above `thr`, else 0 dB. The comparison is done in the
//! linear domain (`env >= 10^(thr/20)`) and the expander gain as `(env/thr_lin)^(n-1)` (n integer:
//! plain multiplications), so the static curve is exact.
//!
//! # Ballistics (WING xseries lineage \[I]: X32-Edit has no time constants, X007 §4; hardware
//! check proposed)
//!
//! - Detector: instant-attack peak follower on `|key|` (max over channels), release one-pole with
//!   WING's 40 Hz bilinear corner (tau ~3.98 ms, [`DETECTOR_RELEASE_MS`]).
//! - Open / hold: the gate is *engaged* (open; DUCK: ducking) while `env >= thr`; when the key
//!   falls below, it stays engaged for `hold` ms, then disengages.
//! - Attack: the linear gain rises towards its target as a one-pole whose **10-90 % time is
//!   `attack`** (`1 - exp(-ln 9 * 1000 / (att fs))`; 0 ms = instant).
//! - Release: GATE = **linear ramp of the linear gain**, full scale (1 -> 0) in `release`, stopping
//!   at the floor; EXPn = one-pole with 10-90 % time `release`.
//! - DUCK: ducking (falling) one-pole with 10-90 % time `attack`, recovery (rising) with
//!   `release`; hold keeps it ducked.
//!
//! `on` OFF cross-fades to unity over a 5 ms one-pole (detector keeps running, so switching on
//! starts from the right state). Parameter changes need no extra smoothing: the gain only moves at
//! the attack/release rates.
//!
//! # Key
//!
//! `keysrc` 0 keys from the gate's own input (no latency); 1..=64 reads that source's published
//! key from the [`KeyBank`] one block late ([`crate::key`]). The key filter
//! ([`crate::key::KeyFilter`]) runs on the key only. [`GateBlock::key_signal`] is the filtered key
//! of the last block (key solo / "Keysolo" listen, for the monitor task).
//!
//! Telemetry: `kind::GAIN_REDUCTION_DB` (>= 0) once per poll.

use x32_dsp::gain::db_to_lin;
use x32_dsp::OnePoleSmoother;
use x32_engine::params::telemetry_kind as kind;
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::{ProcessCtx, TelemetryWriter};
use x32_model::{ParamId, Schema};

use crate::key::{keysrc_index, KeyBank, KeyFilter, KeyFilterType, KeyIn};

/// Detector release time constant (ms): a 40 Hz one-pole, 1000 / (2 pi 40).
pub const DETECTOR_RELEASE_MS: f64 = 3.978_873_6;
/// Gain-reduction value reported for silence floors (meters).
pub const GR_MAX_DB: f32 = 120.0;
/// ln 9: 10-90 % time constant factor.
const LN9: f64 = 2.197_224_577_336_219_6;
const ON_TAU_S: f64 = 0.005;

/// Parameter numbers of the Gate slot (values in engineering units).
pub mod param {
    /// `gate/on`, 0/1.
    pub const ON: u16 = 0;
    /// `gate/mode`, enum index (EXP2 EXP3 EXP4 GATE DUCK).
    pub const MODE: u16 = 1;
    /// `gate/thr`, dB (-80..0).
    pub const THR: u16 = 2;
    /// `gate/range`, dB (3..60).
    pub const RANGE: u16 = 3;
    /// `gate/attack`, ms (0..120).
    pub const ATTACK: u16 = 4;
    /// `gate/hold`, ms (0.02..2000).
    pub const HOLD: u16 = 5;
    /// `gate/release`, ms (5..4000).
    pub const RELEASE: u16 = 6;
    /// `gate/keysrc`, int 0..64.
    pub const KEYSRC: u16 = 7;
    /// `gate/filter/on`, 0/1.
    pub const FILTER_ON: u16 = 8;
    /// `gate/filter/type`, enum index (LC6 LC12 HC6 HC12 1.0 2.0 3.0 5.0 10.0).
    pub const FILTER_TYPE: u16 = 9;
    /// `gate/filter/f`, Hz (20..20000).
    pub const FILTER_F: u16 = 10;
}

/// `gate/mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GateMode {
    /// Downward expander 1:2.
    Exp2,
    /// 1:3.
    Exp3,
    /// 1:4.
    Exp4,
    /// Gate (attenuate by `range` below threshold).
    #[default]
    Gate,
    /// Ducker (attenuate by `range` at or above threshold).
    Duck,
}

impl GateMode {
    /// From the schema enum index.
    pub fn from_index(i: u32) -> Option<Self> {
        [Self::Exp2, Self::Exp3, Self::Exp4, Self::Gate, Self::Duck]
            .get(i as usize)
            .copied()
    }

    /// Expansion ratio `n` for EXPn.
    pub fn ratio(self) -> Option<u32> {
        match self {
            Self::Exp2 => Some(2),
            Self::Exp3 => Some(3),
            Self::Exp4 => Some(4),
            _ => None,
        }
    }
}

/// Gate parameters in engineering units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateParams {
    pub on: bool,
    pub mode: GateMode,
    /// -80..0 dB.
    pub thr_db: f32,
    /// 3..60 dB.
    pub range_db: f32,
    /// 0..120 ms.
    pub attack_ms: f32,
    /// 0.02..2000 ms.
    pub hold_ms: f32,
    /// 5..4000 ms.
    pub release_ms: f32,
}

impl Default for GateParams {
    /// Off, GATE, -80 dB, 60 dB, 0 / 0.02 / 5 ms (placeholder; scene recall sets every field).
    fn default() -> Self {
        Self {
            on: false,
            mode: GateMode::Gate,
            thr_db: -80.0,
            range_db: 60.0,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: 5.0,
        }
    }
}

impl GateParams {
    pub fn clamped(mut self) -> Self {
        self.thr_db = self.thr_db.clamp(-80.0, 0.0);
        self.range_db = self.range_db.clamp(3.0, 60.0);
        self.attack_ms = self.attack_ms.clamp(0.0, 120.0);
        self.hold_ms = self.hold_ms.clamp(0.02, 2000.0);
        self.release_ms = self.release_ms.clamp(5.0, 4000.0);
        self
    }

    /// The exact static law (X007): gain in dB for a steady key level `k_db`.
    pub fn static_gain_db(&self, k_db: f32) -> f32 {
        let p = self.clamped();
        match p.mode {
            GateMode::Duck => {
                if k_db >= p.thr_db {
                    -p.range_db
                } else {
                    0.0
                }
            }
            _ if k_db >= p.thr_db => 0.0,
            GateMode::Gate => -p.range_db,
            m => ((m.ratio().unwrap_or(2) - 1) as f32 * (k_db - p.thr_db)).max(-p.range_db),
        }
    }
}

/// Per-sample one-pole step for a 10-90 % time of `ms` (1 = instant).
fn ten_ninety(ms: f32, fs: f64) -> f64 {
    if ms <= 0.0 {
        1.0
    } else {
        1.0 - (-LN9 * 1000.0 / (fs * ms as f64)).exp()
    }
}

/// The Gate slot block (mono or stereo-linked).
pub struct GateBlock {
    fs: f64,
    p: GateParams,
    keysrc: i32,
    // derived
    thr_lin: f32,
    floor: f64,
    up_c: f64,
    down_c: f64,
    /// Linear decrement per sample (GATE release), 0 = one-pole.
    down_lin: f64,
    hold_samples: u32,
    env_rel: f32,
    // state
    env: f32,
    gain: f64,
    engaged: bool,
    hold_ctr: u32,
    on_mix: OnePoleSmoother,
    filter: KeyFilter,
    key_in: Option<KeyIn>,
    key: Box<[f32]>,
    key_len: usize,
    gr_peak: f32,
}

impl GateBlock {
    /// A gate for `fs` processing blocks of up to `max_block` samples (longer blocks are
    /// processed in chunks). `bank`: external key sources (`None`: `keysrc` is ignored).
    pub fn new(fs: f64, max_block: usize, bank: Option<KeyBank>) -> Self {
        let t = (core::f64::consts::PI * 40.0 / fs).tan();
        let mut g = Self {
            fs,
            p: GateParams::default(),
            keysrc: 0,
            thr_lin: 0.0,
            floor: 0.0,
            up_c: 1.0,
            down_c: 1.0,
            down_lin: 0.0,
            hold_samples: 0,
            env_rel: ((1.0 - t) / (1.0 + t)) as f32,
            env: 0.0,
            gain: 1.0,
            engaged: false,
            hold_ctr: 0,
            on_mix: OnePoleSmoother::new(0.0, ON_TAU_S, fs),
            filter: KeyFilter::new(fs),
            key_in: bank.map(KeyIn::new),
            key: vec![0.0; max_block.max(1)].into_boxed_slice(),
            key_len: 0,
            gr_peak: 0.0,
        };
        g.set_params(GateParams::default());
        g.reset();
        g
    }

    /// Current parameters.
    pub fn params(&self) -> &GateParams {
        &self.p
    }

    /// Apply a full parameter set (RT-safe).
    pub fn set_params(&mut self, p: GateParams) {
        let p = p.clamped();
        self.p = p;
        self.on_mix.set_target(if p.on { 1.0 } else { 0.0 });
        self.thr_lin = db_to_lin(p.thr_db);
        self.floor = db_to_lin(-p.range_db) as f64;
        let fs = self.fs;
        match p.mode {
            GateMode::Duck => {
                self.up_c = ten_ninety(p.release_ms, fs);
                self.down_c = ten_ninety(p.attack_ms, fs);
                self.down_lin = 0.0;
            }
            GateMode::Gate => {
                self.up_c = ten_ninety(p.attack_ms, fs);
                self.down_c = 0.0;
                self.down_lin = 1000.0 / (fs * p.release_ms as f64);
            }
            _ => {
                self.up_c = ten_ninety(p.attack_ms, fs);
                self.down_c = ten_ninety(p.release_ms, fs);
                self.down_lin = 0.0;
            }
        }
        self.hold_samples = (p.hold_ms as f64 * 1e-3 * fs).round() as u32;
        self.gain = self.gain.clamp(self.floor, 1.0);
    }

    /// `keysrc` (0..64).
    pub fn set_keysrc(&mut self, k: i32) {
        self.keysrc = k;
        if let Some(ki) = self.key_in.as_mut() {
            ki.route(keysrc_index(k));
        }
    }

    /// The key filter.
    pub fn filter_mut(&mut self) -> &mut KeyFilter {
        &mut self.filter
    }

    /// Current gain in dB (0 = open / not ducking).
    pub fn gain_db(&self) -> f32 {
        if self.gain <= 0.0 {
            -GR_MAX_DB
        } else {
            ((20.0 * self.gain.log10()) as f32).max(-GR_MAX_DB)
        }
    }

    /// GATE/EXP: open or holding. DUCK: ducking or holding.
    pub fn is_engaged(&self) -> bool {
        self.engaged
    }

    /// Filtered key of the last processed chunk (key solo).
    pub fn key_signal(&self) -> &[f32] {
        &self.key[..self.key_len]
    }

    fn idle_gain(&self) -> f64 {
        match self.p.mode {
            GateMode::Duck => 1.0,
            _ => self.floor,
        }
    }

    fn chunk(&mut self, cycle: u64, off: usize, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let n = l.len();
        let key = &mut self.key[..n];
        let external = off == 0 && self.key_in.as_ref().is_some_and(|k| k.read(cycle, key));
        if !external {
            if off != 0 && self.key_in.as_ref().is_some_and(|k| k.source().is_some()) {
                // External keys are one engine block; a longer test block reads silence after it.
                key.fill(0.0);
            } else {
                match r.as_deref() {
                    Some(r) => {
                        for ((k, &a), &b) in key.iter_mut().zip(l.iter()).zip(r) {
                            *k = if a.abs() >= b.abs() { a } else { b };
                        }
                    }
                    None => key.copy_from_slice(l),
                }
            }
        }
        self.key_len = n;
        self.filter.process(&mut self.key[..n]);

        let p = self.p;
        let ratio = p.mode.ratio();
        let duck = p.mode == GateMode::Duck;
        let thr = self.thr_lin;
        let inv_thr = if thr > 0.0 { 1.0 / thr as f64 } else { 0.0 };
        let floor = self.floor;
        let mut gr_min = 1.0f64;
        for i in 0..n {
            let k = self.key[i].abs();
            self.env = if k >= self.env {
                k
            } else {
                self.env * self.env_rel
            };
            if self.env >= thr {
                self.engaged = true;
                self.hold_ctr = self.hold_samples;
            } else if self.engaged {
                if self.hold_ctr > 0 {
                    self.hold_ctr -= 1;
                } else {
                    self.engaged = false;
                }
            }
            let target = if duck {
                if self.engaged {
                    floor
                } else {
                    1.0
                }
            } else if self.engaged {
                1.0
            } else {
                match ratio {
                    None => floor,
                    Some(nr) => {
                        let x = self.env as f64 * inv_thr;
                        let g = match nr {
                            2 => x,
                            3 => x * x,
                            _ => x * x * x,
                        };
                        g.clamp(floor, 1.0)
                    }
                }
            };
            let g = self.gain;
            self.gain = if target > g {
                g + (target - g) * self.up_c
            } else if self.down_lin > 0.0 {
                (g - self.down_lin).max(target)
            } else {
                g + (target - g) * self.down_c
            };
            if (target - self.gain).abs() < 1e-9 {
                self.gain = target;
            }
            let m = self.on_mix.tick() as f64;
            let eff = 1.0 + m * (self.gain - 1.0);
            gr_min = gr_min.min(eff);
            let e = eff as f32;
            l[i] *= e;
            if let Some(r) = r.as_deref_mut() {
                r[i] *= e;
            }
        }
        let gr = if gr_min <= 0.0 {
            GR_MAX_DB
        } else {
            (-20.0 * gr_min.log10()).min(GR_MAX_DB as f64) as f32
        };
        self.gr_peak = self.gr_peak.max(gr);
    }
}

impl StripBlock for GateBlock {
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        if !self.p.on && self.on_mix.is_settled(1e-7) && self.on_mix.value() == 0.0 {
            // Off: run nothing but keep the gain state where the idle state puts it.
            self.on_mix.reset(0.0);
            self.gain = self.idle_gain();
            self.engaged = false;
            self.env = 0.0;
            self.key_len = 0;
            return;
        }
        if self.on_mix.is_settled(1e-7) {
            self.on_mix.reset(self.on_mix.target());
        }
        let (l, mut r) = audio.split();
        let chunk = self.key.len();
        let mut start = 0;
        while start < l.len() {
            let end = (start + chunk).min(l.len());
            let rr = r.as_deref_mut().map(|r| &mut r[start..end]);
            self.chunk(ctx.cycle, start, &mut l[start..end], rr);
            start = end;
        }
    }

    fn key_signal(&self) -> Option<&[f32]> {
        // the strip's key-solo tap (X038); empty while the gate is off
        (self.key_len > 0).then(|| GateBlock::key_signal(self))
    }

    fn set_param(&mut self, p: u16, v: f32) {
        if !v.is_finite() {
            return;
        }
        let mut gp = self.p;
        match p {
            param::ON => gp.on = v >= 0.5,
            param::MODE => match GateMode::from_index(v.max(0.0) as u32) {
                Some(m) => gp.mode = m,
                None => return,
            },
            param::THR => gp.thr_db = v,
            param::RANGE => gp.range_db = v,
            param::ATTACK => gp.attack_ms = v,
            param::HOLD => gp.hold_ms = v,
            param::RELEASE => gp.release_ms = v,
            param::KEYSRC => return self.set_keysrc(v as i32),
            param::FILTER_ON => return self.filter.set_on(v >= 0.5),
            param::FILTER_TYPE => {
                if let Some(t) = KeyFilterType::from_index(v.max(0.0) as u32) {
                    self.filter.set_type(t);
                }
                return;
            }
            param::FILTER_F => return self.filter.set_freq(v),
            _ => return,
        }
        let was_on = self.p.on;
        let mode_changed = gp.mode != self.p.mode;
        self.set_params(gp);
        if mode_changed || (!was_on && gp.on) {
            self.gain = self.idle_gain();
            self.engaged = false;
            self.hold_ctr = 0;
        }
    }

    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        out.push(block, kind::GAIN_REDUCTION_DB, self.gr_peak);
        self.gr_peak = 0.0;
    }

    fn reset(&mut self) {
        self.env = 0.0;
        self.engaged = false;
        self.hold_ctr = 0;
        self.gain = self.idle_gain();
        self.on_mix.reset(self.on_mix.target());
        self.filter.reset();
        self.key_len = 0;
        self.gr_peak = 0.0;
    }
}

/// Gate-slot parameter number of a model parameter: `/ch/xx/gate/{on, mode, thr, range, attack,
/// hold, release, keysrc}` and `/ch/xx/gate/filter/{on, type, f}`. Other parameters -> `None`.
pub fn map_param(schema: &Schema, id: ParamId) -> Option<u16> {
    let pat = schema.pattern(schema.param_node(id)).pattern;
    let field = schema.field_name(id);
    Some(match (pat, field) {
        ("/ch/[01-32]/gate", "on") => param::ON,
        ("/ch/[01-32]/gate", "mode") => param::MODE,
        ("/ch/[01-32]/gate", "thr") => param::THR,
        ("/ch/[01-32]/gate", "range") => param::RANGE,
        ("/ch/[01-32]/gate", "attack") => param::ATTACK,
        ("/ch/[01-32]/gate", "hold") => param::HOLD,
        ("/ch/[01-32]/gate", "release") => param::RELEASE,
        ("/ch/[01-32]/gate", "keysrc") => param::KEYSRC,
        ("/ch/[01-32]/gate/filter", "on") => param::FILTER_ON,
        ("/ch/[01-32]/gate/filter", "type") => param::FILTER_TYPE,
        ("/ch/[01-32]/gate/filter", "f") => param::FILTER_F,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::KeyOut;

    const FS: f64 = 48_000.0;

    fn gate(p: GateParams) -> GateBlock {
        let mut g = GateBlock::new(FS, 64, None);
        g.set_params(GateParams { on: true, ..p });
        g.reset();
        g
    }

    fn ctx(cycle: u64, n: usize) -> ProcessCtx {
        ProcessCtx {
            cycle,
            block_size: n,
            sample_rate: FS as f32,
        }
    }

    /// Per-sample gain trace (dB) for a constant key (one-sample blocks).
    fn trace(g: &mut GateBlock, level_db: Option<f32>, n: usize) -> Vec<f32> {
        let x = level_db.map_or(0.0, db_to_lin);
        (0..n)
            .map(|_| {
                let mut s = [x];
                g.process(&ctx(1, 1), &mut StripAudio::mono(&mut s));
                g.gain_db()
            })
            .collect()
    }

    fn ms(v: f64) -> f64 {
        v * 1e-3 * FS
    }

    #[test]
    fn modes_and_static_law() {
        for (i, m) in ["EXP2", "EXP3", "EXP4", "GATE", "DUCK"].iter().enumerate() {
            assert!(GateMode::from_index(i as u32).is_some(), "{m}");
        }
        let p = |mode| GateParams {
            mode,
            thr_db: -40.0,
            range_db: 30.0,
            ..Default::default()
        };
        assert_eq!(p(GateMode::Exp2).static_gain_db(-50.0), -10.0);
        assert_eq!(p(GateMode::Exp3).static_gain_db(-50.0), -20.0);
        assert_eq!(p(GateMode::Exp4).static_gain_db(-50.0), -30.0);
        assert_eq!(p(GateMode::Exp4).static_gain_db(-60.0), -30.0);
        assert_eq!(p(GateMode::Gate).static_gain_db(-40.5), -30.0);
        assert_eq!(p(GateMode::Gate).static_gain_db(-40.0), 0.0);
        assert_eq!(p(GateMode::Duck).static_gain_db(-40.0), -30.0);
        assert_eq!(p(GateMode::Duck).static_gain_db(-40.5), 0.0);
    }

    #[test]
    fn gate_attack_hold_release_timing() {
        let (att, hld, rel) = (10.0f64, 50.0f64, 100.0f64);
        let mut g = gate(GateParams {
            mode: GateMode::Gate,
            thr_db: -40.0,
            range_db: 40.0,
            attack_ms: att as f32,
            hold_ms: hld as f32,
            release_ms: rel as f32,
            ..Default::default()
        });
        let lin = |db: f32| 10f32.powf(db / 20.0);
        let t: Vec<f32> = trace(&mut g, Some(-20.0), ms(200.0) as usize)
            .into_iter()
            .map(lin)
            .collect();
        let (lo, hi) = (0.01 + 0.1 * 0.99, 0.01 + 0.9 * 0.99);
        let t10 = t.iter().position(|&x| x >= lo).unwrap() as f64;
        let t90 = t.iter().position(|&x| x >= hi).unwrap() as f64;
        assert!(
            (t90 - t10 - ms(att)).abs() <= 2.0,
            "attack 10-90 {}",
            t90 - t10
        );
        assert!((t.last().unwrap() - 1.0).abs() < 1e-6);
        // key off: detector falls -20 -> -40 dB in tau ln 10, then hold, then linear ramp 1 -> 0
        // in `release` (stopping at the 0.01 floor).
        let fall = DETECTOR_RELEASE_MS * 10f64.ln();
        let t = trace(&mut g, None, ms(400.0) as usize);
        let rel_start = t.iter().position(|&x| x < 0.0).unwrap() as f64;
        assert!(
            (rel_start - ms(fall + hld)).abs() <= ms(0.2),
            "release start {rel_start}"
        );
        let closed = t.iter().position(|&x| x <= -40.0 + 1e-3).unwrap() as f64;
        assert!(
            (closed - rel_start - ms(rel * 0.99)).abs() <= 2.0,
            "release {}",
            closed - rel_start
        );
        let mid = lin(t[(rel_start + ms(rel / 2.0)) as usize]);
        assert!((mid - 0.5).abs() < 0.01, "linear ramp midpoint {mid}");
    }

    #[test]
    fn expander_release_is_one_pole() {
        let rel = 200.0;
        let mut g = gate(GateParams {
            mode: GateMode::Exp2,
            thr_db: -30.0,
            range_db: 60.0,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: rel as f32,
            ..Default::default()
        });
        trace(&mut g, Some(-10.0), 4800);
        assert_eq!(g.gain_db(), 0.0);
        // Drop the key to -50 dB: target -20 dB (0.1). Once the detector has settled (~20 ms) the
        // linear gain decays as a one-pole whose 10-90 % time (tau ln 9) is `rel`.
        let t: Vec<f64> = trace(&mut g, Some(-50.0), ms(1000.0) as usize)
            .into_iter()
            .map(|d| 10f64.powf(d as f64 / 20.0) - 0.1)
            .collect();
        let (t1, t2) = (ms(50.0) as usize, ms(150.0) as usize);
        let tau = (t2 - t1) as f64 / (t[t1] / t[t2]).ln();
        let ten_ninety = tau * LN9 / FS * 1e3;
        assert!((ten_ninety - rel).abs() < 0.5, "10-90 {ten_ninety} ms");
        assert!((g.gain_db() + 20.0).abs() < 0.01);
    }

    #[test]
    fn ducker_with_external_key_one_block_late() {
        let bank = KeyBank::new(64);
        let src = KeyOut::new(bank.clone(), 4); // In05
        let mut g = GateBlock::new(FS, 64, Some(bank.clone()));
        g.set_params(GateParams {
            on: true,
            mode: GateMode::Duck,
            thr_db: -20.0,
            range_db: 20.0,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: 5.0,
        });
        g.set_param(param::KEYSRC, 5.0);
        g.reset();
        assert_eq!(bank.demand(4), 1);
        let loud = [db_to_lin(-10.0); 64];
        let mut cycle = 1;
        let mut run = |g: &mut GateBlock, key: &[f32; 64]| {
            src.publish(cycle, key);
            let mut x = [1.0f32; 64]; // loud programme never ducks itself
            g.process(&ctx(cycle, 64), &mut StripAudio::mono(&mut x));
            cycle += 1;
            x
        };
        let x = run(&mut g, &loud);
        assert_eq!(x[63], 1.0, "key arrives one block late");
        let x = run(&mut g, &loud);
        assert!((x[0] - 0.1).abs() < 1e-5, "ducked by 20 dB: {}", x[0]);
        run(&mut g, &[0.0; 64]);
        let mut x = [0.0f32; 64];
        for _ in 0..60 {
            x = run(&mut g, &[0.0; 64]);
        }
        assert_eq!(x[63], 1.0, "recovered");
        // keysrc 0: self key, the bank is released
        g.set_param(param::KEYSRC, 0.0);
        assert_eq!(bank.demand(4), 0);
        let x = run(&mut g, &[0.0; 64]);
        assert!(x[63] < 0.11, "self-keyed on its loud programme");
    }

    #[test]
    fn key_filter_keeps_gate_closed() {
        // 100 Hz key at -30 dB, thr -40: opens unfiltered, stays closed with LC12 at 4 kHz.
        let x: Vec<f32> = (0..4800)
            .map(|i| {
                db_to_lin(-30.0) * (i as f32 * 2.0 * core::f32::consts::PI * 100.0 / 48_000.0).sin()
            })
            .collect();
        for (on, open) in [(false, true), (true, false)] {
            let mut g = GateBlock::new(FS, 4800, None);
            g.set_params(GateParams {
                on: true,
                mode: GateMode::Gate,
                thr_db: -40.0,
                ..Default::default()
            });
            g.set_param(param::FILTER_ON, if on { 1.0 } else { 0.0 });
            g.set_param(param::FILTER_TYPE, 1.0);
            g.set_param(param::FILTER_F, 4000.0);
            let mut y = x.clone();
            g.process(&ctx(1, y.len()), &mut StripAudio::mono(&mut y));
            assert_eq!(g.is_engaged(), open);
            let ks = g.key_signal();
            let peak = ks[ks.len() - 960..]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(if on {
                peak < db_to_lin(-50.0)
            } else {
                peak > db_to_lin(-31.0)
            });
        }
    }

    #[test]
    fn off_is_unity_and_fades() {
        let mut g = GateBlock::new(FS, 64, None);
        g.set_params(GateParams {
            mode: GateMode::Gate,
            thr_db: -20.0,
            ..Default::default()
        });
        let mut x = [0.001f32; 64];
        g.process(&ctx(1, 64), &mut StripAudio::mono(&mut x));
        assert_eq!(x, [0.001; 64], "off = untouched");
        g.set_param(param::ON, 1.0);
        let mut y = vec![0.001f32; 4800];
        g.process(&ctx(2, 4800), &mut StripAudio::mono(&mut y));
        // fades in over ~5 ms to -60 dB, no instantaneous jump
        assert!(y[0] > 0.0009, "{}", y[0]);
        assert!(y[4799] < 0.001 * 0.0011);
        // stereo-linked
        let mut l = [0.5f32; 64];
        let mut r = [0.0f32; 64];
        g.process(&ctx(3, 64), &mut StripAudio::stereo(&mut l, &mut r));
        assert!(g.is_engaged());
    }

    #[test]
    fn schema_mapping() {
        let s = Schema::get();
        for node in ["/ch/07/gate", "/ch/07/gate/filter"] {
            let n = s.lookup_node(node).unwrap();
            for p in s.params_of(n) {
                assert!(map_param(s, p).is_some(), "{node}/{}", s.field_name(p));
            }
        }
        assert_eq!(
            map_param(s, s.lookup_param("/ch/07/gate/keysrc").unwrap()),
            Some(param::KEYSRC)
        );
        assert_eq!(
            map_param(s, s.lookup_param("/ch/07/dyn/thr").unwrap()),
            None
        );
    }
}
