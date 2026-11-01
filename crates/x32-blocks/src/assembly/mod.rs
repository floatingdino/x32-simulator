//! X32 channel-strip assembly (X035): the [`ConsoleBlocks`] factory that puts the real X031-X034
//! blocks into every strip of the engine graph, the slot adapters ([`slots`]) and stereo-link
//! parameter mirroring ([`link`]).
//!
//! # Strips (signal-flow.md 3-6)
//!
//! | strip | Input | Gate | Dyn | Eq | Insert |
//! |---|---|---|---|---|---|
//! | ch 1-32 | trim, polarity, delay, low cut; publishes key `In01-32` | gate (key bank) | dyn, 2 ch capacity (linked pairs), key bank | 4-band | [`InsertSlot`] |
//! | aux in 1-8 | trim, polarity; key `Aux1-6`, `USB L/R` | - | - | 4-band | - |
//! | FX return 1L-4R | (no parameters); key `Fx1L..4R` | - | - | 4-band | - |
//! | bus 1-16 | (no parameters); key `Bus01-16` | - | dyn, 2 ch capacity (linked pairs), key bank (incl. busses) | 6-band | [`InsertSlot`] |
//! | main LR | - | - | dyn, stereo linked | 6-band + crossovers | [`InsertSlot`] |
//! | matrix 1-6 | polarity (`/mtx/NN/preamp invert`; no trim on the X32) | - | dyn, 2 ch capacity (linked pairs) | 6-band + crossovers | [`InsertSlot`] |
//! | M/C | - | - | dyn | 6-band + crossovers | [`InsertSlot`] |
//!
//! `-` = [`Bypass`]. Main / M/C / matrix dynamics have no `keysrc` (signal-flow.md 6). Crossover
//! types (`BU6..LR24`) on band 1 / 6 of main / M/C / matrix EQs silence band 2 / 5
//! ([`EqKind::MainMatrix`]); bus EQs have the six plain types only.
//!
//! # Output strips (X037)
//!
//! Bus, main LR, M/C and matrix strips run the same chain and taps as the channels (below) on
//! their send sum (`IN/LC` = the sum): `[Insert PRE] -> [Dyn PRE] -> 6-band EQ -> [Dyn POST] ->
//! [Insert POST] -> mute / fader`, the sends / LR / M/C assigns from the mix composer (X036).
//! Tests: `tests/output_strips.rs` (order and taps per strip type, inserts, crossovers, linked
//! pairs, bus keys, Rivers recall), `tests/no_alloc_output_strips.rs`.
//!
//! **Linked bus / matrix pairs** (`/config/buslink`, `/config/mtxlink`): every bus (matrix) node
//! reads the same inputs, so each side also recomputes its partner's send sum (gains mirrored by
//! the composer to `param::PAIR_SEND`, link flag `param::LINK_PAIR`) and runs its chain on
//! `[own, partner]` like a linked channel: one detector over both sides, one gain, only the own
//! side output. Busses / matrices have no `linkcfg`: detection is linked whenever the pair is.
//! Parameters are mirrored by [`link::LinkMirror`] (everything but name, polarity, pans and
//! `insert/sel`).
//!
//! # Processing order and taps
//!
//! `Input -> Gate -> [Insert PRE] -> [Dyn PRE] -> Eq -> [Dyn POST] -> [Insert POST]`, chosen per strip
//! from `dyn/pos` and `insert/pos` after every parameter commit (`StripChain::sync_order`, X32
//! factory default POST / POST). Taps: `IN/LC` after Input, `<-EQ` immediately before the EQ (so it
//! includes a PRE insert and PRE dynamics [I: open question 3]), `EQ->` immediately after it (POST
//! dynamics excluded, \[W]), `PRE` after the whole chain, `POST` after mute/fader. A reorder is
//! step-free: the EQ's filter state is scaled by the dynamics' current gain when the dynamics move
//! across it (the EQ is linear, so this is the state it would have had in the new order).
//!
//! # Stereo-linked channel pairs
//!
//! `/config/chlink` + `/config/linkcfg/dyn` (bound in `console_map`, fan-out to both / all
//! channels): each channel of a linked pair runs its chain on `[own, partner]` (the partner's
//! source is a second graph input of every channel node) so gate and dynamics detect on the max of
//! both sides and apply one gain, exactly as one stereo block; only the own side is output. Both
//! channels compute the same gain (their parameters are mirrored by [`link::LinkMirror`] as the
//! console does), at the cost of running the pair's chains twice. Parameter mirroring follows
//! `linkcfg` (`hadly`: trim, low cut, delay; `eq`; `dyn`: gate + dyn; `fdrmute`) [I: low cut under
//! `hadly`].
//!
//! # Headamp gain
//!
//! `/headamp/NNN/gain` is applied to the *source* in the engine's input router (bound in
//! `console_map`), so every strip fed by that headamp gets it and card / USB / FX / bus sources
//! get 0 dB, whatever the routing (virtual soundcheck included). The Input block's own
//! `HEADAMP_GAIN` parameter stays at 0 dB.
//!
//! # Keys and telemetry
//!
//! One [`KeyBank`] per console: every input strip and bus publishes its Input-slot output; the gate
//! and dynamics of ch 1-32 and the bus dynamics read `keysrc` one block late (`crate::key`). Gate GR
//! and dyn GR (+ dyn key level) are pushed as telemetry each poll; `Console::set_meters` folds them
//! into the meter bank (X013).
//!
//! # FX rack (X040)
//!
//! [`ConsoleBlocks`] owns one [`FxRack`]: the 8 FX nodes get its [`crate::fx::FxSlotBlock`]s and
//! every Insert slot of ch / bus / main / M-C / matrix its [`crate::fx::FxInsert`] (send/return,
//! inserts incl. dual halves on different strips: `crate::fx::rack`). Hand the console's meter bank
//! to [`FxRack::attach_meters`] for the GEQ RTA sources ([`build_console_fx`] returns the rack).

pub mod link;
pub mod slots;

pub use slots::{DynSlot, EqSlot, InputSlot, InsertRack, InsertSlot};

use x32_engine::graph::GraphError;
use x32_engine::strip::{Bypass, Slot, StripBlock};
use x32_engine::topology::{BlockFactory, StripRef};
use x32_engine::{Console, ConsoleConfig};

use crate::eq::EqKind;
use crate::fx::FxRack;
use crate::gate::GateBlock;
use crate::input::{InputBlock, InputConfig};
use crate::key::{source_index, KeyBank, KeyOut};

/// Makes an [`InsertRack`] for a strip (X040), `None` = no insert processing.
pub type RackMaker = Box<dyn FnMut(StripRef) -> Option<Box<dyn InsertRack>>>;

/// Block factory for the whole console (see the module docs).
pub struct ConsoleBlocks {
    fs: f64,
    block: usize,
    bank: KeyBank,
    fx: FxRack,
    racks: Option<RackMaker>,
}

impl ConsoleBlocks {
    /// Blocks for `fs` Hz and engine blocks of `block` samples, with an FX rack (X040).
    pub fn new(fs: f64, block: usize) -> Self {
        Self {
            fs,
            block,
            bank: KeyBank::new(block),
            fx: FxRack::new(fs, block),
            racks: None,
        }
    }

    /// Replace the Insert slots' racks (default: the FX rack's insert handles) for the strips
    /// built from now on.
    pub fn with_insert_racks(mut self, make: RackMaker) -> Self {
        self.racks = Some(make);
        self
    }

    /// The FX rack.
    pub fn fx_rack(&self) -> &FxRack {
        &self.fx
    }

    /// The console's key bank.
    pub fn key_bank(&self) -> &KeyBank {
        &self.bank
    }

    fn key_out(&self, s: StripRef) -> Option<KeyOut> {
        source_index(s).map(|i| KeyOut::new(self.bank.clone(), i))
    }

    fn insert(&mut self, s: StripRef) -> Box<dyn StripBlock> {
        let rack = match self.racks.as_mut() {
            Some(m) => m(s),
            None => self
                .fx
                .insert(s)
                .map(|r| Box::new(r) as Box<dyn InsertRack>),
        };
        Box::new(InsertSlot::new(rack))
    }
}

impl BlockFactory for ConsoleBlocks {
    fn strip_block(&mut self, s: StripRef, slot: Slot) -> Box<dyn StripBlock> {
        let (fs, block) = (self.fs, self.block);
        let kb = self.bank.clone();
        let bank = || Some(kb.clone());
        match (s, slot) {
            // input channels: everything, two channels of capacity for linked detection
            (StripRef::Ch(_), Slot::Input) => {
                let cfg = InputConfig {
                    channels: 2,
                    ..InputConfig::channel(fs)
                };
                Box::new(InputSlot(InputBlock::new(cfg, self.key_out(s))))
            }
            (StripRef::Ch(_), Slot::Gate) => Box::new(GateBlock::new(fs, block, bank())),
            (StripRef::Ch(_), Slot::Dyn) => Box::new(DynSlot::new(fs, block, 2, bank())),
            (StripRef::Ch(_) | StripRef::AuxIn(_) | StripRef::FxRtn(_), Slot::Eq) => {
                Box::new(EqSlot::new(EqKind::Input, fs))
            }
            // aux in / FX return / bus: input stage (aux trim + polarity) and key publication
            (StripRef::AuxIn(_) | StripRef::FxRtn(_) | StripRef::Bus(_), Slot::Input) => Box::new(
                InputSlot(InputBlock::new(InputConfig::plain(fs, 1), self.key_out(s))),
            ),
            // busses / matrices: 2 channels of capacity for linked pairs (buslink / mtxlink)
            (StripRef::Bus(_), Slot::Dyn) => Box::new(DynSlot::new(fs, block, 2, bank())),
            (StripRef::Bus(_), Slot::Eq) => Box::new(EqSlot::new(EqKind::Bus, fs)),
            // main LR (stereo), M/C, matrices
            (StripRef::Mtx(_), Slot::Input) => {
                Box::new(InputSlot(InputBlock::new(InputConfig::plain(fs, 1), None)))
            }
            (StripRef::Main | StripRef::Mtx(_), Slot::Dyn) => {
                Box::new(DynSlot::new(fs, block, 2, None))
            }
            (StripRef::Mc, Slot::Dyn) => Box::new(DynSlot::new(fs, block, 1, None)),
            (StripRef::Main | StripRef::Mc | StripRef::Mtx(_), Slot::Eq) => {
                Box::new(EqSlot::new(EqKind::MainMatrix, fs))
            }
            (
                StripRef::Ch(_)
                | StripRef::Bus(_)
                | StripRef::Main
                | StripRef::Mc
                | StripRef::Mtx(_),
                Slot::Insert,
            ) => self.insert(s),
            _ => Box::new(Bypass),
        }
    }

    fn fx_block(&mut self, fx: usize) -> Box<dyn StripBlock> {
        Box::new(self.fx.fx_block(fx))
    }
}

/// Build a console with the real strip blocks ([`ConsoleBlocks`]). Returns the console and its key
/// bank. Control thread.
pub fn build_console(cfg: ConsoleConfig) -> Result<(Console, KeyBank), GraphError> {
    let (c, keys, _) = build_console_fx(cfg)?;
    Ok((c, keys))
}

/// [`build_console`], also returning the FX rack (attach the meter bank with
/// [`FxRack::attach_meters`] after `Console::set_meters`). Control thread.
pub fn build_console_fx(cfg: ConsoleConfig) -> Result<(Console, KeyBank, FxRack), GraphError> {
    let mut f = ConsoleBlocks::new(cfg.sample_rate as f64, cfg.block);
    let c = Console::build(cfg, &mut f)?;
    Ok((c, f.bank, f.fx))
}
