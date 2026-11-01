//! [`GenNode`] (X038): the console's internal signal generators, the **oscillator** (sine at
//! `f1` / `f2`, pink or white noise) and the two **talkback** feeds A and B. One graph node at
//! level 0 (it reads only the talkback microphone externals); its three outputs are injected
//! into the bus / main LR / M/C / matrix send sums as extra send inputs
//! ([`crate::topology::Topology::bus_gen_send`] etc.), whose gains (the destinations) the
//! monitor composer ([`super::monitor::MonitorLogic`]) sets.
//!
//! | output | signal | gain (param) |
//! |---|---|---|
//! | [`out::OSC`] | sine / pink / white | `/config/osc level` while `/-stat/osc/on` ([`param::OSC_GAIN`]) |
//! | [`out::TB_A`] | talkback mic (`/config/talk source` INT / EXT) | `/config/talk/A level` while `/-stat/talk/A` and `/config/talk enable` |
//! | [`out::TB_B`] | same mic | talk B |
//!
//! Levels [I]: a sine of level `L` has peak `L` (0 dBFS = full scale); white and pink noise
//! have the sine's RMS (`L / sqrt(2)`). White is uniform, pink is Paul Kellet's three-pole
//! "economy" filter on it. The talkback compressor of the block diagram ("TALKBACK COMP") is not
//! modelled [I].
//!
//! Glitch-free: every gain ramps linearly across one block; frequency changes keep the sine's
//! phase; a type or talkback-source switch crossfades old and new across one block. No
//! allocation after construction.

use crate::graph::{NodeIo, ProcessCtx, Processor};
use crate::params::ParamMsg;
use crate::strip::block;

/// Output channels.
pub mod out {
    /// Oscillator.
    pub const OSC: u32 = 0;
    /// Talkback A.
    pub const TB_A: u32 = 1;
    /// Talkback B.
    pub const TB_B: u32 = 2;
    /// Outputs of the node.
    pub const COUNT: u32 = 3;
}

/// Node inputs: talkback microphone internal, external.
pub const INPUTS: usize = 2;

/// Parameters (block [`block::MIX`]).
pub mod param {
    /// Oscillator gain, linear (0 = off).
    pub const OSC_GAIN: u16 = 0;
    /// Oscillator frequency, Hz.
    pub const OSC_FREQ: u16 = 1;
    /// Oscillator type: 0 sine, 1 pink, 2 white.
    pub const OSC_TYPE: u16 = 2;
    /// Talkback A gain, linear (0 = not talking).
    pub const TB_A: u16 = 3;
    /// Talkback B gain, linear.
    pub const TB_B: u16 = 4;
    /// Talkback microphone: 0 internal, 1 external.
    pub const TB_SRC: u16 = 5;
}

/// RMS of [`Pink`] on uniform white noise in `-1..1` (measured over 2M samples).
const PINK_RMS: f32 = 1.7071;
/// RMS of uniform white noise in `-1..1`.
const WHITE_RMS: f32 = 0.577_350_3;
const SINE_RMS: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Paul Kellet's economy pink filter.
#[derive(Debug, Clone, Copy, Default)]
struct Pink([f32; 3]);

impl Pink {
    #[inline]
    fn next(&mut self, w: f32) -> f32 {
        let b = &mut self.0;
        b[0] = 0.99765 * b[0] + w * 0.099_046;
        b[1] = 0.96300 * b[1] + w * 0.296_516_4;
        b[2] = 0.57000 * b[2] + w * 1.052_691_3;
        b[0] + b[1] + b[2] + w * 0.1848
    }
}

/// The generator node (module docs).
pub struct GenNode {
    sr: f64,
    phase: f64,
    rng: u32,
    pink: Pink,
    freq: f64,
    ty: u8,
    ty_applied: u8,
    osc_gain: f32,
    osc_applied: f32,
    tb: [f32; 2],
    tb_applied: [f32; 2],
    tb_ext: bool,
    tb_ext_applied: bool,
}

impl GenNode {
    /// A generator at `sample_rate`, everything off (1 kHz sine).
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0) as f64,
            phase: 0.0,
            rng: 0x9E37_79B9,
            pink: Pink::default(),
            freq: 1000.0,
            ty: 0,
            ty_applied: 0,
            osc_gain: 0.0,
            osc_applied: 0.0,
            tb: [0.0; 2],
            tb_applied: [0.0; 2],
            tb_ext: false,
            tb_ext_applied: false,
        }
    }

    #[inline]
    fn white(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// One sample of every type (`[sine, pink, white]`, each at RMS `1 / sqrt(2)`).
    #[inline]
    fn sample(&mut self, dphi: f64) -> [f32; 3] {
        let s = (self.phase * std::f64::consts::TAU).sin() as f32;
        self.phase += dphi;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let w = self.white();
        let p = self.pink.next(w);
        [
            s,
            p * (SINE_RMS / PINK_RMS),
            w * (SINE_RMS / WHITE_RMS),
        ]
    }
}

impl Processor for GenNode {
    fn process(&mut self, _ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        let n = io.block_size();
        let ins = io.inputs();
        let all = io.outputs();
        let (osc, rest) = all.split_at_mut(n);
        let (ta, tb) = rest.split_at_mut(n);
        let inv = 1.0 / n.max(1) as f32;

        // oscillator
        let (g0, g1) = (self.osc_applied, self.osc_gain);
        if g0 == 0.0 && g1 == 0.0 {
            osc.fill(0.0);
        } else {
            let dphi = (self.freq / self.sr).clamp(0.0, 0.5);
            let (t0, t1) = (self.ty_applied as usize % 3, self.ty as usize % 3);
            for (i, o) in osc.iter_mut().enumerate() {
                let k = (i + 1) as f32 * inv;
                let v = self.sample(dphi);
                let x = if t0 == t1 {
                    v[t1]
                } else {
                    v[t0] + k * (v[t1] - v[t0])
                };
                *o = (g0 + k * (g1 - g0)) * x;
            }
        }
        self.osc_applied = g1;
        self.ty_applied = self.ty;

        // talkback
        let (src0, src1) = (self.tb_ext_applied as usize, self.tb_ext as usize);
        for (side, o) in [ta, tb].into_iter().enumerate() {
            let (g0, g1) = (self.tb_applied[side], self.tb[side]);
            if (g0 == 0.0 && g1 == 0.0) || ins.len() < INPUTS {
                o.fill(0.0);
                continue;
            }
            let (a, b) = (ins.get(src0), ins.get(src1));
            for (i, o) in o.iter_mut().enumerate() {
                let k = (i + 1) as f32 * inv;
                let x = if src0 == src1 {
                    b[i]
                } else {
                    a[i] + k * (b[i] - a[i])
                };
                *o = (g0 + k * (g1 - g0)) * x;
            }
            self.tb_applied[side] = g1;
        }
        self.tb_ext_applied = self.tb_ext;
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        let ParamMsg::Set {
            block: block::MIX,
            param: p,
            value: v,
        } = *msg
        else {
            return;
        };
        if !v.is_finite() {
            return;
        }
        match p {
            param::OSC_GAIN => self.osc_gain = v.max(0.0),
            param::OSC_FREQ => self.freq = v.clamp(1.0, 24_000.0) as f64,
            param::OSC_TYPE => self.ty = v.clamp(0.0, 2.0) as u8,
            param::TB_A => self.tb[0] = v.max(0.0),
            param::TB_B => self.tb[1] = v.max(0.0),
            param::TB_SRC => self.tb_ext = v >= 0.5,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphBuilder, Port};
    use crate::params::ProcessorAccess;
    use crate::sched::{Engine, EngineConfig};

    fn set(e: &mut Engine, p: u16, v: f32) {
        e.processor(crate::graph::NodeId(0))
            .set_param(&ParamMsg::Set {
                block: block::MIX,
                param: p,
                value: v,
            });
    }

    fn engine() -> Engine {
        let mut g = GraphBuilder::new(64, 48_000.0, 2);
        g.add_node(
            "gen",
            out::COUNT,
            &[Port::External(0), Port::External(1)],
            GenNode::new(48_000.0),
        )
        .unwrap();
        Engine::new(
            g.build().unwrap(),
            EngineConfig {
                workers: 0,
                rt_workers: false,
                ..EngineConfig::default()
            },
        )
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn run(e: &mut Engine, cycles: usize, ch: u32) -> Vec<f32> {
        let mut v = Vec::new();
        for _ in 0..cycles {
            e.process_cycle();
            v.extend_from_slice(e.port(Port::node(crate::graph::NodeId(0), ch)));
        }
        v
    }

    #[test]
    fn oscillator_level_frequency_and_types() {
        let mut e = engine();
        assert!(run(&mut e, 4, out::OSC).iter().all(|&x| x == 0.0));
        set(&mut e, param::OSC_GAIN, 0.5);
        set(&mut e, param::OSC_FREQ, 750.0); // 64 samples per period at 48 kHz
        run(&mut e, 2, out::OSC);
        let v = run(&mut e, 75, out::OSC);
        let peak = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 1e-3, "{peak}");
        assert!((rms(&v) - 0.5 * SINE_RMS).abs() < 1e-3);
        // period: zero crossings upwards every 64 samples
        let ups: Vec<usize> = (1..v.len())
            .filter(|&i| v[i - 1] < 0.0 && v[i] >= 0.0)
            .collect();
        for w in ups.windows(2) {
            assert_eq!(w[1] - w[0], 64);
        }
        for ty in [1.0, 2.0] {
            set(&mut e, param::OSC_TYPE, ty);
            run(&mut e, 200, out::OSC);
            let v = run(&mut e, 3000, out::OSC);
            let r = rms(&v);
            assert!((r / (0.5 * SINE_RMS) - 1.0).abs() < 0.1, "type {ty}: {r}");
        }
        // off: ramp to silence within one block
        set(&mut e, param::OSC_GAIN, 0.0);
        let v = run(&mut e, 2, out::OSC);
        assert!(v[64..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn talkback_follows_source_and_gain_without_steps() {
        let mut e = engine();
        e.external_mut(0).fill(0.25);
        e.external_mut(1).fill(-0.5);
        set(&mut e, param::TB_A, 1.0);
        let v = run(&mut e, 2, out::TB_A);
        // ramps in over the first block
        assert!((v[0] - 0.25 / 64.0).abs() < 1e-6);
        assert!(v[64..].iter().all(|&x| (x - 0.25).abs() < 1e-6));
        assert!(run(&mut e, 1, out::TB_B).iter().all(|&x| x == 0.0));
        set(&mut e, param::TB_SRC, 1.0);
        let v = run(&mut e, 2, out::TB_A);
        let max_step = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(max_step < 0.02, "{max_step}");
        assert!((v[127] + 0.5).abs() < 1e-6);
    }
}
