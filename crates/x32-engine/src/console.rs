//! [`Console`]: the X32 graph ([`crate::topology`]) running on an [`Engine`], with the per-cycle
//! I/O contract the daemon (driver ring), the offline renderer and tests share.
//!
//! One [`Console::cycle`]: apply queued parameters ([`ParamQueue`]) -> card in 1-32 from the
//! caller -> parallel engine cycle -> card out 1-32 to the caller -> FX 1-4 outputs copied to the
//! FX-return externals for the next cycle -> meter capture ([`Console::set_meters`]) -> telemetry
//! poll. RT-safe: no allocation, locks or
//! syscalls (the engine makes one futex wake only if a worker sleeps).

use std::time::Duration;

use std::sync::Arc;

use crate::graph::{GraphError, Port};
use crate::meters::{telemetry_strips, LevelBank, PortMeters};
use crate::params::{ParamQueue, ParamSender, TelemetryRx};
use crate::sched::{Engine, EngineConfig};
use crate::stats::StatsHandle;
use crate::topology::{
    self, BlockFactory, Placeholders, Topology, CARD_CHANNELS, EXT_AUX_IN, EXT_CARD_IN,
    EXT_FX_RETURN, FX_WITH_RETURNS, OUT_CARD,
};

/// Console build options.
#[derive(Debug, Clone)]
pub struct ConsoleConfig {
    /// Sample rate (Hz).
    pub sample_rate: u32,
    /// Engine block (samples per cycle).
    pub block: usize,
    /// Worker pool / RT policy / workgroup.
    pub engine: EngineConfig,
    /// Parameter queue capacity.
    pub param_capacity: usize,
    /// Parameter messages applied per cycle at most.
    pub param_budget: usize,
    /// Telemetry poll interval in cycles.
    pub telemetry_every: u32,
}

impl Default for ConsoleConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            block: 64,
            engine: EngineConfig::default(),
            param_capacity: 1 << 14,
            param_budget: 1024,
            telemetry_every: 16,
        }
    }
}

/// The running X32 console.
pub struct Console {
    engine: Engine,
    topo: Topology,
    params: ParamQueue,
    cfg: ConsoleConfig,
    meters: Option<PortMeters>,
}

impl Console {
    /// Build with blocks from `factory` and start the worker pool (control thread).
    pub fn build(cfg: ConsoleConfig, factory: &mut dyn BlockFactory) -> Result<Self, GraphError> {
        let (graph, topo) = topology::build(cfg.block, cfg.sample_rate as f32, factory)?;
        let mut telem = topo.inputs.clone();
        telem.extend(&topo.buses);
        telem.extend([topo.main, topo.mc]);
        telem.extend(&topo.matrices);
        telem.extend(&topo.fx);
        let params = ParamQueue::new(
            graph.num_nodes(),
            cfg.param_capacity,
            cfg.param_budget,
            telem,
            cfg.telemetry_every,
            4096,
        );
        let engine = Engine::new(graph, cfg.engine.clone());
        Ok(Self {
            engine,
            topo,
            params,
            cfg,
            meters: None,
        })
    }

    /// Publish meters into `bank` from now on (X013): after every cycle the strip taps, input
    /// sources, outputs and FX returns are peak-metered into it, and gain-reduction telemetry is
    /// folded into the strips' GR cells ([`crate::meters`]). Control thread, allocates; marks
    /// the bank attached.
    pub fn set_meters(&mut self, bank: Arc<LevelBank>) {
        self.params
            .set_meters(bank.clone(), telemetry_strips(&self.topo));
        bank.set_attached(true);
        self.meters = Some(PortMeters::for_console(bank, &self.topo));
    }

    /// The meter bank, if metering is on.
    pub fn meters(&self) -> Option<&Arc<LevelBank>> {
        self.meters.as_ref().map(|m| m.bank())
    }

    /// Build with every block [`crate::strip::Bypass`] (unity passthrough skeleton).
    pub fn placeholder(cfg: ConsoleConfig) -> Result<Self, GraphError> {
        Self::build(cfg, &mut Placeholders)
    }

    /// Configuration.
    pub fn config(&self) -> &ConsoleConfig {
        &self.cfg
    }

    /// Node ids.
    pub fn topology(&self) -> &Topology {
        &self.topo
    }

    /// The engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The engine (between cycles).
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// Statistics handle.
    pub fn stats(&self) -> StatsHandle {
        self.engine.stats()
    }

    /// Samples per cycle.
    pub fn block(&self) -> usize {
        self.cfg.block
    }

    /// Sample rate.
    pub fn sample_rate(&self) -> u32 {
        self.cfg.sample_rate
    }

    /// Parameter sender for control threads.
    pub fn param_sender(&self) -> ParamSender {
        self.params.sender()
    }

    /// Telemetry receiver (only once).
    pub fn telemetry_rx(&self) -> Option<TelemetryRx> {
        self.params.telemetry_rx()
    }

    /// Card out channel `ch` of the last cycle.
    pub fn card_out(&self, ch: usize) -> &[f32] {
        self.engine
            .port(Port::node(self.topo.output, (OUT_CARD + ch) as u32))
    }

    /// Any port of the last cycle.
    pub fn port(&self, p: Port) -> &[f32] {
        self.engine.port(p)
    }

    /// One cycle (see the module docs): `input(ch, buf)` fills card in `ch` (`0..32`),
    /// `output(ch, buf)` receives card out `ch`. Returns the engine cycle time. RT-safe.
    #[inline]
    pub fn cycle(
        &mut self,
        mut input: impl FnMut(usize, &mut [f32]),
        mut output: impl FnMut(usize, &[f32]),
    ) -> Duration {
        self.params.apply(&mut self.engine);
        for ch in 0..CARD_CHANNELS {
            input(ch, self.engine.external_mut(EXT_CARD_IN + ch));
        }
        let dt = self.engine.process_cycle();
        for ch in 0..CARD_CHANNELS {
            output(ch, self.card_out(ch));
        }
        self.end_cycle();
        dt
    }

    #[inline]
    fn end_cycle(&mut self) {
        for k in 0..FX_WITH_RETURNS {
            let fx = self.topo.fx[k];
            for side in 0..2 {
                self.engine
                    .copy_to_external(Port::node(fx, side), EXT_FX_RETURN + 2 * k + side as usize);
            }
        }
        if let Some(m) = &self.meters {
            m.capture(&self.engine);
        }
        let c = self.engine.cycle();
        self.params.publish_telemetry(&mut self.engine, c);
    }

    /// `cycles` cycles on silence (warms caches, faults in buffers, wakes the workers) before
    /// real-time work arrives. RT-safe.
    pub fn warm_up(&mut self, cycles: usize) {
        for _ in 0..cycles {
            self.cycle(|_, b| b.fill(0.0), |_, _| {});
        }
    }

    /// Fill aux-in source `k` (`0..8`) for the next cycle (silence by default; X023 supplies
    /// local sources / test signals).
    pub fn aux_in_mut(&mut self, k: usize) -> &mut [f32] {
        self.engine.external_mut(EXT_AUX_IN + k)
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        if let Some(m) = &self.meters {
            m.bank().set_attached(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamMsg;
    use crate::strip::{block, param, tap};
    use crate::topology::{Source, StripRef, Topology, NUM_OUTPUTS, OUT_LOCAL};

    fn cfg(workers: usize) -> ConsoleConfig {
        ConsoleConfig {
            engine: EngineConfig {
                workers,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            ..Default::default()
        }
    }

    fn sig(ch: usize, cycle: usize, i: usize) -> f32 {
        ((cycle * 64 + i) as f32 * 0.003 * (ch + 1) as f32).sin() * 0.5
    }

    #[test]
    fn unity_passthrough_card_in_to_card_out() {
        let mut c = Console::placeholder(cfg(3)).unwrap();
        for cy in 0..20 {
            let mut bad = 0;
            c.cycle(
                |ch, b| {
                    b.iter_mut()
                        .enumerate()
                        .for_each(|(i, x)| *x = sig(ch, cy, i))
                },
                |ch, b| {
                    bad += b
                        .iter()
                        .enumerate()
                        .filter(|&(i, &x)| x != sig(ch, cy, i))
                        .count()
                },
            );
            assert_eq!(bad, 0, "cycle {cy}");
        }
        // main LR = sum of all channels (placeholder LR assign at unity); local out 1 = main L
        let t = c.topology().clone();
        let main_l = c
            .port(Port::node(t.main, tap::stereo(tap::POST, 0)))
            .to_vec();
        let want: f32 = (0..CARD_CHANNELS).map(|ch| sig(ch, 19, 5)).sum();
        assert!((main_l[5] - want).abs() < 1e-4);
        assert_eq!(c.port(Port::node(t.output, OUT_LOCAL as u32)), &main_l[..]);
        assert_eq!(c.engine().graph().num_outputs_of(t.output), NUM_OUTPUTS);
    }

    #[test]
    fn params_route_sends_and_fx_feedback() {
        let mut c = Console::placeholder(cfg(2)).unwrap();
        let t = c.topology().clone();
        let tx = c.param_sender();
        // ch 1 -> bus 13 (POST send) -> FX 1 (default source) -> fxrtn 1L/1R (next cycle);
        // card out 1 <- fxrtn 1L POST; ch 1 fader 0.5.
        tx.set(
            t.buses[12],
            block::MIX,
            param::SEND + Topology::bus_send(0, tap::POST),
            1.0,
        )
        .unwrap();
        tx.set(t.inputs[0], block::MIX, param::FADER, 0.5).unwrap();
        let src = t
            .output_source(Source::tap(StripRef::FxRtn(0), tap::POST))
            .unwrap();
        tx.set(t.output, block::MIX, param::ROUTE, src as f32)
            .unwrap();
        tx.send(t.inputs[0], ParamMsg::Commit).unwrap();
        let mut outs = Vec::new();
        for cy in 0..3 {
            c.cycle(
                |ch, b| b.fill(if ch == 0 { cy as f32 + 1.0 } else { 0.0 }),
                |ch, b| {
                    if ch == 0 {
                        outs.push(b[0]);
                    }
                },
            );
        }
        // one block late: cycle n outputs 0.5 * input of cycle n-1
        assert_eq!(outs, [0.0, 0.5, 1.0]);
        assert_eq!(c.port(Port::node(t.inputs[0], tap::PRE))[0], 3.0);
        assert_eq!(c.port(Port::node(t.fx[0], 1))[0], 1.5);
    }

    #[test]
    fn meters_follow_taps_and_gr_telemetry() {
        use crate::meters::{self as m, LevelBank};
        use crate::params::{telemetry_kind, TelemetryWriter};
        use crate::strip::{Bypass, Slot, StripAudio, StripBlock};
        struct Gr;
        impl StripBlock for Gr {
            fn process(&mut self, _: &crate::ProcessCtx, a: &mut StripAudio<'_>) {
                a.channel(0).iter_mut().for_each(|x| *x *= 0.5);
            }
            fn telemetry(&mut self, b: u8, out: &mut TelemetryWriter<'_>) {
                out.push(b, telemetry_kind::GAIN_REDUCTION_DB, 6.0);
            }
        }
        let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
            match (s, slot) {
                (StripRef::Ch(2), Slot::Dyn) => Box::new(Gr),
                _ => Box::new(Bypass),
            }
        };
        let mut c = Console::build(
            ConsoleConfig {
                telemetry_every: 1,
                ..cfg(2)
            },
            &mut f,
        )
        .unwrap();
        let t = c.topology().clone();
        let bank = LevelBank::shared();
        c.set_meters(bank.clone());
        assert!(bank.is_attached());
        let tx = c.param_sender();
        tx.set(t.inputs[2], block::MIX, param::FADER, 0.25).unwrap();
        c.cycle(|ch, b| b.fill(if ch == 2 { -0.8 } else { 0.0 }), |_, _| {});
        let ch3 = |w| bank.take(m::strip_cell(m::strip::CH + 2, w));
        assert_eq!(ch3(m::word::IN), 0.8);
        assert_eq!(ch3(m::word::PRE_L), 0.4);
        assert_eq!(ch3(m::word::POST_L), 0.1);
        assert_eq!(bank.get(m::strip_cell(2, m::word::DYN_GR)), 6.0);
        assert_eq!(bank.get(m::strip_cell(3, m::word::DYN_GR)), 0.0);
        assert_eq!(bank.take(m::input_cell(2)), 0.8);
        assert_eq!(bank.take(m::input_cell(3)), 0.0);
        // main LR = ch 3 post (pan centre, unity assign); card out 3 = ch 3 POST
        assert_eq!(bank.take(m::strip_cell(m::strip::LR, m::word::POST_R)), 0.1);
        assert_eq!(bank.take(m::output_cell(m::out::CARD + 2)), 0.1);
        assert_eq!(bank.cycles(), 1);
        drop(c);
        assert!(!bank.is_attached());
    }

    #[test]
    fn parallel_matches_serial_console() {
        let run = |workers: usize| {
            let mut c = Console::placeholder(cfg(workers)).unwrap();
            let t = c.topology().clone();
            let tx = c.param_sender();
            for b in 0..16 {
                for s in 0..48 {
                    let g = 0.01 * ((b * 48 + s) % 7) as f32;
                    tx.set(
                        t.buses[b],
                        block::MIX,
                        param::SEND
                            + Topology::bus_send(
                                s,
                                if b % 2 == 0 { tap::POST } else { tap::PRE_EQ },
                            ),
                        g,
                    )
                    .unwrap();
                }
            }
            let mut out = Vec::new();
            for cy in 0..10 {
                c.cycle(
                    |ch, b| {
                        b.iter_mut()
                            .enumerate()
                            .for_each(|(i, x)| *x = sig(ch, cy, i))
                    },
                    |_, _| {},
                );
                for &n in &t.buses {
                    out.extend(c.port(Port::node(n, tap::POST)).iter().map(|x| x.to_bits()));
                }
            }
            out
        };
        let serial = run(0);
        assert!(serial.iter().any(|&b| b != 0));
        assert_eq!(run(5), serial);
    }
}
