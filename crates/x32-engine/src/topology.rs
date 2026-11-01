//! The X32 processing graph (skeleton, X021): which nodes exist, what each reads, and the
//! dependency levels the scheduler runs in parallel. Follows the engine DAG and tap points of
//! `docs/research/signal-flow.md` (X004) sections 3, 7, 8, 9 and 15.
//!
//! ```text
//! externals: card in 1-32 | aux jacks 1-6 + USB L/R | FX 1-4 L/R returns (previous block) |
//!            local in 1-32 | AES50-A/B 1-48 | talkback int/ext | bus 1-16 POST (previous block)
//! L0  input router (X023): every external -> ch 1-32 / aux 1-8 strip inputs  1 node
//!     (FX 5-8: insert-only, no inputs, level 0; generator: oscillator + talkback A/B, X038)
//! L1  ch 1-32 strips       aux 1-8 strips        fxrtn 1L..4R strips        48 x StripNode (mono)
//!     taps IN/LC, <-EQ, EQ->, PRE, POST, L, R -> 16 bus sends; L/R -> main LR; POST -> M/C
//! L2  bus 1-16                                                               16 x StripNode (mono)
//! L3  main LR (stereo) | M/C (mono)                                          2 x StripNode
//! L4  matrix 1-6 (bus, main LR, M/C taps IN/LC..POST) | FX 1-4 (source MIX1-16 / M/C)  6 + 4
//! L5  output router (X023): card out 1-32, local out 1-16, aux out 1-6, P16 1-16,
//!     AES50-A/B 1-48, AES/EBU 1-2, USB rec 1-2                                1 node
//!   | monitor (X038): solo bus (PFL / AFL / key of every strip) or monitor source -> mono,
//!     dim, level, delay -> monitor L/R (control room, phones)                  1 node
//! ```
//!
//! * **Sum + strip in one node.** Every mix bus, main, M/C and matrix is a single
//!   [`StripNode`]: its [`SendSum`] (the "bus sum") feeds its own [`StripChain`] (the "bus
//!   strip"). The two are 1:1, so splitting them would add three level barriers per cycle for
//!   no extra parallelism. Bus -> main LR / M/C and bus/main -> matrix sends stay separate
//!   levels as in signal-flow.md 15.
//! * **Taps.** Every strip exposes the console's tap points ([`tap`]); every send sum has one
//!   input per (source strip, tap) with its own gain, so a send's tap type (`IN/LC`..`POST`,
//!   `GRP` = post-pan L/R) is just which of its inputs has the non-zero gain (X036). Zero gains
//!   cost nothing.
//! * **FX returns are one block late** (signal-flow.md 15). FX 1-4 outputs of cycle `n` are
//!   copied into the FX-return externals for cycle `n + 1` ([`crate::console::Console::cycle`]),
//!   which keeps the graph acyclic and the 48 input strips together in one level. A bus as
//!   channel source (X023) uses the same mechanism (bus POST -> bus-feedback externals).
//! * **Inserts** run inline in the owning strip's [`Slot::Insert`] block (same block; X040 hands
//!   it an FX-rack handle, either half of a dual FX can go to different strips). FX 5-8 are
//!   insert-only: their nodes have no inputs and stay silent until X040 decides their role.
//! * **Routing** (X023, [`crate::routing`]): the input and output routers run tables published
//!   by [`crate::routing::RoutingControl`]; until one is published they run
//!   [`RoutingTable::passthrough`] (ch *n* <- card in *n*, card out *n* = channel *n* POST, local
//!   out 1/2 = main L/R POST, local out 3 = M/C POST).
//! * **Monitor** (X038) runs beside the output router (no extra level barrier). The host bridge
//!   taps `cr` / `phones`, the meters and the RTA read its outputs directly; the output patch's
//!   Monitor L/R sources read them one block late (monitor-feedback externals, copied after the
//!   cycle like FX returns).
//! * **Generator injection** (X038): the generator's oscillator / talkback A / talkback B outputs
//!   are the last inputs of every bus, main LR, M/C (and, oscillator only, matrix) send sum
//!   ([`Topology::bus_gen_send`], [`Topology::main_gen_send`], [`Topology::mc_gen_send`],
//!   [`Topology::mtx_osc_send`]); their gains are the destinations
//!   ([`crate::mix::monitor::MonitorLogic`]).
//! * **Placeholders** (replaced by X036/X040): every block is [`Bypass`]; all bus, M/C and
//!   matrix sends are off; input strips are assigned to main LR at unity, busses are not; FX 1-4
//!   read bus 13-16 (mono to both sides).
//!
//! Send indices of each node's [`SendSum`] are given by the `*_send` helpers below, output-patch
//! inputs by [`Topology::output_source`]. Changing them is a graph rebuild (control thread).

use std::sync::Arc;

use crate::graph::{Graph, GraphBuilder, GraphError, NodeId, Port};
use crate::mix::automix::{self, Automix, AutomixShared};
use crate::mix::generator::{self, GenNode};
use crate::mix::monitor::{self, MonitorNode};
use crate::routing::addr::Phys;
use crate::routing::{InputRouter, OutputRouter, RoutingSender, RoutingTable, ROUTED_INPUTS};
use crate::strip::{tap, Bypass, FxNode, SendSum, Slot, StripBlock, StripChain, StripNode};

/// Input channels.
pub const CHANNELS: usize = 32;
/// Aux inputs (aux 1-6 + USB/talkback pair on the console).
pub const AUX_INS: usize = 8;
/// FX return strips (FX 1-4, L and R each).
pub const FX_RETURNS: usize = 8;
/// All input strips: channels, aux ins, FX returns.
pub const INPUT_STRIPS: usize = CHANNELS + AUX_INS + FX_RETURNS;
/// Mix busses.
pub const BUSES: usize = 16;
/// Matrices.
pub const MATRICES: usize = 6;
/// FX slots.
pub const FX_SLOTS: usize = 8;
/// Taps a matrix send can use (`IN/LC..POST`).
const MTX_TAPS: usize = tap::STEREO_TAPS as usize;
const _: () = assert!(ROUTED_INPUTS == CHANNELS + AUX_INS);
/// FX slots with return strips (send/return capable; FX 5-8 are insert-only).
pub const FX_WITH_RETURNS: usize = FX_RETURNS / 2;

/// Card (X-USB) channels each way.
pub const CARD_CHANNELS: usize = 32;
/// First external: card in 1-32 (the DAW's playback, from the driver).
pub const EXT_CARD_IN: usize = 0;
/// First external: local aux in jacks 1-6, then USB player L/R (silence / test signals).
pub const EXT_AUX_IN: usize = EXT_CARD_IN + CARD_CHANNELS;
/// First external: FX 1L, 1R, .. 4R returns of the previous cycle.
pub const EXT_FX_RETURN: usize = EXT_AUX_IN + AUX_INS;
/// First external: local XLR in 1-32 (silence / test signals).
pub const EXT_LOCAL_IN: usize = EXT_FX_RETURN + FX_RETURNS;
/// First external: AES50-A in 1-48 (silence / test signals).
pub const EXT_AES50A_IN: usize = EXT_LOCAL_IN + 32;
/// First external: AES50-B in 1-48 (silence / test signals).
pub const EXT_AES50B_IN: usize = EXT_AES50A_IN + 48;
/// First external: talkback microphone internal, external (silence / test signals).
pub const EXT_TALKBACK: usize = EXT_AES50B_IN + 48;
/// First external: bus 1-16 POST of the previous cycle (bus as channel source).
pub const EXT_BUS_FEEDBACK: usize = EXT_TALKBACK + 2;
/// First external: monitor L, R of the previous cycle (output-patch source Monitor L/R, X038).
pub const EXT_MONITOR: usize = EXT_BUS_FEEDBACK + BUSES;
/// Number of externals.
pub const NUM_EXTERNAL: usize = EXT_MONITOR + 2;

/// Output patch: card out 1-32 (to the DAW).
pub const OUT_CARD: usize = 0;
/// Output patch: local XLR out 1-16.
pub const OUT_LOCAL: usize = OUT_CARD + CARD_CHANNELS;
/// Local outputs.
pub const LOCAL_OUTS: usize = 16;
/// Output patch: aux out 1-6.
pub const OUT_AUX: usize = OUT_LOCAL + LOCAL_OUTS;
/// Aux outputs.
pub const AUX_OUTS: usize = 6;
/// Output patch: P16 (Ultranet) 1-16.
pub const OUT_P16: usize = OUT_AUX + AUX_OUTS;
/// Output patch: AES50-A out 1-48.
pub const OUT_AES50A: usize = OUT_P16 + 16;
/// Output patch: AES50-B out 1-48.
pub const OUT_AES50B: usize = OUT_AES50A + 48;
/// Output patch: AES/EBU out L, R.
pub const OUT_AES: usize = OUT_AES50B + 48;
/// Output patch: USB recorder L, R.
pub const OUT_REC: usize = OUT_AES + 2;
/// Output router channels.
pub const NUM_OUTPUTS: usize = OUT_REC + 2;

/// A strip of the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StripRef {
    /// Input channel `0..32`.
    Ch(u8),
    /// Aux input `0..8`.
    AuxIn(u8),
    /// FX return `0..8` (1L, 1R, 2L, ...).
    FxRtn(u8),
    /// Mix bus `0..16`.
    Bus(u8),
    /// Main LR.
    Main,
    /// Mono / centre.
    Mc,
    /// Matrix `0..6`.
    Mtx(u8),
}

impl StripRef {
    /// Index `0..48` among the input strips, if this is one.
    pub fn input_index(self) -> Option<usize> {
        match self {
            StripRef::Ch(i) if (i as usize) < CHANNELS => Some(i as usize),
            StripRef::AuxIn(i) if (i as usize) < AUX_INS => Some(CHANNELS + i as usize),
            StripRef::FxRtn(i) if (i as usize) < FX_RETURNS => {
                Some(CHANNELS + AUX_INS + i as usize)
            }
            _ => None,
        }
    }

    /// Input strip number `i` (`0..48`).
    pub fn input(i: usize) -> Self {
        match i {
            i if i < CHANNELS => StripRef::Ch(i as u8),
            i if i < CHANNELS + AUX_INS => StripRef::AuxIn((i - CHANNELS) as u8),
            i => StripRef::FxRtn((i - CHANNELS - AUX_INS) as u8),
        }
    }
}

/// An output-patch source (signal-flow.md 8: `src` + `pos`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// Card in `0..32` (raw DAW playback).
    CardIn(u8),
    /// Aux in source `0..8`.
    AuxIn(u8),
    /// Tap `tap` ([`tap::IN`]`..=`[`tap::POST`]) of a strip; `ch` is 1 only for main LR right.
    Tap {
        /// The strip.
        strip: StripRef,
        /// [`tap`] index `IN..=POST`.
        tap: u32,
        /// Channel (main LR only).
        ch: u8,
    },
    /// FX slot `0..8` output, left or right.
    Fx {
        /// Slot.
        slot: u8,
        /// Right side.
        right: bool,
    },
    /// A raw local / AES50 / talkback input (card and aux are [`Source::CardIn`] /
    /// [`Source::AuxIn`]).
    Input(Phys),
    /// Monitor (control room) out `0` = L, `1` = R (X038).
    Monitor(u8),
}

impl Source {
    /// Mono-strip tap shorthand.
    pub fn tap(strip: StripRef, tap: u32) -> Self {
        Source::Tap { strip, tap, ch: 0 }
    }

    /// The source carrying raw input `p`.
    pub fn input(p: Phys) -> Self {
        match p {
            Phys::Card(k) => Source::CardIn(k),
            Phys::AuxIn(_) | Phys::Usb(_) => Source::AuxIn((p.external() - EXT_AUX_IN) as u8),
            p => Source::Input(p),
        }
    }
}

/// Creates the processing blocks of every strip slot and FX slot when the graph is built (off
/// the RT thread). The DSP tasks provide implementations; defaults are [`Bypass`].
pub trait BlockFactory {
    /// Block for `slot` of `strip`.
    fn strip_block(&mut self, strip: StripRef, slot: Slot) -> Box<dyn StripBlock> {
        let _ = (strip, slot);
        Box::new(Bypass)
    }

    /// Effect of FX slot `fx` (`0..8`).
    fn fx_block(&mut self, fx: usize) -> Box<dyn StripBlock> {
        let _ = fx;
        Box::new(Bypass)
    }
}

/// Every block [`Bypass`].
#[derive(Debug, Default, Clone, Copy)]
pub struct Placeholders;

impl BlockFactory for Placeholders {}

impl<F: FnMut(StripRef, Slot) -> Box<dyn StripBlock>> BlockFactory for F {
    fn strip_block(&mut self, strip: StripRef, slot: Slot) -> Box<dyn StripBlock> {
        self(strip, slot)
    }
}

/// Node ids of the built graph and its fixed input layouts.
#[derive(Debug, Clone)]
pub struct Topology {
    /// Input strips (`StripRef::input_index` order).
    pub inputs: Vec<NodeId>,
    /// Mix busses.
    pub buses: Vec<NodeId>,
    /// Main LR (stereo taps).
    pub main: NodeId,
    /// Mono / centre.
    pub mc: NodeId,
    /// Matrices.
    pub matrices: Vec<NodeId>,
    /// FX slots.
    pub fx: Vec<NodeId>,
    /// Output router.
    pub output: NodeId,
    /// Input router (feeds ch 1-32 and aux in 1-8).
    pub input_router: NodeId,
    /// Oscillator + talkback generator ([`crate::mix::generator`], X038).
    pub gen: NodeId,
    /// Monitor: solo bus and control-room / phones out ([`crate::mix::monitor`], X038).
    pub monitor: NodeId,
    sources: Vec<Source>,
}

impl Topology {
    /// Node of a strip.
    pub fn strip(&self, s: StripRef) -> NodeId {
        match s {
            StripRef::Bus(b) => self.buses[b as usize],
            StripRef::Main => self.main,
            StripRef::Mc => self.mc,
            StripRef::Mtx(m) => self.matrices[m as usize],
            s => self.inputs[s.input_index().expect("input strip in range")],
        }
    }

    /// Send index, in a bus node, of input strip `strip`'s tap `t` (any [`tap`] of a mono
    /// strip, `IN..=R`).
    pub fn bus_send(strip: usize, t: u32) -> u16 {
        (strip * tap::MONO_COUNT as usize + t as usize) as u16
    }

    /// Send indices `(left, right)`, in the main node, of input strip `strip`'s pan L/R taps.
    pub fn main_send_strip(strip: usize) -> (u16, u16) {
        ((strip * 2) as u16, (strip * 2 + 1) as u16)
    }

    /// Send indices `(left, right)`, in the main node, of bus `bus`'s pan L/R taps.
    pub fn main_send_bus(bus: usize) -> (u16, u16) {
        let b = INPUT_STRIPS * 2 + bus * 2;
        (b as u16, b as u16 + 1)
    }

    /// Send index, in the M/C node, of input strip `strip` (POST).
    pub fn mc_send_strip(strip: usize) -> u16 {
        strip as u16
    }

    /// Send index, in the M/C node, of bus `bus` (POST).
    pub fn mc_send_bus(bus: usize) -> u16 {
        (INPUT_STRIPS + bus) as u16
    }

    /// Send index, in a matrix node, of bus `bus`'s tap `t` (`IN..=POST`).
    pub fn mtx_send_bus(bus: usize, t: u32) -> u16 {
        (bus * MTX_TAPS + t as usize) as u16
    }

    /// Send index, in a matrix node, of main LR channel `ch` tap `t` (`IN..=POST`).
    pub fn mtx_send_main(t: u32, ch: u32) -> u16 {
        (BUSES * MTX_TAPS) as u16 + tap::stereo(t, ch) as u16
    }

    /// Send index, in a matrix node, of M/C tap `t` (`IN..=POST`).
    pub fn mtx_send_mc(t: u32) -> u16 {
        (BUSES * MTX_TAPS + 2 * MTX_TAPS) as u16 + t as u16
    }

    /// Send index, in a bus node, of generator output `k` ([`generator::out`]).
    pub fn bus_gen_send(k: u32) -> u16 {
        (INPUT_STRIPS * tap::MONO_COUNT as usize) as u16 + k as u16
    }

    /// Send index, in the main node, of generator output `k` into channel `ch` (0 = L, 1 = R).
    pub fn main_gen_send(k: u32, ch: u32) -> u16 {
        ((INPUT_STRIPS + BUSES) * 2) as u16 + (2 * k + ch) as u16
    }

    /// Send index, in the M/C node, of generator output `k`.
    pub fn mc_gen_send(k: u32) -> u16 {
        (INPUT_STRIPS + BUSES) as u16 + k as u16
    }

    /// Send index, in a matrix node, of the oscillator.
    pub fn mtx_osc_send() -> u16 {
        ((BUSES + 3) * MTX_TAPS) as u16
    }

    /// Input index, in an FX 1-4 node, of bus `bus` (POST) (value for
    /// [`crate::strip::param::ROUTE`]).
    pub fn fx_source_bus(bus: usize) -> u16 {
        bus as u16
    }

    /// Input index, in an FX 1-4 node, of M/C (POST).
    pub fn fx_source_mc() -> u16 {
        BUSES as u16
    }

    /// Output-router input index of `s` ([`crate::routing::Route::src`]).
    pub fn output_source(&self, s: Source) -> Option<u16> {
        self.sources.iter().position(|&x| x == s).map(|i| i as u16)
    }

    /// All output-patch sources, in input order.
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }
}

/// Build the X32 graph for `block` samples at `sample_rate`, with blocks from `factory`. The
/// routers run [`RoutingTable::passthrough`] (no publisher is kept).
pub fn build(
    block: usize,
    sample_rate: f32,
    factory: &mut dyn BlockFactory,
) -> Result<(Graph, Topology), GraphError> {
    let mut routing = RoutingSender::new(RoutingTable::silent());
    build_routed(block, sample_rate, factory, &mut routing)
}

/// [`build`] with routers subscribed to `routing`; publishes [`RoutingTable::passthrough`]
/// (adopted on the first cycle).
pub fn build_routed(
    block: usize,
    sample_rate: f32,
    factory: &mut dyn BlockFactory,
    routing: &mut RoutingSender,
) -> Result<(Graph, Topology), GraphError> {
    let mut g = GraphBuilder::new(block, sample_rate, NUM_EXTERNAL as u32);
    #[allow(clippy::too_many_arguments)]
    fn strip_node(
        g: &mut GraphBuilder,
        amix: &Arc<AutomixShared>,
        factory: &mut dyn BlockFactory,
        name: String,
        s: StripRef,
        ins: &[Port],
        sends: Vec<(u8, f32)>,
        stereo: bool,
    ) -> Result<NodeId, GraphError> {
        let chain = StripChain::new(|slot| factory.strip_block(s, slot));
        let mut node = StripNode::new(SendSum::new(sends), chain, stereo);
        if matches!(s, StripRef::Ch(_)) && ins.len() == 2 {
            // input 1: the odd/even partner's source (stereo-linked detection, X035)
            node = node.with_partner(1, g.block_size());
        } else if matches!(s, StripRef::Bus(_) | StripRef::Mtx(_)) {
            // linked bus / matrix pairs: the partner's send sum over the same inputs (X037)
            node = node.with_partner_sum(g.block_size());
        }
        match s {
            // channels 1-8: automixer (X03B)
            StripRef::Ch(k) if (k as usize) < automix::CHANNELS => {
                node = node.with_automix(Automix::new(amix.clone(), k as usize));
            }
            _ => {}
        }
        if s.input_index().is_some() {
            // key solo (X038)
            node = node.with_key_tap();
        }
        g.add_node(name, node.num_outputs(), ins, node)
    }
    let amix = AutomixShared::new(sample_rate);

    // L0: input router (every external -> ch 1-32, aux in 1-8).
    let all_ext: Vec<Port> = (0..NUM_EXTERNAL as u32).map(Port::External).collect();
    let input_router = g.add_node(
        "inrouter",
        InputRouter::OUTPUTS,
        &all_ext,
        InputRouter::new(routing.subscribe()),
    )?;

    // L0: oscillator + talkback (X038).
    let tb: Vec<Port> = (0..2)
        .map(|k| Port::External((EXT_TALKBACK + k) as u32))
        .collect();
    let gen = g.add_node("gen", generator::out::COUNT, &tb, GenNode::new(sample_rate))?;
    let gen_port = |k: u32| Port::node(gen, k);

    // L1: input strips.
    let mut inputs = Vec::with_capacity(INPUT_STRIPS);
    for i in 0..INPUT_STRIPS {
        let s = StripRef::input(i);
        let routed = |k: usize| Port::node(input_router, k as u32);
        let (name, port) = match s {
            StripRef::Ch(k) => (format!("ch{:02}", k + 1), routed(k as usize)),
            StripRef::AuxIn(k) => (format!("auxin{}", k + 1), routed(CHANNELS + k as usize)),
            StripRef::FxRtn(k) => (
                format!("fxrtn{}{}", k / 2 + 1, ["L", "R"][k as usize % 2]),
                Port::External((EXT_FX_RETURN + k as usize) as u32),
            ),
            _ => unreachable!(),
        };
        // ch 1-32 also read their odd/even partner's source (gain 0: only the linked
        // gate/dynamics detection uses it, X035)
        let (ins, sends) = match s {
            StripRef::Ch(k) => (
                vec![port, routed((k ^ 1) as usize)],
                vec![(0, 1.0), (0, 0.0)],
            ),
            _ => (vec![port], vec![(0, 1.0)]),
        };
        inputs.push(strip_node(
            &mut g, &amix, factory, name, s, &ins, sends, false,
        )?);
    }
    let strip_port = |i: usize, t: u32| Port::node(inputs[i], t);

    // L2: mix busses (every tap of every input strip, sends off).
    let bus_ins: Vec<Port> = (0..INPUT_STRIPS)
        .flat_map(|i| (0..tap::MONO_COUNT).map(move |t| (i, t)))
        .map(|(i, t)| strip_port(i, t))
        .chain((0..generator::out::COUNT).map(gen_port))
        .collect();
    let mut buses = Vec::with_capacity(BUSES);
    for b in 0..BUSES {
        let sends = vec![(0, 0.0); bus_ins.len()];
        let name = format!("bus{:02}", b + 1);
        let s = StripRef::Bus(b as u8);
        buses.push(strip_node(
            &mut g, &amix, factory, name, s, &bus_ins, sends, false,
        )?);
    }
    let bus_port = |b: usize, t: u32| Port::node(buses[b], t);

    // L3: main LR, M/C; FX slots (L4: they may read M/C).
    let mut main_ins = Vec::new();
    let mut main_sends = Vec::new();
    for i in 0..INPUT_STRIPS {
        main_ins.extend([strip_port(i, tap::L), strip_port(i, tap::R)]);
        main_sends.extend([(0, 1.0), (1, 1.0)]);
    }
    for b in 0..BUSES {
        main_ins.extend([bus_port(b, tap::L), bus_port(b, tap::R)]);
        main_sends.extend([(0, 0.0), (1, 0.0)]);
    }
    for k in 0..generator::out::COUNT {
        main_ins.extend([gen_port(k), gen_port(k)]);
        main_sends.extend([(0, 0.0), (1, 0.0)]);
    }
    let main = strip_node(
        &mut g,
        &amix,
        factory,
        "main".into(),
        StripRef::Main,
        &main_ins,
        main_sends,
        true,
    )?;
    let mc_ins: Vec<Port> = (0..INPUT_STRIPS)
        .map(|i| strip_port(i, tap::POST))
        .chain((0..BUSES).map(|b| bus_port(b, tap::POST)))
        .chain((0..generator::out::COUNT).map(gen_port))
        .collect();
    let sends = vec![(0, 0.0); mc_ins.len()];
    let mc = strip_node(
        &mut g,
        &amix,
        factory,
        "mc".into(),
        StripRef::Mc,
        &mc_ins,
        sends,
        false,
    )?;
    let mut fx_ins: Vec<Port> = (0..BUSES).map(|b| bus_port(b, tap::POST)).collect();
    fx_ins.push(Port::node(mc, tap::POST));
    let mut fx = Vec::with_capacity(FX_SLOTS);
    for k in 0..FX_SLOTS {
        let send = k < FX_WITH_RETURNS;
        let src = send.then(|| Topology::fx_source_bus(12 + k));
        let node = FxNode::new([src, src], factory.fx_block(k));
        let ins: &[Port] = if send { &fx_ins } else { &[] };
        fx.push(g.add_node(format!("fx{}", k + 1), 2, ins, node)?);
    }

    // L4: matrices (taps IN..POST of busses, main LR, M/C).
    let mut mtx_ins: Vec<Port> = Vec::new();
    for b in 0..BUSES {
        mtx_ins.extend((0..MTX_TAPS as u32).map(|t| bus_port(b, t)));
    }
    mtx_ins.extend((0..tap::STEREO_COUNT).map(|o| Port::node(main, o)));
    mtx_ins.extend((0..MTX_TAPS as u32).map(|t| Port::node(mc, t)));
    mtx_ins.push(gen_port(generator::out::OSC));
    let mut matrices = Vec::with_capacity(MATRICES);
    for m in 0..MATRICES {
        let sends = vec![(0, 0.0); mtx_ins.len()];
        let name = format!("mtx{}", m + 1);
        let s = StripRef::Mtx(m as u8);
        matrices.push(strip_node(
            &mut g, &amix, factory, name, s, &mtx_ins, sends, false,
        )?);
    }

    // L5: monitor (X038), beside the output router.
    let mute_node = |i: usize| match crate::routing::addr::mute_strip(i) {
        StripRef::Bus(b) => buses[b as usize],
        StripRef::Main => main,
        StripRef::Mc => mc,
        StripRef::Mtx(m) => matrices[m as usize],
        s => inputs[s.input_index().expect("input strip")],
    };
    let mon_ins = monitor::monitor_inputs(mute_node, |k| Port::External((EXT_AUX_IN + k) as u32));
    let mon_ports: Vec<Port> = mon_ins.iter().map(|&(_, p)| p).collect();
    let monitor = g.add_node(
        "monitor",
        monitor::OUTPUTS,
        &mon_ports,
        MonitorNode::new(sample_rate, block),
    )?;

    // L5: output router.
    let mut sources = Vec::new();
    let mut out_ins = Vec::new();
    let mut src = |s: Source, p: Port| {
        sources.push(s);
        out_ins.push(p);
    };
    for k in 0..CARD_CHANNELS {
        src(
            Source::CardIn(k as u8),
            Port::External((EXT_CARD_IN + k) as u32),
        );
    }
    for k in 0..AUX_INS {
        src(
            Source::AuxIn(k as u8),
            Port::External((EXT_AUX_IN + k) as u32),
        );
    }
    let mono_strips = (0..INPUT_STRIPS)
        .map(|i| (StripRef::input(i), inputs[i]))
        .chain(
            buses
                .iter()
                .enumerate()
                .map(|(b, &n)| (StripRef::Bus(b as u8), n)),
        )
        .chain([(StripRef::Mc, mc)])
        .chain(
            matrices
                .iter()
                .enumerate()
                .map(|(m, &n)| (StripRef::Mtx(m as u8), n)),
        );
    for (s, n) in mono_strips {
        for t in tap::IN..=tap::POST {
            src(Source::tap(s, t), Port::node(n, t));
        }
    }
    for t in tap::IN..=tap::POST {
        for ch in 0..2 {
            let s = Source::Tap {
                strip: StripRef::Main,
                tap: t,
                ch: ch as u8,
            };
            src(s, Port::node(main, tap::stereo(t, ch)));
        }
    }
    for (k, &n) in fx.iter().enumerate() {
        let slot = k as u8;
        src(Source::Fx { slot, right: false }, Port::node(n, 0));
        src(Source::Fx { slot, right: true }, Port::node(n, 1));
    }
    let raw = (0..32)
        .map(Phys::Local)
        .chain((0..48).map(Phys::Aes50A))
        .chain((0..48).map(Phys::Aes50B))
        .chain((0..2).map(Phys::Talkback));
    for p in raw {
        src(Source::Input(p), Port::External(p.external() as u32));
    }
    for ch in 0..2u8 {
        // one block late (see the module docs)
        src(
            Source::Monitor(ch),
            Port::External((EXT_MONITOR + ch as usize) as u32),
        );
    }
    let output = g.add_node(
        "out",
        NUM_OUTPUTS as u32,
        &out_ins,
        OutputRouter::new(routing.subscribe(), NUM_OUTPUTS).with_delay(
            LOCAL_OUTS,
            sample_rate,
            block,
        ),
    )?;

    let topo = Topology {
        inputs,
        buses,
        main,
        mc,
        matrices,
        fx,
        output,
        input_router,
        gen,
        monitor,
        sources,
    };
    routing.publish(RoutingTable::passthrough(&topo));
    Ok((g.build()?, topo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_shape_and_levels() {
        let (g, t) = build(64, 48_000.0, &mut Placeholders).unwrap();
        assert_eq!(g.num_external(), NUM_EXTERNAL);
        assert_eq!(
            g.num_nodes(),
            1 + 1 + INPUT_STRIPS + BUSES + 2 + FX_SLOTS + MATRICES + 1 + 1
        );
        assert_eq!(g.num_levels(), 6);
        // L0: input router, FX return strips (externals only), FX 5-8 (insert-only);
        // L1: ch 1-32 and aux 1-8 (fed by the router)
        assert_eq!(g.level_of(t.input_router), 0);
        for (i, &n) in t.inputs.iter().enumerate() {
            let want = if i < ROUTED_INPUTS { 1 } else { 0 };
            assert_eq!(g.level_of(n), want, "{}", g.name_of(n));
        }
        assert_eq!(
            g.level_range(0).len(),
            2 + FX_RETURNS + FX_SLOTS - FX_WITH_RETURNS
        );
        assert_eq!(g.level_of(t.gen), 0);
        assert_eq!(g.level_range(1).len(), ROUTED_INPUTS);
        assert_eq!(g.level_range(2).len(), BUSES);
        assert_eq!(g.level_range(3).len(), 2);
        assert_eq!(g.level_range(4).len(), MATRICES + FX_WITH_RETURNS);
        assert_eq!(g.level_range(5).len(), 2);
        assert_eq!(g.level_of(t.monitor), 5);
        assert_eq!(g.level_of(t.main), 3);
        assert_eq!(g.level_of(t.fx[3]), 4); // reads M/C
        assert_eq!(g.level_of(t.fx[7]), 0); // insert-only: no inputs
        assert_eq!(g.level_of(t.matrices[0]), 4);
        assert_eq!(g.level_of(t.output), 5);
        // ch 1 also reads ch 2's source (stereo-link partner)
        assert_eq!(
            g.inputs_of(t.inputs[0]),
            &[Port::node(t.input_router, 0), Port::node(t.input_router, 1)]
        );
        assert_eq!(g.inputs_of(t.inputs[39]), &[Port::node(t.input_router, 39)]);
        assert_eq!(g.inputs_of(t.input_router).len(), NUM_EXTERNAL);
        let i = t.output_source(Source::input(Phys::Aes50B(47))).unwrap();
        assert_eq!(
            g.inputs_of(t.output)[i as usize],
            Port::External((EXT_AES50B_IN + 47) as u32)
        );
        assert_eq!(
            t.output_source(Source::input(Phys::Usb(1))),
            t.output_source(Source::AuxIn(7))
        );
        assert_eq!(g.name_of(t.inputs[0]), "ch01");
        assert_eq!(g.name_of(t.inputs[32]), "auxin1");
        assert_eq!(g.name_of(t.inputs[47]), "fxrtn4R");
        assert_eq!(g.num_outputs_of(t.output), NUM_OUTPUTS);
        assert_eq!(g.num_outputs_of(t.main), tap::STEREO_COUNT as usize);
        assert_eq!(g.num_outputs_of(t.buses[0]), tap::MONO_COUNT as usize);
        assert_eq!(g.num_outputs_of(t.inputs[0]), tap::MONO_COUNT as usize + 1);
        assert_eq!(
            g.inputs_of(t.inputs[40]),
            &[Port::External(EXT_FX_RETURN as u32)]
        );
        assert_eq!(g.inputs_of(t.buses[0]).len(), INPUT_STRIPS * 7 + 3);
        assert_eq!(g.inputs_of(t.main).len(), (INPUT_STRIPS + BUSES + 3) * 2);
        // generator injection (X038)
        let bus = g.inputs_of(t.buses[2]);
        assert_eq!(
            bus[Topology::bus_gen_send(generator::out::TB_B) as usize],
            Port::node(t.gen, generator::out::TB_B)
        );
        let main = g.inputs_of(t.main);
        assert_eq!(
            main[Topology::main_gen_send(generator::out::OSC, 1) as usize],
            Port::node(t.gen, generator::out::OSC)
        );
        assert_eq!(
            g.inputs_of(t.mc)[Topology::mc_gen_send(generator::out::TB_A) as usize],
            Port::node(t.gen, generator::out::TB_A)
        );
        assert_eq!(
            g.inputs_of(t.matrices[1])[Topology::mtx_osc_send() as usize],
            Port::node(t.gen, generator::out::OSC)
        );
        // monitor inputs (X038)
        use crate::mix::monitor::input as mi;
        let mon = g.inputs_of(t.monitor);
        assert_eq!(mon.len(), mi::COUNT);
        assert_eq!(
            mon[mi::strip(5, mi::PFL_R)],
            Port::node(t.inputs[5], tap::PRE)
        );
        assert_eq!(
            mon[mi::strip(5, mi::AFL_R)],
            Port::node(t.inputs[5], tap::R)
        );
        assert_eq!(
            mon[mi::strip(5, mi::KEY_L)],
            Port::node(t.inputs[5], tap::KEY)
        );
        assert_eq!(
            mon[mi::strip(INPUT_STRIPS + BUSES, mi::AFL_R)],
            Port::node(t.main, tap::stereo(tap::POST, 1))
        );
        assert_eq!(
            mon[mi::strip(INPUT_STRIPS + BUSES + 2, mi::PFL_L)],
            Port::node(t.matrices[0], tap::PRE)
        );
        assert_eq!(mon[mi::AUX + 3], Port::External((EXT_AUX_IN + 7) as u32));
        let i = t.output_source(Source::Monitor(1)).unwrap();
        assert_eq!(
            g.inputs_of(t.output)[i as usize],
            Port::External((EXT_MONITOR + 1) as u32)
        );

        // helpers agree with the wiring
        let bus = g.inputs_of(t.buses[3]);
        assert_eq!(
            bus[Topology::bus_send(5, tap::PRE_EQ) as usize],
            Port::node(t.inputs[5], tap::PRE_EQ)
        );
        assert_eq!(
            bus[Topology::bus_send(47, tap::R) as usize],
            Port::node(t.inputs[47], tap::R)
        );
        let main = g.inputs_of(t.main);
        assert_eq!(
            main[Topology::main_send_bus(2).1 as usize],
            Port::node(t.buses[2], tap::R)
        );
        assert_eq!(
            main[Topology::main_send_strip(7).0 as usize],
            Port::node(t.inputs[7], tap::L)
        );
        let mc = g.inputs_of(t.mc);
        assert_eq!(
            mc[Topology::mc_send_bus(15) as usize],
            Port::node(t.buses[15], tap::POST)
        );
        assert_eq!(
            mc[Topology::mc_send_strip(9) as usize],
            Port::node(t.inputs[9], tap::POST)
        );
        let mtx = g.inputs_of(t.matrices[5]);
        assert_eq!(mtx.len(), (BUSES + 3) * MTX_TAPS + 1);
        assert_eq!(
            mtx[Topology::mtx_send_main(tap::POST, 1) as usize],
            Port::node(t.main, tap::stereo(tap::POST, 1))
        );
        assert_eq!(
            mtx[Topology::mtx_send_mc(tap::IN) as usize],
            Port::node(t.mc, tap::IN)
        );
        assert_eq!(
            mtx[Topology::mtx_send_bus(4, tap::PRE) as usize],
            Port::node(t.buses[4], tap::PRE)
        );
        let fx = g.inputs_of(t.fx[0]);
        assert_eq!(
            fx[Topology::fx_source_mc() as usize],
            Port::node(t.mc, tap::POST)
        );
        let out = g.inputs_of(t.output);
        assert_eq!(out.len(), t.sources().len());
        let i = t
            .output_source(Source::Fx {
                slot: 7,
                right: true,
            })
            .unwrap();
        assert_eq!(out[i as usize], Port::node(t.fx[7], 1));
        let i = t.output_source(Source::CardIn(31)).unwrap();
        assert_eq!(out[i as usize], Port::External(31));
        let i = t
            .output_source(Source::tap(StripRef::Mtx(5), tap::PRE_EQ))
            .unwrap();
        assert_eq!(out[i as usize], Port::node(t.matrices[5], tap::PRE_EQ));
        assert_eq!(t.strip(StripRef::FxRtn(0)), t.inputs[40]);
        assert_eq!(t.strip(StripRef::Mtx(2)), t.matrices[2]);
        for i in 0..INPUT_STRIPS {
            assert_eq!(StripRef::input(i).input_index(), Some(i));
        }
        assert_eq!(StripRef::Bus(0).input_index(), None);
    }

    #[test]
    fn factory_sees_every_slot() {
        let mut seen = Vec::new();
        let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
            seen.push((s, slot));
            Box::new(Bypass)
        };
        build(32, 48_000.0, &mut f).unwrap();
        // 48 input + 16 bus + main + mc + 6 matrices, 5 slots each
        assert_eq!(seen.len(), (INPUT_STRIPS + BUSES + 2 + MATRICES) * 5);
        assert!(seen.contains(&(StripRef::Mtx(5), Slot::Insert)));
        assert!(seen.contains(&(StripRef::Main, Slot::Eq)));
    }
}
