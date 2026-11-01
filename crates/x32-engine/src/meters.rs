//! Real-time meter publication (X013): per-cycle peak levels and gain reduction measured on the
//! RT driver thread and handed to the OSC meter sender through a lock-free [`LevelBank`].
//!
//! Forked from wing-simulator wing-engine `meters.rs` @ 957b406 (`LevelBank`, `abs_max`,
//! `PortMeters`); the cell layout is new and follows the X32 meter catalogue
//! (docs/research/protocol.md 7.3), so `x32_proto::meters` can build every `/meters/N` blob
//! from it.
//!
//! ```text
//! RT driver thread, after each cycle (Console::end_cycle)            OSC server thread (20 Hz)
//!   PortMeters::capture: abs_max of each metered port ─ fetch_max ─▶ LevelBank ─ take (swap 0) ─▶
//!   ParamPipeline::publish_telemetry: gate / dyn GR, GATE_STATE ─ store ─▶   x32_proto BankMeters
//! ```
//!
//! * **What is measured**: the absolute block peak ([`abs_max`]), folded into the cell with an
//!   atomic max, so a cell holds the peak since the sender last took it (no transient between
//!   two 50 ms meter blobs is lost). X32 meter words are single levels (protocol.md 7.2: linear,
//!   1.0 = 0 dBFS), so no RMS is computed. Ballistics (decay) are the reader's job.
//! * **Gain reduction** cells hold the latest GR (dB, >= 0) a strip slot reported through
//!   [`crate::Processor::telemetry`] ([`crate::params::telemetry_kind::GAIN_REDUCTION_DB`] from
//!   block `strip::block::slot(Gate | Dyn)`, or the gate's `GATE_STATE` gain as dB), stored as-is (telemetry runs every
//!   `telemetry_every` cycles; a latest-value cell does not flicker between polls).
//! * **Cost**: one integer max reduction per metered port and one `fetch_max` per non-silent
//!   cell; zero cells cost nothing. No locks, no allocation.
//!
//! # Cell layout
//!
//! | cells | what | source |
//! |---|---|---|
//! | [`STRIPS`] x [`STRIP_WORDS`] | per strip in X32 meter order ([`strip`]: ch 1-32, aux 1-8, fxrtn 1-8, bus 1-16, mtx 1-6, LR, M/C): [`word`] IN, PRE L/R, POST L/R, gate GR, dyn GR | strip taps IN, PRE, POST; telemetry |
//! | [`INPUTS`] | input sources: card in 1-32, aux in 1-8 | engine externals |
//! | [`OUTPUTS`] | outputs: local out 1-16, aux out 1-6, card out 1-32 | output-patch ports |
//! | [`FX_SLOTS`] x [`FX_WORDS`] | FX slot return L/R (send L/R: X039/X040) | FX node outputs |
//!
//! Mono strips write only the `_L` words; the main LR writes both.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use crate::graph::Port;
use crate::sched::Engine;
use crate::strip::tap;
use crate::topology::{
    Topology, AUX_INS, AUX_OUTS, BUSES, CARD_CHANNELS, EXT_AUX_IN, EXT_CARD_IN, INPUT_STRIPS,
    LOCAL_OUTS, MATRICES, OUT_AUX, OUT_CARD, OUT_LOCAL,
};

/// Strips in X32 meter order (`/meters/6` strip index `0..72`).
pub const STRIPS: usize = INPUT_STRIPS + BUSES + MATRICES + 2;

/// X32 meter strip indices (`/meters/6` argument).
pub mod strip {
    use crate::topology::{AUX_INS, BUSES, CHANNELS, FX_RETURNS, MATRICES};

    /// Channel 1.
    pub const CH: usize = 0;
    /// Aux in 1.
    pub const AUX: usize = CH + CHANNELS;
    /// FX return 1L.
    pub const FXRTN: usize = AUX + AUX_INS;
    /// Bus 1.
    pub const BUS: usize = FXRTN + FX_RETURNS;
    /// Matrix 1.
    pub const MTX: usize = BUS + BUSES;
    /// Main LR.
    pub const LR: usize = MTX + MATRICES;
    /// Mono / centre.
    pub const MC: usize = LR + 1;
}

/// Cells per strip.
pub const STRIP_WORDS: usize = 7;

/// Word offsets within a strip.
pub mod word {
    /// Tap IN/LC (input strips: after trim/low cut; bus/matrix/main: the send sum).
    pub const IN: usize = 0;
    /// Tap PRE (after the whole chain, pre mute/fader), left / mono.
    pub const PRE_L: usize = 1;
    pub const PRE_R: usize = 2;
    /// Tap POST (post mute and fader), left / mono.
    pub const POST_L: usize = 3;
    pub const POST_R: usize = 4;
    /// Gate gain reduction (dB, latest).
    pub const GATE_GR: usize = 5;
    /// Dynamics gain reduction (dB, latest).
    pub const DYN_GR: usize = 6;
}

/// Input source cells (card in 1-32, aux in 1-8).
pub const INPUTS: usize = CARD_CHANNELS + AUX_INS;
/// Output cells (local out 1-16, aux out 1-6, card out 1-32).
pub const OUTPUTS: usize = LOCAL_OUTS + AUX_OUTS + CARD_CHANNELS;
/// FX slots.
pub const FX_SLOTS: usize = crate::topology::FX_SLOTS;
/// Cells per FX slot ([`fx_word`]).
pub const FX_WORDS: usize = 4;

/// FX slot cell offsets.
pub mod fx_word {
    /// Signal into the effect (send), left / right. Not measured yet (X039/X040).
    pub const SEND_L: usize = 0;
    pub const SEND_R: usize = 1;
    /// Effect output (return), left / right.
    pub const RTN_L: usize = 2;
    pub const RTN_R: usize = 3;
}

/// First input-source cell.
pub const INPUT_BASE: usize = STRIPS * STRIP_WORDS;
/// First output cell.
pub const OUTPUT_BASE: usize = INPUT_BASE + INPUTS;
/// First FX cell.
pub const FX_BASE: usize = OUTPUT_BASE + OUTPUTS;
/// Total cells.
pub const CELLS: usize = FX_BASE + FX_SLOTS * FX_WORDS;

/// Output cell offsets (relative to [`OUTPUT_BASE`]).
pub mod out {
    use crate::topology::{AUX_OUTS, LOCAL_OUTS};
    /// Local XLR out 1.
    pub const LOCAL: usize = 0;
    /// Aux out 1.
    pub const AUX: usize = LOCAL + LOCAL_OUTS;
    /// Card out 1.
    pub const CARD: usize = AUX + AUX_OUTS;
}

/// Cell of strip word `w`.
#[inline]
pub const fn strip_cell(strip: usize, w: usize) -> usize {
    strip * STRIP_WORDS + w
}

/// Cell of input source `k` (card in `0..32`, then aux in `0..8`).
#[inline]
pub const fn input_cell(k: usize) -> usize {
    INPUT_BASE + k
}

/// Cell of output `k` ([`out`] offsets).
#[inline]
pub const fn output_cell(k: usize) -> usize {
    OUTPUT_BASE + k
}

/// Cell `w` ([`fx_word`]) of FX slot `slot` (`0..8`).
#[inline]
pub const fn fx_cell(slot: usize, w: usize) -> usize {
    FX_BASE + slot * FX_WORDS + w
}

/// Absolute peak of a block. Works on the IEEE bit patterns (`|x|` = sign bit cleared; for
/// non-negative floats the integer order is the numeric order), which makes the reduction an
/// associative integer max that LLVM vectorises. NaN samples read as +inf (a broken signal
/// meters as over, not as silence).
#[inline]
pub fn abs_max(x: &[f32]) -> f32 {
    const ABS: u32 = 0x7fff_ffff;
    const INF: u32 = 0x7f80_0000;
    let m = x.iter().fold(0u32, |m, v| m.max(v.to_bits() & ABS));
    f32::from_bits(m.min(INF))
}

/// Latest levels, one atomic `f32` per cell ([`CELLS`]). Written from the RT thread, read by
/// the meter sender. Level cells hold the peak since the last [`LevelBank::take`]; GR cells the
/// latest value ([`LevelBank::set`] / [`LevelBank::get`]).
pub struct LevelBank {
    cells: Box<[AtomicU32]>,
    attached: AtomicBool,
    cycles: AtomicU64,
}

impl Default for LevelBank {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for LevelBank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LevelBank")
            .field("cells", &self.cells.len())
            .field("attached", &self.is_attached())
            .field("cycles", &self.cycles())
            .finish()
    }
}

impl LevelBank {
    /// All cells zero. Allocates.
    pub fn new() -> Self {
        Self {
            cells: (0..CELLS).map(|_| AtomicU32::new(0)).collect(),
            attached: AtomicBool::new(false),
            cycles: AtomicU64::new(0),
        }
    }

    /// `Arc::new(LevelBank::new())`.
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }

    /// Fold a non-negative level into a cell (atomic max). `v <= 0`, NaN and out-of-range
    /// cells are ignored. RT-safe.
    #[inline]
    pub fn peak(&self, cell: usize, v: f32) {
        if v > 0.0 {
            if let Some(c) = self.cells.get(cell) {
                // non-negative IEEE floats order like their bit patterns
                c.fetch_max(v.to_bits(), Relaxed);
            }
        }
    }

    /// Store a value (latest-value cells: gain reduction). NaN and out-of-range cells are
    /// ignored. RT-safe.
    #[inline]
    pub fn set(&self, cell: usize, v: f32) {
        if !v.is_nan() {
            if let Some(c) = self.cells.get(cell) {
                c.store(v.to_bits(), Relaxed);
            }
        }
    }

    /// Read and clear a cell (0 when out of range).
    #[inline]
    pub fn take(&self, cell: usize) -> f32 {
        self.cells
            .get(cell)
            .map_or(0.0, |c| f32::from_bits(c.swap(0, Relaxed)))
    }

    /// Read a cell without clearing it.
    #[inline]
    pub fn get(&self, cell: usize) -> f32 {
        self.cells
            .get(cell)
            .map_or(0.0, |c| f32::from_bits(c.load(Relaxed)))
    }

    /// Clear every cell.
    pub fn clear(&self) {
        for c in self.cells.iter() {
            c.store(0, Relaxed);
        }
    }

    /// Mark whether an RT session is feeding the bank.
    pub fn set_attached(&self, on: bool) {
        self.attached.store(on, Relaxed);
    }

    /// An RT session is feeding the bank.
    pub fn is_attached(&self) -> bool {
        self.attached.load(Relaxed)
    }

    /// Count one metered cycle. RT-safe.
    #[inline]
    pub fn tick(&self) {
        self.cycles.fetch_add(1, Relaxed);
    }

    /// Cycles metered so far.
    pub fn cycles(&self) -> u64 {
        self.cycles.load(Relaxed)
    }
}

/// Where a telemetry source's gain-reduction records go: the strip's cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GrTarget<'a> {
    pub bank: &'a LevelBank,
    pub strip: usize,
}

impl GrTarget<'_> {
    /// Fold one telemetry record (strip slot block numbering, [`crate::strip::block`]). RT-safe.
    /// `GAIN_REDUCTION_DB` of the gate / dyn slot -> `GATE_GR` / `DYN_GR`; `GATE_STATE` (gate
    /// gain, 1 = open) -> `GATE_GR` as `-20 log10(gain)` dB, so a gate that reports either kind
    /// drives the gate meters (`/meters/1`, `/6`, `/16`). Other kinds are ignored.
    #[inline]
    pub fn record(&self, block: u8, kind: u8, value: f32) {
        use crate::params::telemetry_kind::{GAIN_REDUCTION_DB, GATE_STATE};
        use crate::strip::{block as blk, Slot};
        let gate = block == blk::slot(Slot::Gate);
        let (w, db) = match kind {
            GAIN_REDUCTION_DB if gate => (word::GATE_GR, value),
            GAIN_REDUCTION_DB if block == blk::slot(Slot::Dyn) => (word::DYN_GR, value),
            GATE_STATE if gate => (word::GATE_GR, -20.0 * value.clamp(1e-6, 1.0).log10()),
            _ => return,
        };
        self.bank.set(strip_cell(self.strip, w), db.max(0.0));
    }
}

const NO_CELL: u32 = u32::MAX;

/// Engine ports metered after each cycle (a port may feed up to two cells). Built on the
/// control thread; [`PortMeters::capture`] is RT-safe.
pub struct PortMeters {
    bank: Arc<LevelBank>,
    entries: Box<[(Port, [u32; 2])]>,
}

impl PortMeters {
    /// `entries`: (port, cell); a port listed twice feeds both cells. Allocates.
    pub fn new(bank: Arc<LevelBank>, entries: Vec<(Port, usize)>) -> Self {
        let mut out: Vec<(Port, [u32; 2])> = Vec::with_capacity(entries.len());
        for (p, c) in entries {
            if c >= CELLS {
                continue;
            }
            match out.iter_mut().find(|(q, cs)| *q == p && cs[1] == NO_CELL) {
                Some((_, cs)) => cs[1] = c as u32,
                None => out.push((p, [c as u32, NO_CELL])),
            }
        }
        Self {
            bank,
            entries: out.into_boxed_slice(),
        }
    }

    /// Every level the X32 graph exposes as a port (see the module docs' cell table). Allocates.
    pub fn for_console(bank: Arc<LevelBank>, t: &Topology) -> Self {
        let mut e = Vec::new();
        let mono = |e: &mut Vec<(Port, usize)>, node, s: usize| {
            e.push((Port::node(node, tap::IN), strip_cell(s, word::IN)));
            e.push((Port::node(node, tap::PRE), strip_cell(s, word::PRE_L)));
            e.push((Port::node(node, tap::POST), strip_cell(s, word::POST_L)));
        };
        for (i, &n) in t.inputs.iter().enumerate() {
            mono(&mut e, n, strip::CH + i);
        }
        for (b, &n) in t.buses.iter().enumerate() {
            mono(&mut e, n, strip::BUS + b);
        }
        for (m, &n) in t.matrices.iter().enumerate() {
            mono(&mut e, n, strip::MTX + m);
        }
        mono(&mut e, t.mc, strip::MC);
        for c in 0..2u32 {
            let s = strip::LR;
            let p = |t_| Port::node(t.main, tap::stereo(t_, c));
            e.push((p(tap::IN), strip_cell(s, word::IN)));
            e.push((p(tap::PRE), strip_cell(s, word::PRE_L + c as usize)));
            e.push((p(tap::POST), strip_cell(s, word::POST_L + c as usize)));
        }
        for k in 0..CARD_CHANNELS {
            e.push((Port::External((EXT_CARD_IN + k) as u32), input_cell(k)));
            e.push((
                Port::node(t.output, (OUT_CARD + k) as u32),
                output_cell(out::CARD + k),
            ));
        }
        for k in 0..AUX_INS {
            e.push((
                Port::External((EXT_AUX_IN + k) as u32),
                input_cell(CARD_CHANNELS + k),
            ));
        }
        for k in 0..LOCAL_OUTS {
            e.push((
                Port::node(t.output, (OUT_LOCAL + k) as u32),
                output_cell(out::LOCAL + k),
            ));
        }
        for k in 0..AUX_OUTS {
            e.push((
                Port::node(t.output, (OUT_AUX + k) as u32),
                output_cell(out::AUX + k),
            ));
        }
        for (k, &n) in t.fx.iter().enumerate() {
            e.push((Port::node(n, 0), fx_cell(k, fx_word::RTN_L)));
            e.push((Port::node(n, 1), fx_cell(k, fx_word::RTN_R)));
        }
        Self::new(bank, e)
    }

    /// Ports measured per cycle.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// No ports.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The bank written.
    pub fn bank(&self) -> &Arc<LevelBank> {
        &self.bank
    }

    /// Measure every entry from the last cycle's buffers and count the cycle. RT-safe.
    #[inline]
    pub fn capture(&self, engine: &Engine) {
        for &(p, [c0, c1]) in self.entries.iter() {
            let v = abs_max(engine.port(p));
            self.bank.peak(c0 as usize, v);
            if c1 != NO_CELL {
                self.bank.peak(c1 as usize, v);
            }
        }
        self.bank.tick();
    }
}

/// Meter strip index of each telemetry node of a [`Topology`], in the order
/// [`crate::Console`] registers them (inputs, buses, main, M/C, matrices, FX); `u32::MAX` for
/// nodes without strip cells (FX).
pub(crate) fn telemetry_strips(t: &Topology) -> Vec<u32> {
    let mut v: Vec<u32> = (0..t.inputs.len())
        .map(|i| (strip::CH + i) as u32)
        .collect();
    v.extend((0..t.buses.len()).map(|b| (strip::BUS + b) as u32));
    v.extend([strip::LR as u32, strip::MC as u32]);
    v.extend((0..t.matrices.len()).map(|m| (strip::MTX + m) as u32));
    v.extend(t.fx.iter().map(|_| u32::MAX));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abs_max_matches_scalar() {
        for n in [0usize, 1, 7, 8, 9, 63, 64, 65, 200] {
            let x: Vec<f32> = (0..n)
                .map(|i| ((i as f32) * 0.37).sin() * (1.0 + i as f32 * 0.01))
                .collect();
            let want = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert_eq!(abs_max(&x), want, "n={n}");
        }
        assert_eq!(abs_max(&[f32::NAN, -0.5]), f32::INFINITY);
    }

    #[test]
    fn bank_peak_holds_until_taken() {
        let b = LevelBank::new();
        b.peak(3, 0.25);
        b.peak(3, 0.5);
        b.peak(3, 0.1);
        b.peak(3, -1.0);
        b.peak(3, f32::NAN);
        b.peak(CELLS + 5, 1.0);
        assert_eq!(b.get(3), 0.5);
        assert_eq!(b.take(3), 0.5);
        assert_eq!(b.take(3), 0.0);
        assert_eq!(b.take(CELLS + 5), 0.0);
        b.set(7, 3.0);
        b.set(7, 1.5);
        assert_eq!(b.get(7), 1.5);
    }

    #[test]
    fn layout_is_dense_and_x32_ordered() {
        assert_eq!(STRIPS, 72);
        assert_eq!(
            (strip::BUS, strip::MTX, strip::LR, strip::MC),
            (48, 64, 70, 71)
        );
        assert_eq!(strip_cell(STRIPS - 1, STRIP_WORDS - 1) + 1, INPUT_BASE);
        assert_eq!(input_cell(INPUTS - 1) + 1, OUTPUT_BASE);
        assert_eq!(output_cell(OUTPUTS - 1) + 1, FX_BASE);
        assert_eq!(fx_cell(FX_SLOTS - 1, FX_WORDS - 1) + 1, CELLS);
    }

    #[test]
    fn gr_target_maps_slots() {
        use crate::params::telemetry_kind::{GAIN_REDUCTION_DB, GATE_STATE, TAP_PEAK};
        use crate::strip::{block, Slot};
        let b = LevelBank::new();
        let g = GrTarget { bank: &b, strip: 5 };
        g.record(block::slot(Slot::Gate), GAIN_REDUCTION_DB, 12.0);
        g.record(block::slot(Slot::Dyn), GAIN_REDUCTION_DB, 3.0);
        g.record(block::slot(Slot::Eq), GAIN_REDUCTION_DB, 9.0);
        g.record(block::slot(Slot::Dyn), TAP_PEAK, 9.0);
        g.record(block::slot(Slot::Dyn), GATE_STATE, 0.1);
        assert_eq!(b.get(strip_cell(5, word::GATE_GR)), 12.0);
        assert_eq!(b.get(strip_cell(5, word::DYN_GR)), 3.0);
        g.record(block::slot(Slot::Gate), GATE_STATE, 0.1);
        assert!((b.get(strip_cell(5, word::GATE_GR)) - 20.0).abs() < 1e-4);
        g.record(block::slot(Slot::Gate), GATE_STATE, 1.0);
        assert_eq!(b.get(strip_cell(5, word::GATE_GR)), 0.0);
    }
}
