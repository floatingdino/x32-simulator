//! Forked from wing-simulator wing-engine `params/telemetry.rs` @ 957b406 (queue from [`crate::queue`]).
//!
//! RT -> control telemetry: fixed-capacity lock-free ring, single producer (the RT driver
//! thread) and single consumer (a control thread). No allocation after construction.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;

use crate::queue::BoundedQueue;

/// Telemetry record kinds.
pub mod kind {
    /// Gain reduction in dB (>= 0) of a dynamics/gate slot.
    pub const GAIN_REDUCTION_DB: u8 = 0;
    /// Linear peak level (max |L|,|R|) since the previous poll at a strip tap point; `block` is the
    /// tap index (strip-defined).
    pub const TAP_PEAK: u8 = 1;
    /// Gate state of a gate slot: its current gain (1 = open, 0 = fully closed / attenuated by
    /// the range); X039 meters derive the X32 gate LED from it.
    pub const GATE_STATE: u8 = 2;
    /// Dynamics key/envelope level in dB at the detector (for the X32 dynamics meter).
    pub const DYN_KEY_DB: u8 = 3;
    /// FX-type-specific `/meters/10` word (protocol units); `block` = `slot << 4 | word`
    /// (X039: prefer [`super::TelemetryWriter::fx_meter_words`]).
    pub const FX_METER10: u8 = 4;
    /// FX-type-specific `/meters/14` word (protocol units); `block` = `slot << 4 | word`.
    pub const FX_METER14: u8 = 5;
    /// Automix gain reduction in dB (>= 0) of automix channel `block` (`0..8`, ch 1-8; X03B).
    pub const AUTOMIX_GR_DB: u8 = 6;
}

/// One telemetry record (16 bytes, `Copy`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Telemetry {
    /// Graph node index of the source.
    pub node: u32,
    /// Block within the node (see the processor's block constants).
    pub block: u8,
    /// One of [`kind`].
    pub kind: u8,
    pub value: f32,
    /// Engine cycle (low 32 bits) the value belongs to.
    pub cycle: u32,
}

pub(crate) struct Shared {
    pub queue: BoundedQueue<Telemetry>,
    pub dropped: AtomicU64,
    pub rx_taken: AtomicBool,
}

impl Shared {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            queue: BoundedQueue::new(capacity),
            dropped: AtomicU64::new(0),
            rx_taken: AtomicBool::new(false),
        })
    }
}

/// Handed to [`crate::Processor::telemetry`] for one node.
pub struct TelemetryWriter<'a> {
    pub(crate) shared: &'a Shared,
    pub(crate) node: u32,
    pub(crate) cycle: u32,
    /// The node's meter cells, if metering is on (X013): gain-reduction records are also
    /// folded into the [`crate::meters::LevelBank`].
    pub(crate) meter: Option<crate::meters::GrTarget<'a>>,
}

impl TelemetryWriter<'_> {
    /// Publish a value. Lock-free, allocation-free; on a full ring the record is dropped and
    /// counted.
    #[inline]
    pub fn push(&mut self, block: u8, kind: u8, value: f32) {
        let t = Telemetry {
            node: self.node,
            block,
            kind,
            value,
            cycle: self.cycle,
        };
        if let Some(m) = &self.meter {
            m.record(block, kind, value);
        }
        if self.shared.queue.push(t).is_err() {
            self.shared.dropped.fetch_add(1, Relaxed);
        }
    }

    /// Meter words of FX slot `slot` (`0..8`), if metering is on: for an FX that runs as a strip
    /// insert (X040) and reports into its rack slot's words. RT-safe.
    #[inline]
    pub fn fx_meter_words(&self, slot: usize) -> Option<crate::meters::FxMeterWords<'_>> {
        let m = self.meter.as_ref()?;
        (slot < crate::meters::FX_SLOTS).then(|| crate::meters::FxMeterWords::new(m.bank, slot))
    }

    /// The meter words of the FX slot this writer belongs to (an FX node), if metering is on.
    #[inline]
    pub fn own_fx_meter_words(&self) -> Option<crate::meters::FxMeterWords<'_>> {
        let m = self.meter.as_ref()?;
        let k = m.strip.checked_sub(crate::meters::FX_OWNER)?;
        self.fx_meter_words(k)
    }
}

/// Control-side end of the telemetry ring (one per pipeline).
pub struct TelemetryRx {
    pub(crate) shared: Arc<Shared>,
}

impl TelemetryRx {
    /// Next record, oldest first.
    #[inline]
    pub fn pop(&mut self) -> Option<Telemetry> {
        self.shared.queue.pop()
    }

    /// Records dropped because the ring was full.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Relaxed)
    }
}
