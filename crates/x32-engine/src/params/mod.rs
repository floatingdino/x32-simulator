//! Control -> RT parameter pipeline and RT -> control telemetry (X03A).
//!
//! Forked from wing-simulator wing-engine `params/` @ 957b406 (`mod.rs`, `map.rs`, `pipeline.rs`,
//! `telemetry.rs`, and `FaderGain` / `ModelSlot` from `strip.rs`), ported onto x32-model's
//! [`ParamStore`](x32_model::ParamStore) / [`RtConsumer`](x32_model::RtConsumer) /
//! `Change::def`. X021's stand-in `ParamQueue` is gone; its direct message lane survives as
//! [`ParamSender`] inside the pipeline.
//!
//! # Data flow
//!
//! ```text
//!  control threads                    RT driver thread (before each cycle)            processors
//!  ParamStore::set* / apply_line      ParamPipeline::apply                             set_param(ParamMsg)
//!  (X32-Edit OSC, scene recall)       pop <= budget changes (id, def, raw step)          Set / Model / Commit
//!     --coalescing change queue-->    node_map[id] -> binding (graph node, block, kind)
//!       (RtConsumer, 1 slot/param)    raw step -> f32 via precomputed tables (values.rs)
//!                                     FX type ordering + mirror; send groups
//!  ParamSender (direct lane) ------>  then <= direct_budget direct messages
//!                                     Commit once per touched node
//!  TelemetryRx::pop  <--SPSC ring---  ParamPipeline::publish_telemetry (after cycle)    telemetry(writer)
//! ```
//!
//! * **Ids**: the store's dense [`x32_model::ParamId`] (16,846) indexes `node_map` directly
//!   (one `u32` each); bindings are built off-RT by [`ParamMapBuilder`] /
//!   [`console_map::bind_console`].
//! * **Typed values off-RT**: the store holds integer steps. Every step a bound parameter can take
//!   is converted when the map is built ([`values`]: tapers, `exp`, numeric enum tokens, the
//!   binding's [`Conv`] such as dB -> linear gain), so the RT side decodes with one bounded table
//!   read. FX parameters decode under the definition the change was stored with (`Change::def`).
//! * **Mix composer** (X036, [`crate::mix::MixLogic`]): fader, mute, pan, sends, assigns, links,
//!   mute groups and DCAs are `Kind::Mix` bindings; the dispatcher feeds their decoded values to
//!   the composer, which after the cycle's pops emits only the changed strip / send-sum gains.
//!   The older generic *send groups* ([`ParamMapBuilder::send_group`]) remain for other callers.
//! * **Smoothing (RT side)**: the strip skeleton ramps fader/mute/pan and every send gain
//!   linearly across the next block ([`strip::BlockGain`] semantics in `crate::strip`), so no
//!   parameter change produces a step in the audio. DSP blocks smooth their own coefficients
//!   ([`strip::FaderGain`] one-pole helper, x32-dsp `smooth`); FX type changes crossfade in
//!   [`strip::ModelSlot`].
//!
//! # Processor contract (what X031-X040 implement)
//!
//! * `Processor::set_param(&ParamMsg)` is called on the RT driver thread between cycles, never
//!   concurrently with `process`. It must not allocate, lock, block or log. Strip nodes forward
//!   `block::slot(s)` messages to `StripBlock::set_param(param, value)` /
//!   `set_model` / `commit`.
//! * `Set { block, param, value }`: `value` is the engineering value (dB, Hz, ms, %, 0/1, enum
//!   index, numeric-enum number such as the compressor ratio), already range-checked by the store.
//!   Parameter numbers per block: [`console_map::layout`] and `crate::strip::param`.
//! * Several `Set`s for one node may arrive in a cycle; then exactly one `Commit` for every node
//!   that received anything. Blocks should accumulate in `set_param` and recompute coefficients
//!   once in `commit` (block rate), and smooth audible changes themselves (zipper-free).
//! * `Model { block, model }` (FX slots: the X32 FX type number, index into
//!   `Schema::fx_types`) always precedes the new model's complete parameter set (`Set { param:
//!   TARGET_BASE + pos }` for every used position) in the same cycle.
//! * At attach ([`ParamPipeline::sync_all`]) every bound parameter is delivered once.
//! * `Processor::telemetry(&mut TelemetryWriter)` runs after the cycle every
//!   `telemetry_every` cycles; push `(block, kind, value)` records ([`telemetry_kind`]).
//!
//! # Ordering guarantee (FX type before FX parameters)
//!
//! A type switch in x32-model stores `/fx/N/type`, then the new type's defaults into all 64
//! `/fx/N/par` (each notified). The queue is FIFO but coalescing and the drain is bounded, so
//! the RT side may see the type in one cycle and the parameters in the next, and an FX parameter
//! carries the definition that was active when it was *popped*. The dispatcher mirrors `(raw,
//! def)` of every FX parameter and forwards one only if `def` is the one the current type expects
//! at that position; on a type change it sends `Model` and then the full parameter set (mirrored
//! values whose definition matches, type defaults for the rest). A block therefore never
//! interprets a value under the wrong type, and once the queue is drained its state equals the
//! store's.
//!
//! # Bounded work and scene recall
//!
//! `apply` pops at most `budget` changes per cycle; the default is half the store's parameter
//! count, so even a recall that changes every parameter lands within **two cycles** (Rivers.scn:
//! one). The store queue holds each parameter at most once (capacity = parameter count): it
//! cannot overflow, and anything over budget stays queued (coalescing further). Recall is staged
//! in the store and applied incrementally (not a frame swap): per-block consistency comes from
//! the ordering rules, click-freedom from the RT smoothing. Cost: see `benches/params.rs` and
//! docs/research/engine.md.
//!
//! # Off-RT change consumers
//!
//! Control-side state derived from the store (X025 routing refresh) uses a store hook, not the
//! RT queue: [`watch::ChangeWatch`].
//!
//! # Telemetry
//!
//! Registered nodes get `telemetry(writer)` every `telemetry_every` cycles after the cycle;
//! records go into a fixed-capacity lock-free ring ([`TelemetryRx`]). A full ring drops the
//! record and counts it (latest-value data: the control side must keep up). Kinds:
//! [`telemetry_kind`] (gain reduction, gate state, tap peaks).

pub mod console_map;
mod map;
mod pipeline;
pub mod strip;
mod telemetry;
pub mod values;
pub mod watch;

pub use map::{BindError, ParamMap, ParamMapBuilder, SendPart, MAX_SEND_TYPES, TARGET_BASE};
pub use pipeline::{
    ApplyReport, ParamPipeline, PipelineConfig, PipelineError, PipelineStats, StatsSnapshot,
};
pub use telemetry::{kind as telemetry_kind, Telemetry, TelemetryRx, TelemetryWriter};
pub use values::Conv;

use std::sync::Arc;

use crate::graph::{Graph, NodeId, Processor};
use crate::queue::BoundedQueue;
use crate::sched::Engine;

/// A parameter message delivered to a processor's [`Processor::set_param`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ParamMsg {
    /// A parameter value in engineering units (dB, Hz, ms, %, 0/1, enum index, numeric-enum
    /// value, linear gain where the binding converts). `param < TARGET_BASE`: fixed parameter of
    /// the block; `param >= TARGET_BASE`: model target `param - TARGET_BASE` of the block's
    /// current model.
    Set { block: u8, param: u16, value: f32 },
    /// The block's model / type selector changed to `model` (FX: type number). Always precedes the
    /// new model's parameter values.
    Model { block: u8, model: u16 },
    /// End of this cycle's messages for the node: apply accumulated changes.
    #[default]
    Commit,
}

/// Access to processors by graph node id (implemented for [`Engine`] and [`Graph`]; tests may
/// implement it for plain collections).
pub trait ProcessorAccess {
    fn processor(&mut self, id: NodeId) -> &mut dyn Processor;
    /// Number of nodes (valid ids are `0..len`).
    fn num_nodes(&self) -> usize;
}

impl ProcessorAccess for Engine {
    #[inline]
    fn processor(&mut self, id: NodeId) -> &mut dyn Processor {
        self.processor_mut(id)
    }
    fn num_nodes(&self) -> usize {
        self.graph().num_nodes()
    }
}

impl ProcessorAccess for Graph {
    #[inline]
    fn processor(&mut self, id: NodeId) -> &mut dyn Processor {
        self.processor_mut(id)
    }
    fn num_nodes(&self) -> usize {
        Graph::num_nodes(self)
    }
}

/// A message addressed to a node (direct lane).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeMsg {
    /// Target node index.
    pub node: u32,
    /// The message (`Set` or `Model`; `Commit` is generated by the pipeline).
    pub msg: ParamMsg,
}

/// Direct-lane sender (clone freely: the queue is multi-producer): engine-internal messages that
/// are not store parameters (routing computed by X023, tests). Applied after the store's changes
/// in the same cycle.
#[derive(Clone)]
pub struct ParamSender(Arc<BoundedQueue<NodeMsg>>);

impl ParamSender {
    /// Queue `msg` for `node`; gives it back when the queue is full. Lock-free.
    pub fn send(&self, node: NodeId, msg: ParamMsg) -> Result<(), ParamMsg> {
        self.0
            .push(NodeMsg { node: node.0, msg })
            .map_err(|m| m.msg)
    }

    /// Shorthand for `send(node, Set { block, param, value })`.
    pub fn set(&self, node: NodeId, block: u8, param: u16, value: f32) -> Result<(), ParamMsg> {
        self.send(
            node,
            ParamMsg::Set {
                block,
                param,
                value,
            },
        )
    }
}

#[cfg(test)]
mod tests;
