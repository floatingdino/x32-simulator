//! The RT-side dispatcher: drains x32-model's coalescing change queue (and the direct message
//! lane) and feeds processors.
//!
//! Forked from wing-simulator wing-engine `params/pipeline.rs` @ 957b406. X32 changes: the store
//! hands out integer steps plus the *active definition index* at pop time (`Change::def`), so the
//! mirror keeps `(raw, def)` and decodes through precomputed tables; the selector is `/fx/N/type`
//! (model = FX type number); send groups compose several parameters into send gains; a direct
//! lane ([`super::ParamSender`]) carries engine-internal messages; the default budget drains the
//! whole store within two cycles.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use x32_model::{ParamId, ParamStore, RtConsumer};

use super::map::{Kind, ParamMap, ParamMapBuilder, SendPart, NONE, NO_INPUT, NO_MODEL};
use super::telemetry::{self, TelemetryRx, TelemetryWriter};
use super::{NodeMsg, ParamMsg, ParamSender, ProcessorAccess, TARGET_BASE};
use crate::graph::NodeId;
use crate::meters::{GrTarget, LevelBank};
use crate::queue::BoundedQueue;
use crate::sched::Engine;
use crate::strip::{block, param};

/// Pipeline tuning.
#[derive(Debug, Clone, Copy)]
pub struct PipelineConfig {
    /// Maximum store changes popped per cycle; 0 = half the store's parameter count (8423), so
    /// any recall, even one touching every parameter, is applied within two cycles. A change
    /// expands to 1 message, `1 + 64` for an FX type switch, up to 4 for a send-tap switch.
    pub budget: usize,
    /// Direct-lane queue capacity.
    pub direct_capacity: usize,
    /// Direct-lane messages applied per cycle at most.
    pub direct_budget: usize,
    /// Poll telemetry sources every N cycles (default 16 = 47 Hz at 48 kHz / 64).
    pub telemetry_every: u32,
    /// Telemetry ring capacity (rounded up to a power of two).
    pub telemetry_capacity: usize,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            budget: 0,
            direct_capacity: 1 << 14,
            direct_budget: 1024,
            telemetry_every: 16,
            telemetry_capacity: 4096,
        }
    }
}

/// Construction errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineError {
    /// The store's RT consumer was already taken.
    ConsumerTaken,
    /// The map addresses more graph nodes than the pipeline was built for.
    TooManyNodes,
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PipelineError::ConsumerTaken => "the ParamStore RT consumer was already taken",
            PipelineError::TooManyNodes => "the parameter map addresses unknown graph nodes",
        })
    }
}

impl std::error::Error for PipelineError {}

/// What one `apply` did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Store changes popped.
    pub changes: usize,
    /// Direct-lane messages popped.
    pub direct: usize,
    /// Messages delivered (excluding commits).
    pub messages: usize,
    /// Nodes committed.
    pub nodes: usize,
    /// The store budget was exhausted (more changes may be pending).
    pub saturated: bool,
}

/// Lock-free counters readable from any thread.
#[derive(Debug, Default)]
pub struct PipelineStats {
    changes: AtomicU64,
    messages: AtomicU64,
    saturated_cycles: AtomicU64,
    max_changes_per_cycle: AtomicU64,
}

/// Plain copy of [`PipelineStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub changes: u64,
    pub messages: u64,
    pub saturated_cycles: u64,
    pub max_changes_per_cycle: u64,
}

impl PipelineStats {
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            changes: self.changes.load(Relaxed),
            messages: self.messages.load(Relaxed),
            saturated_cycles: self.saturated_cycles.load(Relaxed),
            max_changes_per_cycle: self.max_changes_per_cycle.load(Relaxed),
        }
    }
}

/// Control -> RT parameter dispatcher plus RT -> control telemetry publisher. Lives on the RT
/// driver thread; [`ParamPipeline::apply`] before and [`ParamPipeline::publish_telemetry`] after
/// each cycle (or [`ParamPipeline::run_cycle`]). See the module docs of [`super`].
pub struct ParamPipeline {
    rx: Option<RtConsumer>,
    map: ParamMap,
    mirror_raw: Box<[i32]>,
    mirror_def: Box<[u16]>,
    cur_model: Box<[u16]>,
    touched: Vec<u32>,
    touched_flag: Box<[bool]>,
    num_nodes: usize,
    budget: usize,
    cfg: PipelineConfig,
    stats: Arc<PipelineStats>,
    telem: Arc<telemetry::Shared>,
    telemetry_nodes: Box<[NodeId]>,
    direct: Arc<BoundedQueue<NodeMsg>>,
    messages: usize,
    /// Meter bank and, per telemetry node, its meter strip (`u32::MAX`: none) (X013).
    meters: Option<(Arc<LevelBank>, Box<[u32]>)>,
}

impl ParamPipeline {
    /// A pipeline for a graph of `num_nodes` nodes with only the direct lane (no store yet; see
    /// [`ParamPipeline::attach`]). Telemetry is polled from `telemetry_nodes`. Allocates (control
    /// thread).
    pub fn new(num_nodes: usize, telemetry_nodes: Vec<NodeId>, cfg: PipelineConfig) -> Self {
        Self {
            rx: None,
            map: ParamMapBuilder::new().build(),
            mirror_raw: Box::new([]),
            mirror_def: Box::new([]),
            cur_model: Box::new([]),
            touched: Vec::with_capacity(num_nodes),
            touched_flag: vec![false; num_nodes].into(),
            num_nodes,
            budget: cfg.budget.max(1),
            stats: Arc::new(PipelineStats::default()),
            telem: telemetry::Shared::new(cfg.telemetry_capacity),
            telemetry_nodes: telemetry_nodes.into(),
            direct: Arc::new(BoundedQueue::new(cfg.direct_capacity.max(1))),
            cfg,
            messages: 0,
            meters: None,
        }
    }

    /// Also fold gate / dynamics telemetry (`GAIN_REDUCTION_DB`, `GATE_STATE`) into `bank`:
    /// telemetry node `k` writes the cells of meter strip `strips[k]` (`u32::MAX` or missing:
    /// none) (X013, [`crate::meters`]). Control thread, between cycles.
    pub fn set_meters(&mut self, bank: Arc<LevelBank>, mut strips: Vec<u32>) {
        strips.resize(self.telemetry_nodes.len(), u32::MAX);
        self.meters = Some((bank, strips.into()));
    }

    /// Take `store`'s RT consumer and bind it through `map`; prepares the mirrors from the store's
    /// current state. Allocates (control thread, between cycles). Call
    /// [`ParamPipeline::sync_all`] next to push the full state into the processors.
    pub fn attach(&mut self, store: &ParamStore, map: ParamMap) -> Result<(), PipelineError> {
        if map.num_graph_nodes > self.num_nodes {
            return Err(PipelineError::TooManyNodes);
        }
        let rx = store
            .take_rt_consumer()
            .ok_or(PipelineError::ConsumerTaken)?;
        self.attach_consumer(store, map, rx)
    }

    /// [`ParamPipeline::attach`] with a consumer handed back by [`ParamPipeline::detach`] of an
    /// earlier pipeline on the same `store` (a console rebuilt for a new sample rate).
    /// Allocates (control thread, between cycles).
    pub fn attach_consumer(
        &mut self,
        store: &ParamStore,
        map: ParamMap,
        rx: RtConsumer,
    ) -> Result<(), PipelineError> {
        if map.num_graph_nodes > self.num_nodes {
            return Err(PipelineError::TooManyNodes);
        }
        self.mirror_raw = map.mirror_ids.iter().map(|&id| store.get_raw(id)).collect();
        self.mirror_def = map
            .mirror_ids
            .iter()
            .map(|&id| store.def_index(id))
            .collect();
        self.cur_model = vec![NO_MODEL; map.insts.len()].into();
        self.budget = match self.cfg.budget {
            0 => store.schema().param_count().div_ceil(2),
            b => b,
        };
        self.map = map;
        self.rx = Some(rx);
        Ok(())
    }

    /// Give up the store's RT consumer (control thread, between cycles or after the RT thread
    /// ended) so another pipeline can [`ParamPipeline::attach_consumer`] it. The pipeline is
    /// back on the direct lane only.
    pub fn detach(&mut self) -> Option<RtConsumer> {
        self.rx.take()
    }

    /// Whether a store is attached.
    pub fn is_attached(&self) -> bool {
        self.rx.is_some()
    }

    /// The dispatch tables.
    pub fn map(&self) -> &ParamMap {
        &self.map
    }

    /// Store changes popped per cycle at most.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Change the per-cycle store budget (>= 1).
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget.max(1);
    }

    /// Shared statistics (clone to a control thread).
    pub fn stats(&self) -> Arc<PipelineStats> {
        self.stats.clone()
    }

    /// A direct-lane sender for control threads (engine-internal messages, tests).
    pub fn sender(&self) -> ParamSender {
        ParamSender(self.direct.clone())
    }

    /// The control-side telemetry receiver (only once).
    pub fn telemetry_rx(&self) -> Option<TelemetryRx> {
        (!self.telem.rx_taken.swap(true, Relaxed)).then(|| TelemetryRx {
            shared: self.telem.clone(),
        })
    }

    /// Current FX type number the RT side holds for the `i`-th bound FX slot, if any.
    pub fn current_model(&self, i: usize) -> Option<u16> {
        self.cur_model.get(i).copied().filter(|&m| m != NO_MODEL)
    }

    #[inline]
    fn send<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P, node: u32, msg: ParamMsg) {
        procs.processor(NodeId(node)).set_param(&msg);
        self.messages += 1;
        let f = &mut self.touched_flag[node as usize];
        if !*f {
            *f = true;
            // capacity == number of graph nodes and each node is pushed once: never reallocates
            self.touched.push(node);
        }
    }

    /// Dispatch one change. RT-safe.
    #[inline]
    fn dispatch<P: ProcessorAccess + ?Sized>(
        &mut self,
        procs: &mut P,
        id: u16,
        def: u16,
        raw: i32,
    ) {
        let b = match self.map.node_map.get(id as usize) {
            Some(&b) if b != NONE => self.map.bindings[b as usize],
            _ => return,
        };
        match b.kind {
            Kind::Plain { param, table } => {
                let value = self.map.values.decode(table, raw);
                self.send(
                    procs,
                    b.node,
                    ParamMsg::Set {
                        block: b.block,
                        param,
                        value,
                    },
                );
            }
            Kind::Target { inst, pos } => {
                let i = &self.map.insts[inst as usize];
                let ix = i.base as usize + pos as usize;
                self.mirror_raw[ix] = raw;
                self.mirror_def[ix] = def;
                let cur = self.cur_model[inst as usize];
                // Forward only when stored under the definition the current type expects at this
                // position; otherwise a type change is still pending (it picks the value up from
                // the mirror).
                if cur != NO_MODEL && self.map.fx.expected(cur, pos as usize) == Some(def) {
                    let value = self.map.values.decode_def(def, raw);
                    self.send(
                        procs,
                        b.node,
                        ParamMsg::Set {
                            block: b.block,
                            param: TARGET_BASE + pos,
                            value,
                        },
                    );
                }
            }
            Kind::Selector { inst } => self.select(procs, inst as usize, raw),
            Kind::Mix { field, table } => {
                let value = self.map.values.decode(table, raw);
                if let Some(m) = self.map.mix.as_mut() {
                    m.set(field, value);
                }
            }
            Kind::Fanout {
                first,
                count,
                table,
            } => {
                let value = self.map.values.decode(table, raw);
                for k in first..first + count {
                    let t = self.map.fanout[k as usize];
                    let msg = ParamMsg::Set {
                        block: t.block,
                        param: t.param,
                        value,
                    };
                    self.send(procs, t.node, msg);
                }
            }
            Kind::Send { group, part, table } => {
                let g = group as usize;
                match part {
                    SendPart::On => self.map.groups[g].on = raw != 0,
                    SendPart::Level => self.map.groups[g].gain = self.map.values.decode(table, raw),
                    SendPart::Type { pair } => {
                        self.map.groups[g].ty = raw.clamp(0, u8::MAX as i32) as u8;
                        if pair {
                            self.map.groups[g + 1].ty = raw.clamp(0, u8::MAX as i32) as u8;
                            self.emit_group(procs, g + 1, false);
                        }
                    }
                }
                self.emit_group(procs, g, false);
            }
        }
    }

    /// Bring send group `g`'s gains in line with its state (`force`: rewrite every input).
    fn emit_group<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P, g: usize, force: bool) {
        let grp = self.map.groups[g];
        let node = grp.node;
        let target = if grp.on { grp.gain * grp.scale } else { 0.0 };
        let new = if (grp.ty as usize) < grp.n_types as usize {
            grp.inputs[grp.ty as usize]
        } else {
            [NO_INPUT; 2]
        };
        let set = |p: &mut Self, procs: &mut P, input: u16, value: f32| {
            p.send(
                procs,
                node,
                ParamMsg::Set {
                    block: block::MIX,
                    param: param::SEND + input,
                    value,
                },
            );
        };
        if force {
            for inputs in grp.inputs.iter().take(grp.n_types as usize) {
                for &i in inputs {
                    if i != NO_INPUT && !new.contains(&i) {
                        set(self, procs, i, 0.0);
                    }
                }
            }
        } else {
            for &i in &grp.hot {
                if i != NO_INPUT && !new.contains(&i) {
                    set(self, procs, i, 0.0);
                }
            }
        }
        for (k, &i) in new.iter().enumerate() {
            if i != NO_INPUT && (force || grp.hot[k] != i || grp.hot_gain != target) {
                set(self, procs, i, target);
            }
        }
        let grp = &mut self.map.groups[g];
        grp.hot = new;
        grp.hot_gain = target;
    }

    /// FX type change: `Model` first, then the new type's complete parameter set.
    fn select<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P, inst: usize, raw: i32) {
        let i = &self.map.insts[inst];
        let (node, blk, base) = (i.node, i.block, i.base as usize);
        let Some(model) = self.map.schema.fx_type_number(i.slot as usize, raw) else {
            return;
        };
        let model = model as u16;
        if self.cur_model[inst] == model {
            return;
        }
        self.cur_model[inst] = model;
        self.send(procs, node, ParamMsg::Model { block: blk, model });
        for pos in 0..x32_model::schema::FX_PARAMS {
            let Some(exp) = self.map.fx.expected(model, pos) else {
                continue;
            };
            let ix = base + pos;
            let r = if self.mirror_def[ix] == exp {
                self.mirror_raw[ix]
            } else {
                self.map.fx.default(model, pos)
            };
            let value = self.map.values.decode_def(exp, r);
            self.send(
                procs,
                node,
                ParamMsg::Set {
                    block: blk,
                    param: TARGET_BASE + pos as u16,
                    value,
                },
            );
        }
    }

    /// Let the mix composer emit the gains of every strip it marked dirty (`force`: all).
    fn flush_mix<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P, force: bool) {
        // taken out for the call (moving the Option does not allocate)
        let Some(mut mix) = self.map.mix.take() else {
            return;
        };
        mix.flush(force, |node, param, value| {
            self.send(
                procs,
                node,
                ParamMsg::Set {
                    block: block::MIX,
                    param,
                    value,
                },
            )
        });
        self.map.mix = Some(mix);
    }

    fn commit<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P) -> usize {
        let n = self.touched.len();
        for k in 0..n {
            let node = self.touched[k];
            self.touched_flag[node as usize] = false;
            procs.processor(NodeId(node)).set_param(&ParamMsg::Commit);
        }
        self.touched.clear();
        n
    }

    /// Drain up to `budget` store changes and up to `direct_budget` direct-lane messages (in that
    /// order) and deliver them, then `Commit` every touched node. RT-safe: no allocation, locks or
    /// syscalls. Call on the driver thread before the cycle.
    pub fn apply<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P) -> ApplyReport {
        self.messages = 0;
        let n_nodes = procs.num_nodes().min(self.num_nodes);
        let mut changes = 0;
        if let Some(mut rx) = self.rx.take() {
            while changes < self.budget {
                let Some(c) = rx.pop() else { break };
                changes += 1;
                self.dispatch(procs, c.param, c.def, c.raw);
            }
            self.rx = Some(rx);
        }
        self.flush_mix(procs, false);
        let mut direct = 0;
        while direct < self.cfg.direct_budget {
            let Some(m) = self.direct.pop() else { break };
            direct += 1;
            if (m.node as usize) < n_nodes && m.msg != ParamMsg::Commit {
                self.send(procs, m.node, m.msg);
            }
        }
        let messages = self.messages;
        let nodes = self.commit(procs);
        let saturated = changes == self.budget;
        if changes > 0 {
            let s = &self.stats;
            s.changes.fetch_add(changes as u64, Relaxed);
            s.max_changes_per_cycle.fetch_max(changes as u64, Relaxed);
            if saturated {
                s.saturated_cycles.fetch_add(1, Relaxed);
            }
        }
        if messages > 0 {
            self.stats.messages.fetch_add(messages as u64, Relaxed);
        }
        ApplyReport {
            changes,
            direct,
            messages,
            nodes,
            saturated,
        }
    }

    /// Push the store's complete current state for every bound parameter (FX types first, every
    /// send-sum input of every group rewritten) and commit. Use before starting audio or after
    /// re-binding. Allocation-free, but O(bound params).
    pub fn sync_all<P: ProcessorAccess + ?Sized>(&mut self, store: &ParamStore, procs: &mut P) {
        for k in 0..self.map.mirror_ids.len() {
            let id = self.map.mirror_ids[k];
            self.mirror_raw[k] = store.get_raw(id);
            self.mirror_def[k] = store.def_index(id);
        }
        self.cur_model.fill(NO_MODEL);
        for k in 0..self.map.insts.len() {
            let sel = self.map.insts[k].selector;
            self.select(procs, k, store.get_raw(sel));
        }
        for k in 0..self.map.bound.len() {
            let id: ParamId = self.map.bound[k];
            let b = self.map.bindings[self.map.node_map[id.index()] as usize];
            match b.kind {
                Kind::Selector { .. } => {}
                Kind::Send { group, part, table } => {
                    // state only; the groups are written below
                    let raw = store.get_raw(id);
                    let g = &mut self.map.groups[group as usize];
                    match part {
                        SendPart::On => g.on = raw != 0,
                        SendPart::Level => g.gain = self.map.values.decode(table, raw),
                        SendPart::Type { pair } => {
                            let t = raw.clamp(0, u8::MAX as i32) as u8;
                            g.ty = t;
                            if pair {
                                self.map.groups[group as usize + 1].ty = t;
                            }
                        }
                    }
                }
                _ => self.dispatch(procs, id.0, store.def_index(id), store.get_raw(id)),
            }
        }
        for g in 0..self.map.groups.len() {
            self.emit_group(procs, g, true);
        }
        self.flush_mix(procs, true);
        self.commit(procs);
    }

    /// Poll telemetry sources if `cycle` is a polling cycle. RT-safe. Call after the cycle.
    pub fn publish_telemetry<P: ProcessorAccess + ?Sized>(&mut self, procs: &mut P, cycle: u64) {
        let every = self.cfg.telemetry_every.max(1) as u64;
        if !cycle.is_multiple_of(every) {
            return;
        }
        for k in 0..self.telemetry_nodes.len() {
            let node = self.telemetry_nodes[k];
            let meter = self.meters.as_ref().and_then(|(bank, strips)| {
                let s = strips[k];
                (s != u32::MAX).then_some(GrTarget {
                    bank,
                    strip: s as usize,
                })
            });
            let mut w = TelemetryWriter {
                shared: &self.telem,
                node: node.0,
                cycle: cycle as u32,
                meter,
            };
            procs.processor(node).telemetry(&mut w);
        }
    }

    /// `apply`, one engine cycle, `publish_telemetry`. RT-safe.
    pub fn run_cycle(&mut self, engine: &mut Engine) -> Duration {
        self.apply(engine);
        let dt = engine.process_cycle();
        let c = engine.cycle();
        self.publish_telemetry(engine, c);
        dt
    }
}
