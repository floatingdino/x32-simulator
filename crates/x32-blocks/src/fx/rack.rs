//! The X32 FX rack: 8 true-stereo slots shared by the FX nodes of the engine graph (send/return)
//! and the strips' insert points, plus the per-slot meters, gain-reduction telemetry and the
//! pre-GEQ RTA feed.
//!
//! # X32 rules mirrored (signal-flow.md 9, models.md 6-7, schema)
//!
//! * `/fx/N/type` selects one of the 61 types ([`super::TypeSpec`]); slots 5-8 offer only the 34
//!   insert types: a type outside the slot's list is rejected ([`FxRack::rejected`]), whatever
//!   path the selection came from (the store already maps the slot's enum list).
//! * **Send / return** (FX 1-4): the engine's FX node selects `/fx/N/source/{l,r}` (`MIX1-16`,
//!   `M/C`; `INS` = silence) and runs the slot through [`FxSlotBlock`]; its outputs reach the
//!   `fxrtn` strips one block later (engine.md). FX 5-8 have no return.
//! * **Inserts**: `/{ch,bus,main/st,main/m,mtx}/NN/insert/sel` = `OFF, FX1L, FX1R .. FX8R,
//!   AUX1-6`. A mono strip owns one half of a slot; the stereo main LR owns both halves of the slot
//!   it selects (L -> L, R -> R) \[I]. Every insert that selects a half claims it (on or off); the
//!   owner is the claiming insert with the lowest id ([`insert_id`]: ch, bus, LR, M/C, mtx order),
//!   so the result does not depend on scene load order; a second claim passes dry (the console
//!   warns about double use \[M]). [`FxRack::owner`] answers `/-insert`. While any half is claimed
//!   the slot is an insert ([`SlotMode::Insert`]) and its FX node outputs silence: inserts win
//!   over a send source \[I]. `AUX1-6` inserts pass dry (no external loop is modelled) \[I].
//! * **Insert on/off** fades the slot in/out over [`XFADE_S`] (dry <-> wet); while off the slot
//!   receives silence \[I].
//!
//! # Topologies and insert paths
//!
//! | type | owners | path | latency |
//! |---|---|---|---|
//! | dual (A/B halves) | any | each half runs its own instance inline in its owner strip (two strips may run them at once) | model |
//! | stereo / M-S | one strip owns both halves (main LR) | inline stereo | model |
//! | stereo / M-S | one mono strip owns one half | inline stereo, the other input silent, the other output discarded \[I] | model |
//! | stereo / M-S | the halves are owned by two different strips | **deferred**: each owner feeds its half and receives the result of the previous block; the model runs once per cycle at level 0 | model + 1 block |
//!
//! The deferred path is the price of mono strips in a parallel graph: two strips of the same level
//! cannot both see each other's insert signal in the same block, and a stereo-coupled model (LIM,
//! FAC, a reverb) must see both. Both sides are delayed equally, so a linked pair stays aligned;
//! [`FxInsert`] reports the extra block in its latency. On the console the FX DSP has its own
//! latency anyway (X32 does not report it, signal-flow.md 9 \[I]).
//!
//! # Scheduling and safety
//!
//! Every slot's state lives in interior-mutable cells (`SlotCell`) mutated without locks under
//! the engine's phase discipline:
//! * **driver thread, between cycles**: parameters (`set_model`, `set_param`, `commit` on the FX
//!   node), insert claims ([`FxInsert::configure`] from the Insert slot's commit), telemetry and
//!   meter words. No worker runs.
//! * **level 0** (FX 5-8 nodes, insert-only, no inputs): FX node `4 + k` *services* slots `k` and
//!   `4 + k` ([`FxRack::service`]): completes a pending type switch, re-plans owners / paths, and
//!   runs the deferred stereo models. Nothing else touches those slots at level 0.
//! * **levels 1-4**: each half cell is touched only by its planned owner, the stereo cell only by
//!   the planned stereo owner, or (send mode) by the slot's FX node. The plan changes only at level
//!   0, and level barriers order every access (happens-before), as they order the graph's buffers.
//!
//! # Type switches (glitch- and allocation-free)
//!
//! Each slot preallocates one instance per type it offers (two half instances for dual types) at
//! construction ([`super::Registry`]); nothing is allocated afterwards. `Model { t }` loads type
//! `t`'s defaults and routes the following parameters to it at once; the running type fades out
//! (wet -> dry for inserts, -> silence for send effects, [`XFADE_S`]), the service swaps in `t`
//! (cleared state) and it fades in. Re-selecting the running type during the fade-out reverses
//! it; a third type during a fade is applied when the fade completes. A switch can therefore
//! never step, and two models never run at once.
//!
//! # Meters, telemetry, RTA
//!
//! The FX node's telemetry pushes the running model's gain reduction
//! (`telemetry_kind::GAIN_REDUCTION_DB`, block `FX_EFFECT`) and writes the slot's meter words
//! ([`super::FxModel::meter_words`], else the GR as gains in `/meters/10` words 0/1) and, for
//! inserts, the send/return peaks the owners measured. With metering attached
//! ([`FxRack::attach_meters`]) the rack is the producer of the GEQ RTA sources (`74 + 2k + side`
//! half, `90 + k` stereo, PRE = model input, POST = output), whichever path runs the slot.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use x32_engine::graph::ProcessCtx;
use x32_engine::meters::{abs_max, FxMeterWords, LevelBank, FX10_WORDS};
use x32_engine::params::{telemetry_kind, TelemetryWriter, TARGET_BASE};
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::topology::{StripRef, BUSES, CHANNELS, FX_SLOTS, FX_WITH_RETURNS, MATRICES};

use super::registry::{Registry, Topology};
use super::wrap::dual_meter_words;
use super::{Fade, FxModel, SlotArena, TypeSpec, METER_WORDS};
use crate::assembly::InsertRack;

/// Type-switch and insert on/off fade time.
pub const XFADE_S: f64 = 0.005;
/// Insert ids: ch 1-32, bus 1-16, main LR, M/C, mtx 1-6.
pub const INSERT_IDS: usize = CHANNELS + BUSES + 2 + MATRICES;
const _: () = assert!(INSERT_IDS <= 64, "claims are one u64 per half");
const NO_OWNER: u16 = u16::MAX;
const NO_TYPE: u16 = u16::MAX;
/// Service cycles after which a type switch completes even if an owner stopped fading.
const SWITCH_TIMEOUT_BLOCKS: u32 = 64;

/// Insert id of a strip with an insert point (`None` for aux in / FX returns).
pub fn insert_id(s: StripRef) -> Option<u16> {
    Some(match s {
        StripRef::Ch(i) if (i as usize) < CHANNELS => i as u16,
        StripRef::Bus(b) if (b as usize) < BUSES => (CHANNELS + b as usize) as u16,
        StripRef::Main => (CHANNELS + BUSES) as u16,
        StripRef::Mc => (CHANNELS + BUSES + 1) as u16,
        StripRef::Mtx(m) if (m as usize) < MATRICES => (CHANNELS + BUSES + 2 + m as usize) as u16,
        _ => return None,
    })
}

/// Strip of insert id `id`.
pub fn insert_strip(id: u16) -> Option<StripRef> {
    let i = id as usize;
    Some(match i {
        i if i < CHANNELS => StripRef::Ch(i as u8),
        i if i < CHANNELS + BUSES => StripRef::Bus((i - CHANNELS) as u8),
        i if i == CHANNELS + BUSES => StripRef::Main,
        i if i == CHANNELS + BUSES + 1 => StripRef::Mc,
        i if i < INSERT_IDS => StripRef::Mtx((i - CHANNELS - BUSES - 2) as u8),
        _ => return None,
    })
}

/// `(slot 0..8, half 0/1)` of an insert `sel` value (`1 = FX1L .. 16 = FX8R`); `None` for OFF and
/// `AUX1-6`.
pub fn decode_sel(sel: u16) -> Option<(usize, usize)> {
    (1..=2 * FX_SLOTS as u16)
        .contains(&sel)
        .then(|| (((sel - 1) / 2) as usize, ((sel - 1) % 2) as usize))
}

/// What a slot is used as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotMode {
    /// FX 5-8 without an insert: nothing runs.
    Idle = 0,
    /// FX 1-4 without an insert: the FX node runs the slot on its sources.
    Send = 1,
    /// At least one half is claimed by an insert.
    Insert = 2,
}

/// How a claimed half runs (see the module table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Path {
    /// Not claimed (or nothing selected): dry.
    None = 0,
    /// Dual type: the half's own instance, inline.
    Half = 1,
    /// Stereo type, inline in the single owner.
    Stereo = 2,
    /// Stereo type over two owners: one block late.
    Deferred = 3,
}

impl Path {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Path::Half,
            2 => Path::Stereo,
            3 => Path::Deferred,
            _ => Path::None,
        }
    }
}

type Models = Box<[Option<Box<dyn FxModel>>]>;

/// One half's insert state (owner thread during a cycle).
struct Half {
    /// Dual types: this half's instance per type number.
    models: Models,
    fade: Fade,
    dry: Box<[f32]>,
    /// Deferred path: owner input of this cycle / model output of the previous one.
    inbuf: Box<[f32]>,
    outbuf: Box<[f32]>,
    send_pk: f32,
    ret_pk: f32,
}

/// The stereo instances and the send-mode state.
struct Stereo {
    /// Stereo types: the instance per type number.
    models: Models,
    /// Send-mode fade (against silence).
    fade: Fade,
    /// Silent other side for a mono owner of a stereo type.
    other: Box<[f32]>,
}

/// Driver-thread state.
struct Ctl {
    claims: [u64; 2],
    /// Type receiving parameters (the last valid `Model`).
    sel_type: u16,
    dirty_stereo: u64,
    dirty_half: [u64; 2],
}

/// One slot (see the module docs for who may touch which cell when).
struct SlotCell {
    ctl: UnsafeCell<Ctl>,
    stereo: UnsafeCell<Stereo>,
    half: [UnsafeCell<Half>; 2],
    /// Running type (`NO_TYPE`: none selected yet).
    cur: AtomicU16,
    /// Type to switch to (== `cur` when no switch is pending).
    pending: AtomicU16,
    /// Service blocks since the switch started.
    switch_age: AtomicU32,
    /// Lowest claiming insert per half (driver thread).
    claim_owner: [AtomicU16; 2],
    /// Plan (written at service).
    mode: AtomicU8,
    path: [AtomicU8; 2],
    owner: [AtomicU16; 2],
    /// Latency of the running model (samples).
    latency: AtomicU32,
    max_latency: u32,
    rejected: AtomicU32,
}

// SAFETY: see the module docs ("Scheduling and safety"): every cell has one accessor per phase,
// and the engine's level barriers order the phases.
unsafe impl Sync for SlotCell {}

struct Shared {
    slots: Box<[SlotCell]>,
    block: usize,
    bank: OnceLock<Arc<LevelBank>>,
}

impl Shared {
    #[inline]
    fn slot(&self, k: usize) -> &SlotCell {
        &self.slots[k]
    }
}

/// Handle to the FX rack (cheap to clone). Created on the control thread; see the module docs.
#[derive(Clone)]
pub struct FxRack {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for FxRack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FxRack")
            .field(
                "types",
                &(0..FX_SLOTS)
                    .map(|k| self.current_type(k))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[inline]
fn switching(s: &SlotCell) -> bool {
    s.pending.load(Relaxed) != s.cur.load(Relaxed)
}

impl FxRack {
    /// The 8 slots at `fs` for engine blocks of `block` samples, each with every type it offers
    /// ([`Registry`]: real models and stubs). Allocates (control thread).
    pub fn new(fs: f64, block: usize) -> Self {
        Self::with_filter(fs, block, |_, _| true)
    }

    /// [`FxRack::new`] preallocating only the types `keep(slot 0..8, type)` accepts (tests and
    /// tools that need a light rack); a selected type without an instance passes dry / silence.
    /// Allocates (control thread).
    pub fn with_filter(fs: f64, block: usize, keep: impl Fn(usize, u16) -> bool) -> Self {
        let block = block.max(1);
        let fade_len = (XFADE_S * fs).round() as usize;
        let slots = (0..FX_SLOTS)
            .map(|k| {
                let n_types = TypeSpec::all().len();
                let mut stereo: Vec<Option<Box<dyn FxModel>>> = Vec::with_capacity(n_types);
                let mut halves: [Vec<Option<Box<dyn FxModel>>>; 2] =
                    [Vec::with_capacity(n_types), Vec::with_capacity(n_types)];
                let mut max_lat = 0usize;
                for spec in TypeSpec::all() {
                    let t = spec.number;
                    let allowed = spec.allowed_in(k + 1) && keep(k, t);
                    let topo = Registry::topology(t);
                    let st = (allowed && topo == Topology::Stereo)
                        .then(|| Registry::build_stereo(t, fs, block));
                    for h in &mut halves {
                        h.push(
                            (allowed && topo == Topology::Dual)
                                .then(|| Registry::build_half(t, fs, block)),
                        );
                    }
                    let lat = st.as_ref().map_or(0, |m| m.max_latency()).max(
                        halves
                            .iter()
                            .filter_map(|h| h.last().and_then(|m| m.as_ref()))
                            .map(|m| m.max_latency())
                            .max()
                            .unwrap_or(0),
                    );
                    max_lat = max_lat.max(lat);
                    stereo.push(st);
                }
                // X041b: the stereo instances of this slot share one arena (one runs at a time)
                let need = stereo.iter().flatten().map(|m| m.arena_len()).max();
                if let Some(n) = need.filter(|&n| n > 0) {
                    let arena = SlotArena::new(n);
                    for m in stereo.iter_mut().flatten() {
                        if m.arena_len() > 0 {
                            // SAFETY: only the slot's running type is ever processed or reset
                            // (swap_in after a complete fade-out), see fx/pool.rs.
                            unsafe { m.attach_arena(arena.clone()) };
                        }
                    }
                }
                let [h0, h1] = halves;
                let half = |models: Vec<Option<Box<dyn FxModel>>>| {
                    UnsafeCell::new(Half {
                        models: models.into(),
                        fade: Fade::new(fade_len),
                        dry: vec![0.0; block].into(),
                        inbuf: vec![0.0; block].into(),
                        outbuf: vec![0.0; block].into(),
                        send_pk: 0.0,
                        ret_pk: 0.0,
                    })
                };
                let mode = if k < FX_WITH_RETURNS {
                    SlotMode::Send
                } else {
                    SlotMode::Idle
                };
                SlotCell {
                    ctl: UnsafeCell::new(Ctl {
                        claims: [0; 2],
                        sel_type: NO_TYPE,
                        dirty_stereo: 0,
                        dirty_half: [0; 2],
                    }),
                    stereo: UnsafeCell::new(Stereo {
                        models: stereo.into(),
                        fade: Fade::new(fade_len),
                        other: vec![0.0; block].into(),
                    }),
                    half: [half(h0), half(h1)],
                    cur: AtomicU16::new(NO_TYPE),
                    pending: AtomicU16::new(NO_TYPE),
                    switch_age: AtomicU32::new(0),
                    claim_owner: [AtomicU16::new(NO_OWNER), AtomicU16::new(NO_OWNER)],
                    mode: AtomicU8::new(mode as u8),
                    path: [AtomicU8::new(0), AtomicU8::new(0)],
                    owner: [AtomicU16::new(NO_OWNER), AtomicU16::new(NO_OWNER)],
                    latency: AtomicU32::new(0),
                    max_latency: max_lat as u32,
                    rejected: AtomicU32::new(0),
                }
            })
            .collect();
        Self {
            shared: Arc::new(Shared {
                slots,
                block,
                bank: OnceLock::new(),
            }),
        }
    }

    /// Engine block size the rack was built for.
    pub fn block(&self) -> usize {
        self.shared.block
    }

    /// Feed the GEQ RTA sources into `bank`'s RTA ring from now on (once; control thread).
    pub fn attach_meters(&self, bank: Arc<LevelBank>) {
        let _ = self.shared.bank.set(bank);
    }

    /// The effect block of FX node `k` (`0..8`) for `topology::BlockFactory::fx_block`.
    pub fn fx_block(&self, k: usize) -> FxSlotBlock {
        assert!(k < FX_SLOTS, "FX slot {k}");
        FxSlotBlock {
            rack: self.clone(),
            k,
        }
    }

    /// The insert handle of strip `s` (`None` for strips without an insert point).
    pub fn insert(&self, s: StripRef) -> Option<FxInsert> {
        Some(FxInsert {
            rack: self.clone(),
            id: insert_id(s)?,
            stereo: s == StripRef::Main,
            claim: None,
        })
    }

    /// Running type of slot `k` (after the fade of a pending switch).
    pub fn current_type(&self, k: usize) -> Option<u16> {
        Some(self.shared.slot(k).cur.load(Relaxed)).filter(|&t| t != NO_TYPE)
    }

    /// Type selected for slot `k` (receiving parameters; may still be fading in).
    pub fn selected_type(&self, k: usize) -> Option<u16> {
        Some(self.shared.slot(k).pending.load(Relaxed)).filter(|&t| t != NO_TYPE)
    }

    /// True while slot `k` is fading between types.
    pub fn is_switching(&self, k: usize) -> bool {
        switching(self.shared.slot(k))
    }

    /// Mode of slot `k` (as planned for the current cycle).
    pub fn mode(&self, k: usize) -> SlotMode {
        match self.shared.slot(k).mode.load(Relaxed) {
            1 => SlotMode::Send,
            2 => SlotMode::Insert,
            _ => SlotMode::Idle,
        }
    }

    /// Path of half `h` of slot `k` (as planned for the current cycle).
    pub fn path(&self, k: usize, h: usize) -> Path {
        Path::from_u8(self.shared.slot(k).path[h].load(Relaxed))
    }

    /// The insert owning half `h` of slot `k` (`/-insert/fxNL|R`), by claims.
    pub fn owner(&self, k: usize, h: usize) -> Option<StripRef> {
        insert_strip(self.shared.slot(k).claim_owner[h].load(Relaxed))
    }

    /// Type selections rejected by slot `k` (types outside its list, unknown numbers).
    pub fn rejected(&self, k: usize) -> u32 {
        self.shared.slot(k).rejected.load(Relaxed)
    }

    /// Latency of the model running in slot `k` (samples).
    pub fn slot_latency(&self, k: usize) -> usize {
        self.shared.slot(k).latency.load(Relaxed) as usize
    }

    /// Latency bound of slot `k`: the largest `max_latency` of every instance it holds (the
    /// registry bound, [`Registry::slot_max_latency`]); a deferred insert adds one block.
    pub fn max_latency(&self, k: usize) -> usize {
        self.shared.slot(k).max_latency as usize
    }

    // ---- driver thread (between cycles) ---------------------------------------------------

    /// Select type `t` in slot `k` (driver thread; see the module docs). Types the slot does not
    /// offer are rejected.
    pub fn select(&self, k: usize, t: u16) {
        let s = self.shared.slot(k);
        // SAFETY: driver thread between cycles (no worker runs).
        let ctl = unsafe { &mut *s.ctl.get() };
        let Some(spec) = TypeSpec::by_number(t).filter(|sp| sp.allowed_in(k + 1)) else {
            s.rejected.fetch_add(1, Relaxed);
            return;
        };
        ctl.sel_type = t;
        let bit = 1u64 << t;
        match Registry::topology(t) {
            Topology::Stereo => {
                // SAFETY: as above.
                let st = unsafe { &mut *s.stereo.get() };
                if let Some(m) = st.models[t as usize].as_mut() {
                    m.load_defaults();
                }
                ctl.dirty_stereo |= bit;
            }
            Topology::Dual => {
                let map = Registry::half_map(t);
                // SAFETY: as above; the two half cells are distinct.
                let (a, b) = unsafe { (&mut *s.half[0].get(), &mut *s.half[1].get()) };
                if let (Some(a), Some(b)) =
                    (a.models[t as usize].as_mut(), b.models[t as usize].as_mut())
                {
                    map.load_defaults(spec, &mut **a, &mut **b);
                }
                ctl.dirty_half[0] |= bit;
                ctl.dirty_half[1] |= bit;
            }
        }
        if s.pending.swap(t, Relaxed) != t {
            s.switch_age.store(0, Relaxed);
        }
    }

    /// Stage position `pos` of the selected type of slot `k` (driver thread).
    pub fn set_target(&self, k: usize, pos: u16, v: f32) {
        let s = self.shared.slot(k);
        // SAFETY: driver thread between cycles.
        let ctl = unsafe { &mut *s.ctl.get() };
        let t = ctl.sel_type;
        if t == NO_TYPE {
            return;
        }
        let bit = 1u64 << t;
        match Registry::topology(t) {
            Topology::Stereo => {
                // SAFETY: as above.
                let st = unsafe { &mut *s.stereo.get() };
                if let Some(m) = st.models[t as usize].as_mut() {
                    m.set_param(pos, v);
                    ctl.dirty_stereo |= bit;
                }
            }
            Topology::Dual => {
                // SAFETY: as above; distinct cells.
                let (a, b) = unsafe { (&mut *s.half[0].get(), &mut *s.half[1].get()) };
                if let (Some(a), Some(b)) =
                    (a.models[t as usize].as_mut(), b.models[t as usize].as_mut())
                {
                    Registry::half_map(t).set(&mut **a, &mut **b, pos, v);
                    ctl.dirty_half[0] |= bit;
                    ctl.dirty_half[1] |= bit;
                }
            }
        }
    }

    /// Staged value of position `pos` of the selected type of slot `k` (driver thread / tests).
    pub fn target(&self, k: usize, pos: u16) -> Option<f32> {
        let s = self.shared.slot(k);
        // SAFETY: driver thread between cycles (reads only).
        unsafe {
            let t = (*s.ctl.get()).sel_type;
            if t == NO_TYPE {
                return None;
            }
            match Registry::topology(t) {
                Topology::Stereo => (*s.stereo.get()).models[t as usize].as_ref()?.param(pos),
                Topology::Dual => {
                    let a = (*s.half[0].get()).models[t as usize].as_deref()?;
                    let b = (*s.half[1].get()).models[t as usize].as_deref()?;
                    Registry::half_map(t).get(a, b, pos)
                }
            }
        }
    }

    /// Apply staged parameters of slot `k` (driver thread, once per cycle).
    pub fn commit(&self, k: usize) {
        let s = self.shared.slot(k);
        // SAFETY: driver thread between cycles.
        let ctl = unsafe { &mut *s.ctl.get() };
        let st = unsafe { &mut *s.stereo.get() };
        commit_models(&mut st.models, std::mem::take(&mut ctl.dirty_stereo));
        for h in 0..2 {
            // SAFETY: as above.
            let half = unsafe { &mut *s.half[h].get() };
            commit_models(&mut half.models, std::mem::take(&mut ctl.dirty_half[h]));
        }
        self.update_latency(k);
    }

    fn update_latency(&self, k: usize) {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        if t == NO_TYPE {
            s.latency.store(0, Relaxed);
            return;
        }
        // SAFETY: called on the driver thread or by the slot's service (level 0): the only
        // accessor in either phase.
        let lat = unsafe {
            match Registry::topology(t) {
                Topology::Stereo => (*s.stereo.get()).models[t as usize]
                    .as_ref()
                    .map_or(0, |m| m.latency()),
                Topology::Dual => (0..2)
                    .map(|h| {
                        (*s.half[h].get()).models[t as usize]
                            .as_ref()
                            .map_or(0, |m| m.latency())
                    })
                    .max()
                    .unwrap_or(0),
            }
        };
        s.latency.store(lat as u32, Relaxed);
    }

    /// Insert `id` claims half(s) `halves` of slot `k`, or releases (`None`). Driver thread.
    fn claim(&self, id: u16, old: Option<(usize, u8)>, new: Option<(usize, u8)>) {
        let bit = 1u64 << id;
        for (claim, set) in [(old, false), (new, true)] {
            let Some((k, mask)) = claim else { continue };
            let s = self.shared.slot(k);
            // SAFETY: driver thread between cycles.
            let ctl = unsafe { &mut *s.ctl.get() };
            for h in 0..2 {
                if mask & (1 << h) == 0 {
                    continue;
                }
                if set {
                    ctl.claims[h] |= bit;
                } else {
                    ctl.claims[h] &= !bit;
                }
                let c = ctl.claims[h];
                let owner = if c == 0 {
                    NO_OWNER
                } else {
                    c.trailing_zeros() as u16
                };
                s.claim_owner[h].store(owner, Relaxed);
            }
        }
    }

    /// Complete everything pending in slot `k` at once and settle its fades (tests, offline
    /// renders, scene start): the pending type is swapped in, the plan rebuilt, owned halves and
    /// the send path jump to fully wet. Driver thread between cycles.
    pub fn settle(&self, k: usize) {
        self.commit(k);
        let s = self.shared.slot(k);
        let p = s.pending.load(Relaxed);
        if p != s.cur.load(Relaxed) {
            self.swap_in(k, p);
        }
        self.replan(k, true);
        // SAFETY: driver thread between cycles.
        unsafe {
            (*s.stereo.get()).fade.jump(true);
            for h in 0..2 {
                let half = &mut *s.half[h].get();
                half.fade.jump(s.owner[h].load(Relaxed) != NO_OWNER);
            }
        }
    }

    /// [`FxRack::settle`] every slot.
    pub fn settle_all(&self) {
        (0..FX_SLOTS).for_each(|k| self.settle(k));
    }

    // ---- level 0: service --------------------------------------------------------------------

    /// Per-cycle service of slot `k` (see the module docs): run by FX node `4 + k % 4` at level 0
    /// ([`FxSlotBlock`]); standalone hosts call it (or [`FxRack::service_all`]) at the start of
    /// every cycle. RT-safe.
    pub fn service(&self, k: usize) {
        let s = self.shared.slot(k);
        let cur = s.cur.load(Relaxed);
        let pend = s.pending.load(Relaxed);
        let mut replan = false;
        if pend != cur {
            let age = s.switch_age.fetch_add(1, Relaxed);
            if self.faded_out(k) || age >= SWITCH_TIMEOUT_BLOCKS {
                self.swap_in(k, pend);
                replan = true;
            }
        }
        let owners = [0, 1].map(|h| s.claim_owner[h].load(Relaxed));
        if replan || owners != [0, 1].map(|h| s.owner[h].load(Relaxed)) {
            self.replan(k, replan);
        }
        if (0..2).any(|h| s.path[h].load(Relaxed) == Path::Deferred as u8) {
            self.run_deferred(k);
        }
    }

    /// [`FxRack::service`] every slot.
    pub fn service_all(&self) {
        (0..FX_SLOTS).for_each(|k| self.service(k));
    }

    /// Whether every path that ran slot `k` has faded to dry / silence.
    fn faded_out(&self, k: usize) -> bool {
        let s = self.shared.slot(k);
        // SAFETY: level 0 service of this slot (sole accessor) or driver thread.
        unsafe {
            match s.mode.load(Relaxed) {
                m if m == SlotMode::Send as u8 => (*s.stereo.get()).fade.value() == 0.0,
                m if m == SlotMode::Insert as u8 => (0..2).all(|h| {
                    s.path[h].load(Relaxed) == Path::None as u8
                        || (*s.half[h].get()).fade.value() == 0.0
                }),
                _ => true,
            }
        }
    }

    /// Make `t` the running type: clear its instance(s) (they fade in from a clean state).
    fn swap_in(&self, k: usize, t: u16) {
        let s = self.shared.slot(k);
        // SAFETY: level 0 service of this slot or driver thread (sole accessor).
        unsafe {
            if t != NO_TYPE {
                if let Some(m) = (*s.stereo.get()).models[t as usize].as_mut() {
                    m.reset();
                }
                for item in s.half.iter().take(2) {
                    let half = &mut *(*item).get();
                    if let Some(m) = half.models[t as usize].as_mut() {
                        m.reset();
                    }
                    half.inbuf.fill(0.0);
                    half.outbuf.fill(0.0);
                }
            }
        }
        s.cur.store(t, Relaxed);
        s.switch_age.store(0, Relaxed);
        self.update_latency(k);
    }

    /// Recompute mode / paths / owners from the claims and the running type.
    fn replan(&self, k: usize, force: bool) {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        let o = [0, 1].map(|h| s.claim_owner[h].load(Relaxed));
        let (mode, paths) = if o == [NO_OWNER; 2] {
            let m = if k < FX_WITH_RETURNS {
                SlotMode::Send
            } else {
                SlotMode::Idle
            };
            (m, [Path::None; 2])
        } else {
            let owned = |h: usize| o[h] != NO_OWNER;
            let p = if t == NO_TYPE {
                [Path::None; 2]
            } else {
                match Registry::topology(t) {
                    Topology::Dual => {
                        [0, 1].map(|h| if owned(h) { Path::Half } else { Path::None })
                    }
                    Topology::Stereo if owned(0) && owned(1) && o[0] != o[1] => [Path::Deferred; 2],
                    Topology::Stereo => {
                        [0, 1].map(|h| if owned(h) { Path::Stereo } else { Path::None })
                    }
                }
            };
            (SlotMode::Insert, p)
        };
        let old_mode = s.mode.swap(mode as u8, Relaxed);
        // SAFETY: level 0 service of this slot or driver thread (sole accessor).
        unsafe {
            if mode == SlotMode::Send && old_mode != SlotMode::Send as u8 {
                (*s.stereo.get()).fade.jump(false);
            }
            for h in 0..2 {
                let old_owner = s.owner[h].swap(o[h], Relaxed);
                let old_path = s.path[h].swap(paths[h] as u8, Relaxed);
                if force || old_owner != o[h] || old_path != paths[h] as u8 {
                    let half = &mut *s.half[h].get();
                    if old_owner != o[h] {
                        // a new owner fades in from dry
                        half.fade.jump(false);
                    }
                    half.inbuf.fill(0.0);
                    half.outbuf.fill(0.0);
                }
            }
        }
    }

    /// The deferred stereo model: last cycle's owner inputs -> outputs for this cycle.
    fn run_deferred(&self, k: usize) {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        // SAFETY: level 0 service of this slot: the sole accessor of its cells now.
        let (st, h0, h1) = unsafe {
            (
                &mut *s.stereo.get(),
                &mut *s.half[0].get(),
                &mut *s.half[1].get(),
            )
        };
        let n = self.shared.block;
        h0.outbuf[..n].copy_from_slice(&h0.inbuf[..n]);
        h1.outbuf[..n].copy_from_slice(&h1.inbuf[..n]);
        h0.inbuf.fill(0.0);
        h1.inbuf.fill(0.0);
        let rta = self.rta(k);
        rta_push(rta, false, &h0.outbuf[..n], &h1.outbuf[..n]);
        if let Some(m) = st.models.get_mut(t as usize).and_then(|m| m.as_mut()) {
            m.process(&mut h0.outbuf[..n], &mut h1.outbuf[..n]);
        }
        rta_push(rta, true, &h0.outbuf[..n], &h1.outbuf[..n]);
    }

    // ---- levels 1-4: processing ------------------------------------------------------------

    /// The GEQ RTA selection for slot `k`, if one is active: `(post, side)`.
    #[inline]
    fn rta(&self, k: usize) -> Option<(&x32_engine::rta::RtaFeed, bool, Option<usize>)> {
        let bank = self.shared.bank.get()?;
        let feed = bank.rta();
        let sel = feed.active()?;
        let (slot, side) = sel.geq()?;
        (slot == k).then_some((feed, sel.post(), side))
    }

    /// Send effect: run slot `k` (`0..4`) on its source block in place (FX node, level 4).
    fn process_send(&self, k: usize, l: &mut [f32], r: &mut [f32]) {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        if s.mode.load(Relaxed) != SlotMode::Send as u8 || t == NO_TYPE {
            l.fill(0.0);
            r.fill(0.0);
            return;
        }
        // SAFETY: send mode: the FX node is the sole accessor of every cell of this slot at its
        // level (no insert owns a half).
        let st = unsafe { &mut *s.stereo.get() };
        st.fade.set(!switching(s));
        if st.fade.idle() {
            l.fill(0.0);
            r.fill(0.0);
            return;
        }
        let rta = self.rta(k);
        rta_push(rta, false, l, r);
        match Registry::topology(t) {
            Topology::Stereo => {
                if let Some(m) = st.models[t as usize].as_mut() {
                    m.process(l, r);
                }
            }
            Topology::Dual => {
                for (h, x) in [(0, &mut *l), (1, &mut *r)] {
                    // SAFETY: as above.
                    let half = unsafe { &mut *s.half[h].get() };
                    if let Some(m) = half.models[t as usize].as_mut() {
                        m.process_mono(x);
                    }
                }
            }
        }
        if !st.fade.full() {
            let mut f = st.fade;
            st.fade.gate(l);
            f.gate(r);
        }
        rta_push(rta, true, l, r);
    }

    /// Insert `id` with switch `on` running half `h` of slot `k` on `audio` (owner strip, levels
    /// 1-4). `stereo`: the strip is the main LR (owns both halves).
    fn process_insert(
        &self,
        id: u16,
        stereo: bool,
        on: bool,
        k: usize,
        h: usize,
        audio: &mut StripAudio<'_>,
    ) {
        let s = self.shared.slot(k);
        if s.mode.load(Relaxed) != SlotMode::Insert as u8 {
            return;
        }
        let target = on && !switching(s);
        let t = s.cur.load(Relaxed);
        if stereo {
            let (l, r) = audio.split();
            let Some(r) = r else { return };
            let mine = [0, 1].map(|h| s.owner[h].load(Relaxed) == id);
            match (Path::from_u8(s.path[0].load(Relaxed)), mine) {
                (Path::Stereo, [true, true]) => self.run_stereo(k, t, target, Some(l), Some(r)),
                (Path::Half, _) => {
                    let rta = self.rta(k);
                    let both = rta.is_some_and(|(_, _, side)| side.is_none());
                    if both {
                        rta_push(rta, false, l, r);
                    }
                    for (h, x) in [(0, &mut *l), (1, &mut *r)] {
                        if mine[h] {
                            self.run_half(k, h, t, target, x, !both);
                        }
                    }
                    if both {
                        rta_push(rta, true, l, r);
                    }
                }
                _ => {}
            }
            return;
        }
        if s.owner[h].load(Relaxed) != id {
            return;
        }
        let x = audio.channel(0);
        match Path::from_u8(s.path[h].load(Relaxed)) {
            Path::Half => self.run_half(k, h, t, target, x, true),
            Path::Stereo if h == 0 => self.run_stereo(k, t, target, Some(x), None),
            Path::Stereo => self.run_stereo(k, t, target, None, Some(x)),
            Path::Deferred => self.run_deferred_half(k, h, target, x),
            Path::None => {}
        }
    }

    /// A dual half inline (its owner holds the half cell).
    fn run_half(&self, k: usize, h: usize, t: u16, target: bool, x: &mut [f32], rta_ok: bool) {
        let s = self.shared.slot(k);
        // SAFETY: the planned owner of half `h` is the sole accessor of this cell this cycle.
        let half = unsafe { &mut *s.half[h].get() };
        half.fade.set(target);
        if target {
            half.send_pk = half.send_pk.max(abs_max(x));
        }
        if half.fade.idle() {
            return;
        }
        let Some(m) = half.models.get_mut(t as usize).and_then(|m| m.as_mut()) else {
            return;
        };
        let rta = if rta_ok {
            self.rta(k).filter(|r| r.2 == Some(h))
        } else {
            None
        };
        rta_push_mono(rta, false, x);
        if half.fade.full() {
            m.process_mono(x);
        } else {
            let n = x.len().min(half.dry.len());
            let (x, dry) = (&mut x[..n], &mut half.dry[..n]);
            dry.copy_from_slice(x);
            m.process_mono(x);
            half.fade.mix(dry, x);
        }
        rta_push_mono(rta, true, x);
        half.ret_pk = half.ret_pk.max(abs_max(x));
    }

    /// A stereo type inline: both channels (main LR) or one (a mono owner; the other side gets
    /// silence and its output is dropped).
    fn run_stereo(
        &self,
        k: usize,
        t: u16,
        target: bool,
        l: Option<&mut [f32]>,
        r: Option<&mut [f32]>,
    ) {
        let s = self.shared.slot(k);
        // SAFETY: the planned stereo owner is the sole accessor of the stereo cell and of the
        // half cells it owns this cycle (one owner for every claimed half on this path).
        let st = unsafe { &mut *s.stereo.get() };
        let (h0, h1) = unsafe { (&mut *s.half[0].get(), &mut *s.half[1].get()) };
        let mut any = false;
        for (half, x) in [(&mut *h0, l.as_deref()), (&mut *h1, r.as_deref())] {
            if let Some(x) = x {
                half.fade.set(target);
                if target {
                    half.send_pk = half.send_pk.max(abs_max(x));
                }
                any |= !half.fade.idle();
            }
        }
        let Some(m) = st.models.get_mut(t as usize).and_then(|m| m.as_mut()) else {
            return;
        };
        if !any {
            return;
        }
        let n = l
            .as_deref()
            .or(r.as_deref())
            .map_or(0, |x| x.len())
            .min(st.other.len());
        let rta = self.rta(k);
        let (l, r) = match (l, r) {
            (Some(l), Some(r)) => (l, r),
            (Some(l), None) => {
                st.other[..n].fill(0.0);
                (l, &mut st.other[..n])
            }
            (None, Some(r)) => {
                st.other[..n].fill(0.0);
                (&mut st.other[..n], r)
            }
            (None, None) => return,
        };
        let (l, r) = (&mut l[..n], &mut r[..n]);
        h0.dry[..n].copy_from_slice(l);
        h1.dry[..n].copy_from_slice(r);
        rta_push(rta, false, l, r);
        m.process(l, r);
        rta_push(rta, true, l, r);
        for (half, x) in [(h0, l), (h1, r)] {
            if !half.fade.full() {
                half.fade.mix(&half.dry[..n], x);
            }
            half.ret_pk = half.ret_pk.max(abs_max(x));
        }
    }

    /// A stereo type over two owners: feed this half, receive last cycle's output.
    fn run_deferred_half(&self, k: usize, h: usize, target: bool, x: &mut [f32]) {
        let s = self.shared.slot(k);
        // SAFETY: the planned owner of half `h` is the sole accessor of this cell at levels 1-4
        // (the service runs the model at level 0).
        let half = unsafe { &mut *s.half[h].get() };
        let n = x.len().min(half.inbuf.len());
        half.fade.set(target);
        if target {
            half.inbuf[..n].copy_from_slice(&x[..n]);
            half.send_pk = half.send_pk.max(abs_max(x));
        }
        if half.fade.idle() {
            return;
        }
        if half.fade.full() {
            x[..n].copy_from_slice(&half.outbuf[..n]);
        } else {
            half.dry[..n].copy_from_slice(&x[..n]);
            x[..n].copy_from_slice(&half.outbuf[..n]);
            half.fade.mix(&half.dry[..n], &mut x[..n]);
        }
        half.ret_pk = half.ret_pk.max(abs_max(x));
    }

    /// Insert latency of an owner of half `h` of slot `k` (model, + one block if deferred).
    fn insert_latency(&self, id: u16, k: usize, h: usize) -> usize {
        let s = self.shared.slot(k);
        if s.owner[h].load(Relaxed) != id {
            return 0;
        }
        let lat = s.latency.load(Relaxed) as usize;
        match Path::from_u8(s.path[h].load(Relaxed)) {
            Path::None => 0,
            Path::Deferred => lat + self.shared.block,
            _ => lat,
        }
    }

    /// Latency the insert of strip `s` adds (its owned halves: model, + one block if deferred).
    pub fn strip_latency(&self, s: StripRef) -> usize {
        let Some(id) = insert_id(s) else { return 0 };
        (0..FX_SLOTS)
            .flat_map(|k| (0..2).map(move |h| (k, h)))
            .map(|(k, h)| self.insert_latency(id, k, h))
            .max()
            .unwrap_or(0)
    }

    // ---- telemetry (driver thread) -----------------------------------------------------------

    fn active(&self, k: usize) -> bool {
        let s = self.shared.slot(k);
        s.cur.load(Relaxed) != NO_TYPE
            && match s.mode.load(Relaxed) {
                m if m == SlotMode::Send as u8 => true,
                m if m == SlotMode::Insert as u8 => {
                    (0..2).any(|h| s.path[h].load(Relaxed) != Path::None as u8)
                }
                _ => false,
            }
    }

    /// Gain reduction of the running model per side (dB, >= 0).
    pub fn gain_reduction_db(&self, k: usize) -> [f32; 2] {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        if t == NO_TYPE {
            return [0.0; 2];
        }
        // SAFETY: driver thread between cycles (reads).
        unsafe {
            match Registry::topology(t) {
                Topology::Stereo => {
                    let g = (*s.stereo.get()).models[t as usize]
                        .as_ref()
                        .map_or(0.0, |m| m.gain_reduction_db());
                    [g, g]
                }
                Topology::Dual => [0, 1].map(|h| {
                    (*s.half[h].get()).models[t as usize]
                        .as_ref()
                        .map_or(0.0, |m| m.gain_reduction_db())
                }),
            }
        }
    }

    fn telemetry(&self, k: usize, block: u8, out: &mut TelemetryWriter<'_>) {
        if self.active(k) {
            let [a, b] = self.gain_reduction_db(k);
            out.push(block, telemetry_kind::GAIN_REDUCTION_DB, a.max(b));
        }
    }

    fn fx_meters(&self, k: usize, words: &FxMeterWords<'_>) {
        let s = self.shared.slot(k);
        let t = s.cur.load(Relaxed);
        if self.active(k) {
            let mut w = [0.0f32; METER_WORDS];
            // SAFETY: driver thread between cycles (reads).
            let n = unsafe {
                match Registry::topology(t) {
                    Topology::Stereo => (*s.stereo.get()).models[t as usize]
                        .as_ref()
                        .map_or(0, |m| m.meter_words(&mut w)),
                    Topology::Dual => {
                        match (
                            (*s.half[0].get()).models[t as usize].as_deref(),
                            (*s.half[1].get()).models[t as usize].as_deref(),
                        ) {
                            (Some(a), Some(b)) => dual_meter_words(a, b, &mut w),
                            _ => 0,
                        }
                    }
                }
            };
            if n == 0 {
                let [a, b] = self.gain_reduction_db(k);
                words.m10(0, FxMeterWords::gr_db(a));
                words.m10(1, FxMeterWords::gr_db(b));
            } else {
                for (i, &v) in w[..n].iter().enumerate() {
                    if i < FX10_WORDS {
                        words.m10(i, v);
                    } else {
                        words.m14(i - FX10_WORDS, v);
                    }
                }
            }
        }
        if s.mode.load(Relaxed) == SlotMode::Insert as u8 {
            // SAFETY: driver thread between cycles.
            let [a, b] = unsafe { [&mut *s.half[0].get(), &mut *s.half[1].get()] };
            words.send(
                std::mem::take(&mut a.send_pk),
                std::mem::take(&mut b.send_pk),
            );
            words.ret(std::mem::take(&mut a.ret_pk), std::mem::take(&mut b.ret_pk));
        }
    }
}

fn commit_models(models: &mut Models, mut dirty: u64) {
    while dirty != 0 {
        let t = dirty.trailing_zeros() as usize;
        dirty &= dirty - 1;
        if let Some(m) = models.get_mut(t).and_then(|m| m.as_mut()) {
            m.commit();
        }
    }
}

type Rta<'a> = Option<(&'a x32_engine::rta::RtaFeed, bool, Option<usize>)>;

/// Push `(l, r)` if the active GEQ selection is at `post` (side or stereo).
#[inline]
fn rta_push(rta: Rta<'_>, post: bool, l: &[f32], r: &[f32]) {
    match rta {
        Some((f, p, None)) if p == post => f.push_stereo(l, r),
        Some((f, p, Some(0))) if p == post => f.push_mono(l),
        Some((f, p, Some(_))) if p == post => f.push_mono(r),
        _ => {}
    }
}

#[inline]
fn rta_push_mono(rta: Rta<'_>, post: bool, x: &[f32]) {
    if let Some((f, p, _)) = rta {
        if p == post {
            f.push_mono(x);
        }
    }
}

// ---- engine-facing handles -------------------------------------------------------------------

/// The effect block of one FX node (`BlockFactory::fx_block`): send-mode processing for FX 1-4,
/// the level-0 service for FX 5-8 (slots `k` and `k - 4`), parameters, telemetry and meters.
pub struct FxSlotBlock {
    rack: FxRack,
    k: usize,
}

impl FxSlotBlock {
    /// The rack.
    pub fn rack(&self) -> &FxRack {
        &self.rack
    }
}

impl StripBlock for FxSlotBlock {
    fn process(&mut self, _ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        if self.k >= FX_WITH_RETURNS {
            // level 0 (insert-only node without inputs): service, then silence
            self.rack.service(self.k - FX_WITH_RETURNS);
            self.rack.service(self.k);
            for c in 0..audio.channels() {
                audio.channel(c).fill(0.0);
            }
            return;
        }
        match audio.split() {
            (l, Some(r)) => self.rack.process_send(self.k, l, r),
            (l, None) => l.fill(0.0),
        }
    }

    fn set_param(&mut self, param: u16, value: f32) {
        if param >= TARGET_BASE {
            self.rack.set_target(self.k, param - TARGET_BASE, value);
        }
    }

    fn set_model(&mut self, model: u16) {
        self.rack.select(self.k, model);
    }

    fn commit(&mut self) {
        self.rack.commit(self.k);
    }

    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        self.rack.telemetry(self.k, block, out);
    }

    fn fx_meters(&mut self, words: &FxMeterWords<'_>) {
        self.rack.fx_meters(self.k, words);
    }

    fn latency(&self) -> usize {
        self.rack.slot_latency(self.k)
    }

    fn reset(&mut self) {
        self.rack.settle(self.k);
    }
}

/// A strip's insert handle (`assembly::InsertRack`): claims the selected half on configure and
/// runs it when it owns it.
pub struct FxInsert {
    rack: FxRack,
    id: u16,
    stereo: bool,
    /// Claimed `(slot, half mask)`.
    claim: Option<(usize, u8)>,
}

impl FxInsert {
    /// The insert id of the strip.
    pub fn id(&self) -> u16 {
        self.id
    }

    fn half_of(&self, sel: u16) -> Option<(usize, usize)> {
        decode_sel(sel)
    }
}

impl InsertRack for FxInsert {
    fn process(&mut self, sel: u16, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        self.process_insert(true, sel, ctx, audio);
    }

    fn configure(&mut self, _on: bool, sel: u16) {
        let new = self
            .half_of(sel)
            .map(|(k, h)| (k, if self.stereo { 0b11 } else { 1 << h }));
        if new != self.claim {
            self.rack.claim(self.id, self.claim, new);
            self.claim = new;
        }
    }

    fn process_insert(
        &mut self,
        on: bool,
        sel: u16,
        _ctx: &ProcessCtx,
        audio: &mut StripAudio<'_>,
    ) {
        if let Some((k, h)) = self.half_of(sel) {
            if self.claim.is_some_and(|(c, _)| c == k) {
                self.rack
                    .process_insert(self.id, self.stereo, on, k, h, audio);
            }
        }
    }

    fn latency(&self) -> usize {
        match self.claim {
            Some((k, mask)) => (0..2)
                .filter(|h| mask & (1 << h) != 0)
                .map(|h| self.rack.insert_latency(self.id, k, h))
                .max()
                .unwrap_or(0),
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_sel() {
        assert_eq!(insert_id(StripRef::Ch(0)), Some(0));
        assert_eq!(insert_id(StripRef::Mtx(5)), Some(55));
        assert_eq!(insert_id(StripRef::AuxIn(0)), None);
        for id in 0..INSERT_IDS as u16 {
            assert_eq!(insert_id(insert_strip(id).unwrap()), Some(id));
        }
        assert_eq!(decode_sel(0), None);
        assert_eq!(decode_sel(1), Some((0, 0)));
        assert_eq!(decode_sel(16), Some((7, 1)));
        assert_eq!(decode_sel(17), None, "AUX1");
    }
}
