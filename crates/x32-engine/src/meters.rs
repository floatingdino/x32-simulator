//! Real-time meter publication (X013, X039): per-cycle peak levels, gain reduction, gate state,
//! FX meter words and automix gains measured on the RT driver thread and handed to the OSC meter
//! sender through a lock-free [`LevelBank`], which also owns the RTA capture ring
//! ([`LevelBank::rta`], [`crate::rta`]).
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
//!   FX sends, FX meter words, automix ─ telemetry ─ store / fetch_max ─▶       (+ RTA analyser)
//!   RtaPorts::capture: the RTA source's block ─▶ RtaFeed ring ─────────────────▶
//!   LoudnessPorts::capture: the loudness tap (X056) ─▶ LoudnessFeed ring ─────▶   x32-sim loudness thread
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
//! * **Gate state** has its own cell ([`word::GATE_STATE`], stored as the gate's closure
//!   `1 - gain`, so a cleared bank reads "open"); the reader combines it with the gate GR
//!   (smaller gain wins), so a gate may report either or both without the two fighting.
//! * **FX meter words** ([`FxMeterWords`], X039 interface for X040/X041): each FX slot owns
//!   [`FX10_WORDS`] words of `/meters/10` and [`FX14_WORDS`] of `/meters/14` (the banks' 32 / 80
//!   words split evenly over 8 slots \[L]: the per-type layouts are an open question, protocol.md
//!   12.6), plus its `/meters/9` send / return levels. Models write protocol units (levels and
//!   gains linear, 1.0 = 0 dBFS / no reduction) through [`crate::strip::StripBlock::fx_meters`]
//!   (called on FX nodes every telemetry poll) or, for an FX running as a strip insert,
//!   [`crate::TelemetryWriter::fx_meter_words`].
//! * **Automix** (X03B interface): [`automix_cell`] holds automix channel `k`'s gain reduction
//!   (dB, latest), written with [`LevelBank::set`] or pushed as
//!   [`crate::params::telemetry_kind::AUTOMIX_GR_DB`] telemetry (block = channel `0..8`).
//! * **Cost**: one integer max reduction per metered port, one `fetch_max` per non-silent
//!   cell and one block copy for the RTA; zero cells cost nothing. No locks, no allocation.
//!
//! # Cell layout
//!
//! | cells | what | source |
//! |---|---|---|
//! | [`STRIPS`] x [`STRIP_WORDS`] | per strip in X32 meter order ([`strip`]: ch 1-32, aux 1-8, fxrtn 1-8, bus 1-16, mtx 1-6, LR, M/C): [`word`] IN, PRE L/R, POST L/R, gate GR, dyn GR, gate state | strip taps IN, PRE, POST; telemetry |
//! | [`INPUTS`] | input sources: card in 1-32, aux in 1-8 (aux 7/8 = USB player L/R) | engine externals |
//! | [`MISC`] | [`misc`]: talkback int / ext mic, oscillator | externals; oscillator: generator node (X038) |
//! | [`OUTPUTS`] | [`out`]: local out 1-16, aux out 1-6, card out 1-32, P16 1-16, AES/EBU L/R, USB recorder L/R, monitor L/R | output-patch ports; monitor: monitor node (X038) |
//! | [`FX_SLOTS`] x [`FX_WORDS`] | FX slot send L/R, return L/R | FX node input (telemetry), outputs |
//! | [`FX_SLOTS`] x ([`FX10_WORDS`] + [`FX14_WORDS`]) | FX-type-specific words (latest) | [`FxMeterWords`] |
//! | [`AUTOMIX`] | automix ch 1-8 gain reduction (dB, latest) | X03B |
//!
//! Mono strips write only the `_L` words; the main LR writes both.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use crate::graph::Port;
use crate::loudness::{LoudnessFeed, LoudnessPorts};
use crate::record::RecordFeed;
use crate::rta::{RtaFeed, RtaPorts};
use crate::sched::Engine;
use crate::strip::tap;
use crate::topology::{
    Topology, AUX_INS, AUX_OUTS, BUSES, CARD_CHANNELS, EXT_AUX_IN, EXT_CARD_IN, EXT_TALKBACK,
    INPUT_STRIPS, LOCAL_OUTS, MATRICES, OUT_AES, OUT_AUX, OUT_CARD, OUT_LOCAL, OUT_P16, OUT_REC,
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
pub const STRIP_WORDS: usize = 8;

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
    /// Gate state: closure `1 - gain` (0 = open; latest).
    pub const GATE_STATE: usize = 7;
}

/// Input source cells (card in 1-32, aux in 1-8).
pub const INPUTS: usize = CARD_CHANNELS + AUX_INS;
/// Miscellaneous source cells ([`misc`]).
pub const MISC: usize = 3;
/// Miscellaneous source cell offsets (relative to [`MISC_BASE`]).
pub mod misc {
    /// Talkback microphone, internal (`/meters/11` talk A) \[L].
    pub const TALK_A: usize = 0;
    /// Talkback microphone, external (`/meters/11` talk B) \[L].
    pub const TALK_B: usize = 1;
    /// Oscillator (the generator's oscillator output, X038).
    pub const OSC: usize = 2;
}
/// Output cells ([`out`]).
pub const OUTPUTS: usize = LOCAL_OUTS + AUX_OUTS + CARD_CHANNELS + 16 + 2 + 2 + 2;
/// FX slots.
pub const FX_SLOTS: usize = crate::topology::FX_SLOTS;
/// Cells per FX slot ([`fx_word`]).
pub const FX_WORDS: usize = 4;
/// `/meters/10` words per FX slot (32 / 8) \[L].
pub const FX10_WORDS: usize = 4;
/// `/meters/14` words per FX slot (80 / 8) \[L].
pub const FX14_WORDS: usize = 10;
/// FX-type-specific cells per FX slot.
pub const FX_SPEC_WORDS: usize = FX10_WORDS + FX14_WORDS;
/// Automix channels (ch 1-8).
pub const AUTOMIX: usize = 8;

/// FX slot cell offsets.
pub mod fx_word {
    /// Signal into the effect (send), left / right (FX nodes: the selected source, measured by
    /// the node; inserts: the FX rack, X040).
    pub const SEND_L: usize = 0;
    pub const SEND_R: usize = 1;
    /// Effect output (return), left / right.
    pub const RTN_L: usize = 2;
    pub const RTN_R: usize = 3;
}

/// First input-source cell.
pub const INPUT_BASE: usize = STRIPS * STRIP_WORDS;
/// First miscellaneous cell.
pub const MISC_BASE: usize = INPUT_BASE + INPUTS;
/// First output cell.
pub const OUTPUT_BASE: usize = MISC_BASE + MISC;
/// First FX cell.
pub const FX_BASE: usize = OUTPUT_BASE + OUTPUTS;
/// First FX-type-specific cell.
pub const FX_SPEC_BASE: usize = FX_BASE + FX_SLOTS * FX_WORDS;
/// First automix cell.
pub const AUTOMIX_BASE: usize = FX_SPEC_BASE + FX_SLOTS * FX_SPEC_WORDS;
/// Total cells.
pub const CELLS: usize = AUTOMIX_BASE + AUTOMIX;

/// Output cell offsets (relative to [`OUTPUT_BASE`]).
pub mod out {
    use crate::topology::{AUX_OUTS, LOCAL_OUTS};
    /// Local XLR out 1.
    pub const LOCAL: usize = 0;
    /// Aux out 1.
    pub const AUX: usize = LOCAL + LOCAL_OUTS;
    /// Card out 1.
    pub const CARD: usize = AUX + AUX_OUTS;
    /// P16 (Ultranet) out 1.
    pub const P16: usize = CARD + super::CARD_CHANNELS;
    /// AES/EBU out L, R.
    pub const AES: usize = P16 + 16;
    /// USB recorder in L, R (the `/outputs/rec` patch).
    pub const REC: usize = AES + 2;
    /// Monitor (control room) out L, R (the monitor node, X038).
    pub const MON: usize = REC + 2;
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

/// Cell of miscellaneous source `k` ([`misc`] offsets).
#[inline]
pub const fn misc_cell(k: usize) -> usize {
    MISC_BASE + k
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

/// Cell of `/meters/10` word `w` (`0..FX10_WORDS`) of FX slot `slot`.
#[inline]
pub const fn fx10_cell(slot: usize, w: usize) -> usize {
    FX_SPEC_BASE + slot * FX_SPEC_WORDS + w
}

/// Cell of `/meters/14` word `w` (`0..FX14_WORDS`) of FX slot `slot`.
#[inline]
pub const fn fx14_cell(slot: usize, w: usize) -> usize {
    FX_SPEC_BASE + slot * FX_SPEC_WORDS + FX10_WORDS + w
}

/// Cell of automix channel `k` (`0..8`): gain reduction in dB (latest).
#[inline]
pub const fn automix_cell(k: usize) -> usize {
    AUTOMIX_BASE + k
}

/// Latest-value cells (read with [`LevelBank::get`]: GR, gate state, FX-specific words,
/// automix); every other cell is a peak cell (read with [`LevelBank::take`]).
#[inline]
pub const fn is_latest(cell: usize) -> bool {
    if cell < INPUT_BASE {
        matches!(
            cell % STRIP_WORDS,
            word::GATE_GR | word::DYN_GR | word::GATE_STATE
        )
    } else {
        cell >= FX_SPEC_BASE && cell < CELLS
    }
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
    rta: RtaFeed,
    record: RecordFeed,
    loudness: LoudnessFeed,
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
            rta: RtaFeed::default(),
            record: RecordFeed::default(),
            loudness: LoudnessFeed::default(),
        }
    }

    /// The RTA capture ring of the console feeding this bank ([`crate::rta`]).
    pub fn rta(&self) -> &RtaFeed {
        &self.rta
    }

    /// The record capture feed of the console feeding this bank ([`crate::record`], X051).
    pub fn record(&self) -> &RecordFeed {
        &self.record
    }

    /// The loudness capture ring of the console feeding this bank ([`crate::loudness`], X056).
    pub fn loudness(&self) -> &LoudnessFeed {
        &self.loudness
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

/// Telemetry owner tag of FX slot `k` in [`GrTarget::strip`] (strip indices are `< STRIPS`).
pub(crate) const FX_OWNER: usize = 0x1000;

/// Where a telemetry source's meter records go: a strip's cells, or (`strip >= FX_OWNER`) an
/// FX slot's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GrTarget<'a> {
    pub bank: &'a LevelBank,
    pub strip: usize,
}

impl GrTarget<'_> {
    /// Fold one telemetry record. RT-safe.
    ///
    /// Strips (block = [`crate::strip::block`] slot numbering): `GAIN_REDUCTION_DB` of the gate
    /// / dyn slot -> `GATE_GR` / `DYN_GR`; `GATE_STATE` (gate gain, 1 = open) of the gate slot
    /// -> `GATE_STATE` (closure). FX slots: `TAP_PEAK` with block 0 / 1 -> send L / R
    /// ([`crate::strip::FxNode`] measures its input). Any owner: `FX_METER10` / `FX_METER14`
    /// (block = `slot << 4 | word`) -> that FX slot's word, `AUTOMIX_GR_DB` (block = channel)
    /// -> automix cell. Other kinds are ignored.
    #[inline]
    pub fn record(&self, block: u8, kind: u8, value: f32) {
        use crate::params::telemetry_kind::{
            AUTOMIX_GR_DB, FX_METER10, FX_METER14, GAIN_REDUCTION_DB, GATE_STATE, TAP_PEAK,
        };
        use crate::strip::{block as blk, Slot};
        let (slot, w) = ((block >> 4) as usize, (block & 0xF) as usize);
        match kind {
            FX_METER10 if slot < FX_SLOTS && w < FX10_WORDS => {
                return self.bank.set(fx10_cell(slot, w), value)
            }
            FX_METER14 if slot < FX_SLOTS && w < FX14_WORDS => {
                return self.bank.set(fx14_cell(slot, w), value)
            }
            AUTOMIX_GR_DB if (block as usize) < AUTOMIX => {
                return self.bank.set(automix_cell(block as usize), value.max(0.0))
            }
            _ => {}
        }
        if let Some(k) = self.strip.checked_sub(FX_OWNER) {
            if kind == TAP_PEAK && block < 2 && k < FX_SLOTS {
                self.bank
                    .peak(fx_cell(k, fx_word::SEND_L + block as usize), value);
            }
            return;
        }
        let gate = block == blk::slot(Slot::Gate);
        let (w, v) = match kind {
            GAIN_REDUCTION_DB if gate => (word::GATE_GR, value.max(0.0)),
            GAIN_REDUCTION_DB if block == blk::slot(Slot::Dyn) => (word::DYN_GR, value.max(0.0)),
            GATE_STATE if gate => (word::GATE_STATE, 1.0 - value.clamp(0.0, 1.0)),
            _ => return,
        };
        self.bank.set(strip_cell(self.strip, w), v);
    }
}

/// An FX slot's meter words (X039 interface; X040 FX rack / X041 models fill it): the slot's
/// share of `/meters/10` and `/meters/14` and its `/meters/9` send / return levels. Values in
/// protocol units: levels linear (1.0 = 0 dBFS), gains linear (1.0 = no reduction); the
/// FX-specific words hold the latest value written (the model applies its own ballistics),
/// levels written with [`FxMeterWords::send`] / [`FxMeterWords::ret`] are peaks since the last
/// meter read. RT-safe (atomic stores).
#[derive(Clone, Copy, Debug)]
pub struct FxMeterWords<'a> {
    bank: &'a LevelBank,
    slot: usize,
}

impl<'a> FxMeterWords<'a> {
    /// Words of FX slot `slot` (`0..8`) in `bank`.
    pub fn new(bank: &'a LevelBank, slot: usize) -> Self {
        Self {
            bank,
            slot: slot.min(FX_SLOTS - 1),
        }
    }

    /// The FX slot (`0..8`).
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// `/meters/10` word `w` (`0..FX10_WORDS`) of this slot; out-of-range words are ignored.
    #[inline]
    pub fn m10(&self, w: usize, v: f32) {
        if w < FX10_WORDS {
            self.bank.set(fx10_cell(self.slot, w), v);
        }
    }

    /// `/meters/14` word `w` (`0..FX14_WORDS`) of this slot; out-of-range words are ignored.
    #[inline]
    pub fn m14(&self, w: usize, v: f32) {
        if w < FX14_WORDS {
            self.bank.set(fx14_cell(self.slot, w), v);
        }
    }

    /// A gain-reduction word from dB (>= 0): stores the gain `10^(-db/20)` (1.0 = none).
    #[inline]
    pub fn gr_db(db: f32) -> f32 {
        x32_dsp::gain::db_to_lin(-db.max(0.0))
    }

    /// Send (effect input) peak levels L / R (`/meters/9`).
    #[inline]
    pub fn send(&self, l: f32, r: f32) {
        self.bank.peak(fx_cell(self.slot, fx_word::SEND_L), l);
        self.bank.peak(fx_cell(self.slot, fx_word::SEND_R), r);
    }

    /// Return (effect output) peak levels L / R (`/meters/9`; FX nodes are measured by the
    /// console already, inserts report theirs).
    #[inline]
    pub fn ret(&self, l: f32, r: f32) {
        self.bank.peak(fx_cell(self.slot, fx_word::RTN_L), l);
        self.bank.peak(fx_cell(self.slot, fx_word::RTN_R), r);
    }
}

const NO_CELL: u32 = u32::MAX;

/// Engine ports metered after each cycle (a port may feed up to two cells). Built on the
/// control thread; [`PortMeters::capture`] is RT-safe.
pub struct PortMeters {
    bank: Arc<LevelBank>,
    entries: Box<[(Port, [u32; 2])]>,
    rta: Option<RtaPorts>,
    loudness: Option<LoudnessPorts>,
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
            rta: None,
            loudness: None,
        }
    }

    /// Also capture the RTA source ([`crate::rta`]) into the bank's [`LevelBank::rta`] feed.
    pub fn with_rta(mut self, ports: RtaPorts) -> Self {
        self.rta = Some(ports);
        self
    }

    /// Also capture the loudness tap ([`crate::loudness`], X056) into [`LevelBank::loudness`].
    pub fn with_loudness(mut self, ports: LoudnessPorts) -> Self {
        self.loudness = Some(ports);
        self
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
        let outs = [
            (OUT_P16, out::P16, 16),
            (OUT_AES, out::AES, 2),
            (OUT_REC, out::REC, 2),
        ];
        for (first, cell, n) in outs {
            for k in 0..n {
                e.push((
                    Port::node(t.output, (first + k) as u32),
                    output_cell(cell + k),
                ));
            }
        }
        for k in 0..2 {
            e.push((
                Port::External((EXT_TALKBACK + k) as u32),
                misc_cell(misc::TALK_A + k),
            ));
        }
        e.push((
            Port::node(t.gen, crate::mix::generator::out::OSC),
            misc_cell(misc::OSC),
        ));
        for k in 0..2 {
            e.push((Port::node(t.monitor, k), output_cell(out::MON + k as usize)));
        }
        for (k, &n) in t.fx.iter().enumerate() {
            e.push((Port::node(n, 0), fx_cell(k, fx_word::RTN_L)));
            e.push((Port::node(n, 1), fx_cell(k, fx_word::RTN_R)));
        }
        Self::new(bank, e)
            .with_rta(RtaPorts::for_console(t))
            .with_loudness(LoudnessPorts::for_console(t))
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

    /// Measure every entry from the last cycle's buffers, push the RTA source's block and count
    /// the cycle. RT-safe.
    #[inline]
    pub fn capture(&self, engine: &Engine) {
        for &(p, [c0, c1]) in self.entries.iter() {
            let v = abs_max(engine.port(p));
            self.bank.peak(c0 as usize, v);
            if c1 != NO_CELL {
                self.bank.peak(c1 as usize, v);
            }
        }
        if let Some(r) = &self.rta {
            r.capture(&self.bank.rta, engine);
        }
        if let Some(l) = &self.loudness {
            l.capture(&self.bank.loudness, engine);
        }
        self.bank.tick();
    }
}

/// Meter strip index of each telemetry node of a [`Topology`], in the order
/// [`crate::Console`] registers them (inputs, buses, main, M/C, matrices, FX); FX nodes get
/// [`FX_OWNER`] + slot.
pub(crate) fn telemetry_strips(t: &Topology) -> Vec<u32> {
    let mut v: Vec<u32> = (0..t.inputs.len())
        .map(|i| (strip::CH + i) as u32)
        .collect();
    v.extend((0..t.buses.len()).map(|b| (strip::BUS + b) as u32));
    v.extend([strip::LR as u32, strip::MC as u32]);
    v.extend((0..t.matrices.len()).map(|m| (strip::MTX + m) as u32));
    v.extend((0..t.fx.len()).map(|k| (FX_OWNER + k) as u32));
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
        assert_eq!(input_cell(INPUTS - 1) + 1, MISC_BASE);
        assert_eq!(misc_cell(MISC - 1) + 1, OUTPUT_BASE);
        assert_eq!(output_cell(out::MON + 1) + 1, FX_BASE);
        assert_eq!(output_cell(OUTPUTS - 1) + 1, FX_BASE);
        assert_eq!(fx_cell(FX_SLOTS - 1, FX_WORDS - 1) + 1, FX_SPEC_BASE);
        assert_eq!(fx10_cell(0, FX10_WORDS - 1) + 1, fx14_cell(0, 0));
        assert_eq!(fx14_cell(FX_SLOTS - 1, FX14_WORDS - 1) + 1, AUTOMIX_BASE);
        assert_eq!(automix_cell(AUTOMIX - 1) + 1, CELLS);
        // the FX-specific words split /meters/10 (32) and /meters/14 (80) over 8 slots
        assert_eq!((FX_SLOTS * FX10_WORDS, FX_SLOTS * FX14_WORDS), (32, 80));
        // latest-value cells: GR, gate state, FX words, automix; the rest are peaks
        assert!(is_latest(strip_cell(3, word::GATE_GR)));
        assert!(is_latest(strip_cell(3, word::DYN_GR)));
        assert!(is_latest(strip_cell(3, word::GATE_STATE)));
        assert!(!is_latest(strip_cell(3, word::POST_R)));
        assert!(!is_latest(input_cell(0)) && !is_latest(fx_cell(7, fx_word::SEND_R)));
        assert!(is_latest(fx10_cell(0, 0)) && is_latest(automix_cell(7)));
        assert!(!is_latest(CELLS));
    }

    #[test]
    fn gr_target_maps_slots() {
        use crate::params::telemetry_kind::{
            AUTOMIX_GR_DB, FX_METER10, FX_METER14, GAIN_REDUCTION_DB, GATE_STATE, TAP_PEAK,
        };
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
        assert_eq!(b.get(strip_cell(5, word::GATE_STATE)), 0.0);
        // gate state has its own cell: it no longer overwrites the gate GR
        g.record(block::slot(Slot::Gate), GATE_STATE, 0.25);
        assert_eq!(b.get(strip_cell(5, word::GATE_STATE)), 0.75);
        assert_eq!(b.get(strip_cell(5, word::GATE_GR)), 12.0);
        g.record(block::slot(Slot::Gate), GATE_STATE, 1.0);
        assert_eq!(b.get(strip_cell(5, word::GATE_STATE)), 0.0);
        // FX words and automix from any owner
        g.record(2 << 4 | 3, FX_METER10, 0.5);
        g.record(7 << 4 | 9, FX_METER14, 0.25);
        g.record(7 << 4 | 10, FX_METER14, 9.0); // out of range: ignored
        g.record(4, AUTOMIX_GR_DB, 6.0);
        assert_eq!(b.get(fx10_cell(2, 3)), 0.5);
        assert_eq!(b.get(fx14_cell(7, 9)), 0.25);
        assert_eq!(b.get(automix_cell(4)), 6.0);
        // FX owner: TAP_PEAK block 0/1 = send L/R; strip kinds ignored
        let f = GrTarget {
            bank: &b,
            strip: FX_OWNER + 3,
        };
        f.record(1, TAP_PEAK, 0.4);
        f.record(0, GAIN_REDUCTION_DB, 5.0);
        assert_eq!(b.take(fx_cell(3, fx_word::SEND_R)), 0.4);
        assert_eq!(b.get(fx_cell(3, fx_word::SEND_L)), 0.0);
    }

    #[test]
    fn fx_meter_words_write_their_slot() {
        let b = LevelBank::new();
        let w = FxMeterWords::new(&b, 6);
        w.m10(0, 0.3);
        w.m10(FX10_WORDS, 1.0);
        w.m14(9, FxMeterWords::gr_db(6.0));
        w.send(0.2, 0.1);
        w.ret(0.5, 0.6);
        assert_eq!(b.get(fx10_cell(6, 0)), 0.3);
        assert_eq!(b.get(fx14_cell(6, 0)), 0.0);
        assert!((b.get(fx14_cell(6, 9)) - 0.501).abs() < 1e-3);
        assert_eq!(b.take(fx_cell(6, fx_word::SEND_L)), 0.2);
        assert_eq!(b.take(fx_cell(6, fx_word::RTN_R)), 0.6);
        assert_eq!(b.get(fx10_cell(7, 0)), 0.0);
    }
}
