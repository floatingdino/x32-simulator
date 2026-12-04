//! [`Console`]: the X32 graph ([`crate::topology`]) running on an [`Engine`], with the per-cycle
//! I/O contract the daemon (driver ring), the offline renderer and tests share.
//!
//! One [`Console::cycle`]: apply queued parameters ([`ParamPipeline`]: the attached x32-model
//! store's changes, see [`Console::attach_store`], then the direct lane) -> card in 1-32 from the
//! caller -> parallel engine cycle -> card out 1-32 to the caller -> FX 1-4 outputs and bus
//! 1-16 POST and monitor L/R copied to the FX-return / bus-feedback / monitor externals for the
//! next cycle -> meter capture
//! ([`Console::set_meters`]) -> telemetry poll. Routing tables (X023) are published through [`Console::take_routing`]. RT-safe: no allocation, locks or
//! syscalls (the engine makes one futex wake only if a worker sleeps).

use std::time::Duration;

use std::sync::Arc;

use crate::graph::{GraphError, Port};
use crate::meters::{telemetry_strips, LevelBank, PortMeters};
use x32_model::{ParamStore, RtConsumer};

use crate::params::console_map::bind_console;
use crate::params::{
    ApplyReport, BindError, ParamPipeline, ParamSender, PipelineConfig, PipelineError,
    PipelineStats, TelemetryRx,
};
use crate::routing::addr::Phys;
use crate::routing::{RoutingSender, RoutingTable};
use crate::sched::{Engine, EngineConfig};
use crate::stats::StatsHandle;
use crate::topology::{
    self, BlockFactory, Placeholders, Topology, BUSES, CARD_CHANNELS, EXT_AUX_IN, EXT_BUS_FEEDBACK,
    EXT_CARD_IN, EXT_FX_RETURN, EXT_MONITOR, FX_WITH_RETURNS, OUT_CARD,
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
    /// Direct-lane queue capacity ([`Console::param_sender`]).
    pub param_capacity: usize,
    /// Direct-lane messages applied per cycle at most.
    pub param_budget: usize,
    /// Store changes applied per cycle at most (0 = half the store: any recall lands within two
    /// cycles).
    pub store_budget: usize,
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
            store_budget: 0,
            telemetry_every: 16,
        }
    }
}

/// The running X32 console.
pub struct Console {
    engine: Engine,
    topo: Topology,
    params: ParamPipeline,
    cfg: ConsoleConfig,
    last_apply: ApplyReport,
    routing: Option<RoutingSender>,
    meters: Option<PortMeters>,
}

/// Why a store could not be attached.
#[derive(Debug)]
pub enum AttachError {
    Bind(BindError),
    Pipeline(PipelineError),
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachError::Bind(e) => write!(f, "binding the console parameters: {e}"),
            AttachError::Pipeline(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for AttachError {}

impl Console {
    /// Build with blocks from `factory` and start the worker pool (control thread).
    pub fn build(cfg: ConsoleConfig, factory: &mut dyn BlockFactory) -> Result<Self, GraphError> {
        let mut routing = RoutingSender::new(RoutingTable::silent());
        let (graph, topo) =
            topology::build_routed(cfg.block, cfg.sample_rate as f32, factory, &mut routing)?;
        let mut telem = topo.inputs.clone();
        telem.extend(&topo.buses);
        telem.extend([topo.main, topo.mc]);
        telem.extend(&topo.matrices);
        telem.extend(&topo.fx);
        let params = ParamPipeline::new(
            graph.num_nodes(),
            telem,
            PipelineConfig {
                budget: cfg.store_budget,
                direct_capacity: cfg.param_capacity,
                direct_budget: cfg.param_budget,
                telemetry_every: cfg.telemetry_every,
                telemetry_capacity: 4096,
            },
        );
        let engine = Engine::new(graph, cfg.engine.clone());
        Ok(Self {
            engine,
            topo,
            params,
            cfg,
            last_apply: ApplyReport::default(),
            routing: Some(routing),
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
        bank.rta().set_sample_rate(self.cfg.sample_rate);
        bank.record()
            .attach(self.cfg.sample_rate, self.cfg.block, &self.topo);
        bank.loudness().set_sample_rate(self.cfg.sample_rate);
        self.meters = Some(PortMeters::for_console(bank, &self.topo));
    }

    /// The meter bank, if metering is on.
    pub fn meters(&self) -> Option<&Arc<LevelBank>> {
        self.meters.as_ref().map(|m| m.bank())
    }

    /// Drive the console from `store` (X03A): binds every engine-consumed X32 parameter
    /// ([`crate::params::console_map`]), takes the store's RT consumer and pushes the store's
    /// complete state into the processors. From then on every store change (OSC set, scene
    /// recall) reaches the processors at the start of the next cycles. Control thread, between
    /// cycles (allocates).
    pub fn attach_store(&mut self, store: &ParamStore) -> Result<(), AttachError> {
        let map = bind_console(&self.topo).map_err(AttachError::Bind)?;
        self.params
            .attach(store, map)
            .map_err(AttachError::Pipeline)?;
        self.params.sync_all(store, &mut self.engine);
        Ok(())
    }

    /// [`Console::attach_store`] with the RT consumer of a console previously attached to
    /// `store` ([`Console::detach_store`]): a console rebuilt for a new sample rate keeps
    /// following the same store. Control thread, between cycles (allocates).
    pub fn attach_store_consumer(
        &mut self,
        store: &ParamStore,
        rx: RtConsumer,
    ) -> Result<(), AttachError> {
        let map = bind_console(&self.topo).map_err(AttachError::Bind)?;
        self.params
            .attach_consumer(store, map, rx)
            .map_err(AttachError::Pipeline)?;
        self.params.sync_all(store, &mut self.engine);
        Ok(())
    }

    /// Hand the store's RT consumer back (control thread, never while the console cycles); the
    /// console keeps its processor state and runs on the direct lane only.
    pub fn detach_store(&mut self) -> Option<RtConsumer> {
        self.params.detach()
    }

    /// The parameter pipeline (statistics, map, budget).
    pub fn params(&self) -> &ParamPipeline {
        &self.params
    }

    /// The parameter pipeline (between cycles).
    pub fn params_mut(&mut self) -> &mut ParamPipeline {
        &mut self.params
    }

    /// Pipeline statistics (clone to a control thread).
    pub fn param_stats(&self) -> std::sync::Arc<PipelineStats> {
        self.params.stats()
    }

    /// What the last cycle's parameter apply did.
    pub fn last_apply(&self) -> ApplyReport {
        self.last_apply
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
        self.last_apply = self.params.apply(&mut self.engine);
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
            // X051: recordings (crate::record)
            m.bank().record().capture(&self.engine, self.cfg.block);
        }
        for b in 0..BUSES {
            let p = Port::node(self.topo.buses[b], crate::strip::tap::POST);
            self.engine.copy_to_external(p, EXT_BUS_FEEDBACK + b);
        }
        for ch in 0..2 {
            let p = Port::node(self.topo.monitor, ch);
            self.engine.copy_to_external(p, EXT_MONITOR + ch as usize);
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

    /// Fill aux-in source `k` (`0..6` aux jacks, `6`/`7` USB player L/R) for the next cycle
    /// (silence by default). Same as [`Console::input_mut`].
    pub fn aux_in_mut(&mut self, k: usize) -> &mut [f32] {
        self.engine.external_mut(EXT_AUX_IN + k)
    }

    /// Test-signal hook: the buffer of raw input `p` (local / AES50 / aux / USB / talkback, or
    /// card in) for the next cycle. Silence unless written; the content persists across cycles
    /// until overwritten (card in is overwritten by every [`Console::cycle`]). The routing
    /// decides which channels and outputs it reaches.
    pub fn input_mut(&mut self, p: Phys) -> &mut [f32] {
        self.engine.external_mut(p.external())
    }

    /// The routing table publisher (only once): hand it to a
    /// [`crate::routing::RoutingControl`] on the control thread. Until a table is published the
    /// console runs [`RoutingTable::passthrough`].
    pub fn take_routing(&mut self) -> Option<RoutingSender> {
        self.routing.take()
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        if let Some(m) = &self.meters {
            m.bank().set_attached(false);
            m.bank().rta().set_sample_rate(0);
            m.bank().loudness().set_sample_rate(0);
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
        let mut table = RoutingTable::passthrough(&t);
        table.outputs[OUT_CARD] = crate::routing::Route { src, gain: 1.0 };
        c.take_routing().unwrap().publish(table);
        tx.send(t.inputs[0], ParamMsg::Commit).unwrap();
        // the gains ramp across the first block: let them settle on silence
        c.warm_up(1);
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
        // first cycle ramps the fader (X03A block ramps); meter the settled second cycle
        c.cycle(|ch, b| b.fill(if ch == 2 { -0.8 } else { 0.0 }), |_, _| {});
        bank.clear();
        c.cycle(|ch, b| b.fill(if ch == 2 { -0.8 } else { 0.0 }), |_, _| {});
        let ch3 = |w| bank.take(m::strip_cell(m::strip::CH + 2, w));
        assert_eq!(ch3(m::word::IN), 0.8);
        assert_eq!(ch3(m::word::PRE_L), 0.4);
        assert_eq!(ch3(m::word::POST_L), 0.1);
        assert_eq!(bank.get(m::strip_cell(2, m::word::DYN_GR)), 6.0);
        assert_eq!(bank.get(m::strip_cell(2, m::word::GATE_GR)), 0.0);
        assert_eq!(bank.get(m::strip_cell(3, m::word::DYN_GR)), 0.0);
        assert_eq!(bank.take(m::input_cell(2)), 0.8);
        assert_eq!(bank.take(m::input_cell(3)), 0.0);
        // main LR = ch 3 post (pan centre, unity assign); card out 3 = ch 3 POST
        assert_eq!(bank.take(m::strip_cell(m::strip::LR, m::word::POST_R)), 0.1);
        assert_eq!(bank.take(m::output_cell(m::out::CARD + 2)), 0.1);
        assert_eq!(bank.cycles(), 2);
        drop(c);
        assert!(!bank.is_attached());
    }

    #[test]
    fn parallel_matches_serial_console() {
        let run = |workers: usize| {
            let mut c = Console::placeholder(cfg(workers)).unwrap();
            let t = c.topology().clone();
            let tx = c.param_sender();
            for (b, item) in t.buses.iter().enumerate().take(16) {
                for s in 0..48 {
                    let g = 0.01 * ((b * 48 + s) % 7) as f32;
                    tx.set(
                        *item,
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
