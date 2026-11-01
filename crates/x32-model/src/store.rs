//! The live parameter store: one atomic step per parameter, a string table, the FX-type
//! dependent `/fx/N/par` definitions, change notification to the RT engine and protocol hooks,
//! and `.scn`/`/node` line formatting and parsing.
//!
//! Adapted from wing-simulator wing-model `store.rs` @ 957b406: the WING's per-node active
//! descriptor and model instances reduce to the 8 FX slots (`/fx/N/type` selects the
//! definitions of `/fx/N/par/01..64`); values are X32 int steps; no hashes.

use std::fmt::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::*};
use std::sync::{Arc, Mutex};

use crate::line::{unquote, Tokens};
use crate::queue::BoundedQueue;
use crate::schema::{Addr, NodeId, ParamId, Schema, FX_PARAMS, FX_SLOTS};
use crate::value::{FieldDef, Kind, SetError, Value};

/// Who caused a change (lets protocol servers avoid echoing a set back to its sender).
pub type Origin = u32;
/// Changes made by the simulator itself (defaults, FX type switches without a client origin).
pub const ORIGIN_LOCAL: Origin = 0;

/// A parameter change notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub param: u16,
    /// Active definition index at notification time (`Schema::def_at`).
    pub def: u16,
    /// New raw step (strings: change generation).
    pub raw: i32,
    pub origin: Origin,
}

impl Change {
    pub fn param_id(&self) -> ParamId {
        ParamId(self.param)
    }
}

/// Protocol broadcast hook, called synchronously on the setting thread after every change.
pub type Hook = Box<dyn Fn(&Change) + Send + Sync>;

/// Why a line could not be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineError {
    /// No tokens.
    Empty,
    /// The path is neither a node nor a parameter.
    UnknownAddress,
    /// More values than the node has fields.
    TooManyValues,
    /// Value number `field` (0-based) was rejected; earlier values were applied.
    Value { field: usize, err: SetError },
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LineError::Empty => f.write_str("empty line"),
            LineError::UnknownAddress => f.write_str("unknown address"),
            LineError::TooManyValues => f.write_str("too many values"),
            LineError::Value { field, err } => write!(f, "value {}: {err}", field + 1),
        }
    }
}

impl std::error::Error for LineError {}

struct StrSlot {
    buf: Box<[u8]>,
    len: usize,
}

struct Shared {
    values: Box<[AtomicI32]>,
    dirty: Box<[AtomicBool]>,
    queue: BoundedQueue<u16>,
}

/// Flat, [`ParamId`]-addressed parameter store for the whole X32 tree.
///
/// `get*`, `lookup` and formatting are wait-free and allocation-free; numeric `set*` are
/// allocation-free (sets on `/fx/N/type` and `/fx/N/par` take a short mutex that serialises FX
/// type switches; strings use a per-string mutex). Share it with `Arc<ParamStore>`.
pub struct ParamStore {
    schema: &'static Schema,
    shared: Arc<Shared>,
    str_index: Box<[u16]>,
    strings: Box<[Mutex<StrSlot>]>,
    hooks: Vec<Hook>,
    rt_taken: AtomicBool,
    fx_lock: Mutex<()>,
}

/// The single RT-side consumer of the change queue. Changes to the same parameter coalesce
/// (each parameter is queued at most once, so the queue never overflows); `pop` returns the
/// latest value.
pub struct RtConsumer {
    shared: Arc<Shared>,
    schema: &'static Schema,
}

impl RtConsumer {
    /// Next changed parameter with its current value. Lock-free, allocation-free.
    #[inline]
    pub fn pop(&mut self) -> Option<Change> {
        let id = self.shared.queue.pop()?;
        self.shared.dirty[id as usize].store(false, SeqCst);
        let raw = self.shared.values[id as usize].load(SeqCst);
        let def = def_index(self.schema, &self.shared.values, ParamId(id));
        Some(Change {
            param: id,
            def,
            raw,
            origin: ORIGIN_LOCAL,
        })
    }
}

fn def_index(s: &Schema, values: &[AtomicI32], id: ParamId) -> u16 {
    let r = s.param(id);
    if r.fx_slot == 0 {
        return r.def;
    }
    let slot = r.fx_slot as usize;
    let ti = values[s.fx_type_param(slot).index()].load(Acquire);
    s.fx_param_def_index(s.fx_type(slot, ti), r.field as usize)
}

impl Default for ParamStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamStore {
    /// A store at the initial state: every parameter at step 0 (clamped into range), strings
    /// empty, each FX slot at type index 0 with that type's defaults. Real power-on defaults are
    /// X016; load an init scene on top.
    pub fn new() -> Self {
        let schema = Schema::get();
        let n = schema.param_count();
        let values: Box<[AtomicI32]> = (0..n)
            .map(|i| AtomicI32::new(schema.static_def(ParamId(i as u16)).initial_raw()))
            .collect();
        let dirty: Box<[AtomicBool]> = (0..n).map(|_| AtomicBool::new(false)).collect();
        let mut str_index = vec![u16::MAX; n].into_boxed_slice();
        let mut strings = Vec::new();
        for (i, slot) in str_index.iter_mut().enumerate() {
            if let Kind::Str { maxlen } = schema.static_def(ParamId(i as u16)).kind {
                *slot = strings.len() as u16;
                strings.push(Mutex::new(StrSlot {
                    buf: vec![0u8; (maxlen as usize).max(1)].into_boxed_slice(),
                    len: 0,
                }));
            }
        }
        let st = ParamStore {
            schema,
            shared: Arc::new(Shared {
                values,
                dirty,
                queue: BoundedQueue::new(n),
            }),
            str_index,
            strings: strings.into_boxed_slice(),
            hooks: Vec::new(),
            rt_taken: AtomicBool::new(false),
            fx_lock: Mutex::new(()),
        };
        // initial FX defaults: stored silently (nothing is queued for the RT side yet)
        let s = schema;
        for slot in 1..=FX_SLOTS {
            let t = s.fx_type_number(slot, st.get_raw(s.fx_type_param(slot)));
            for (k, id) in s.params_of(s.fx_par_node(slot)).enumerate() {
                let raw = t.map_or(0, |t| s.fx_default(t, k));
                st.shared.values[id.index()].store(raw, Relaxed);
            }
        }
        st
    }

    pub fn schema(&self) -> &'static Schema {
        self.schema
    }

    /// Register a broadcast hook (before sharing the store).
    pub fn add_hook(&mut self, hook: Hook) {
        self.hooks.push(hook);
    }

    /// Take the RT consumer (only once).
    pub fn take_rt_consumer(&self) -> Option<RtConsumer> {
        (!self.rt_taken.swap(true, AcqRel)).then(|| RtConsumer {
            shared: self.shared.clone(),
            schema: self.schema,
        })
    }

    /// Node or parameter by exact OSC path. O(1), allocation-free.
    #[inline]
    pub fn lookup(&self, path: &str) -> Option<Addr> {
        self.schema.lookup(path)
    }

    // ---- metadata -----------------------------------------------------------------------

    /// Active definition index (FX parameters follow their slot's `/fx/N/type`).
    #[inline]
    pub fn def_index(&self, id: ParamId) -> u16 {
        def_index(self.schema, &self.shared.values, id)
    }

    /// Active definition.
    #[inline]
    pub fn def(&self, id: ParamId) -> &'static FieldDef {
        self.schema.def_at(self.def_index(id))
    }

    /// Display name: the FX parameter name for active `/fx/N/par/NN`, else the field name.
    pub fn display_name(&self, id: ParamId) -> &'static str {
        let r = self.schema.param(id);
        if r.fx_slot != 0 {
            if let Some(p) = self
                .fx_type(r.fx_slot as usize)
                .and_then(|t| t.params.get(r.field as usize))
            {
                return p.name;
            }
        }
        self.schema.field_name(id)
    }

    /// Active FX type of slot `1..=8`.
    pub fn fx_type(&self, slot: usize) -> Option<&'static crate::schema::FxType> {
        let ti = self.get_raw(self.schema.fx_type_param(slot));
        self.schema.fx_type(slot, ti)
    }

    // ---- get ----------------------------------------------------------------------------

    /// Raw step (enum index, int, bitset bits, float step; strings: change generation).
    #[inline]
    pub fn get_raw(&self, id: ParamId) -> i32 {
        self.shared.values[id.index()].load(Acquire)
    }

    /// Typed value.
    #[inline]
    pub fn get(&self, id: ParamId) -> Option<Value> {
        self.def(id).decode(self.get_raw(id))
    }

    /// OSC float (`step/(steps-1)` for floats; ints/enums as their value).
    pub fn get_osc_float(&self, id: ParamId) -> f32 {
        self.def(id).osc_float(self.get_raw(id))
    }

    /// Call `f` with the text of a string parameter.
    pub fn with_str<R>(&self, id: ParamId, f: impl FnOnce(&str) -> R) -> Option<R> {
        let k = self.str_index[id.index()];
        if k == u16::MAX {
            return None;
        }
        let g = self.strings[k as usize]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Some(f(std::str::from_utf8(&g.buf[..g.len]).unwrap_or("")))
    }

    /// `.scn`/`/node` text of one value (strings double-quoted).
    pub fn format_value<W: Write>(&self, id: ParamId, w: &mut W) -> fmt::Result {
        if self.str_index[id.index()] != u16::MAX {
            w.write_char('"')?;
            self.with_str(id, |s| w.write_str(s)).unwrap_or(Ok(()))?;
            return w.write_char('"');
        }
        self.def(id).format(self.get_raw(id), w)
    }

    /// A node line as X32-Edit writes it: `<path> <value> <value> ...` (single spaces; values
    /// carry their own padding).
    pub fn format_node_line<W: Write>(&self, node: NodeId, w: &mut W) -> fmt::Result {
        w.write_str(self.schema.path(node))?;
        for p in self.schema.params_of(node) {
            w.write_char(' ')?;
            self.format_value(p, w)?;
        }
        Ok(())
    }

    /// A single-parameter line (`/-stat/selidx Ch19`).
    pub fn format_param_line<W: Write>(&self, id: ParamId, w: &mut W) -> fmt::Result {
        self.schema.write_param_path(id, w)?;
        w.write_char(' ')?;
        self.format_value(id, w)
    }

    // ---- set ----------------------------------------------------------------------------

    fn is_fx_related(&self, id: ParamId) -> Option<usize> {
        let r = self.schema.param(id);
        if r.fx_slot != 0 {
            return Some(0);
        }
        (1..=FX_SLOTS).find(|&s| self.schema.fx_type_param(s) == id)
    }

    fn set_with(
        &self,
        id: ParamId,
        origin: Origin,
        enc: impl FnOnce(&FieldDef) -> Result<i32, SetError>,
    ) -> Result<bool, SetError> {
        let fx = self.is_fx_related(id);
        // serialise against FX type switches so the value is stepped for its definition
        let _g = fx.map(|_| self.fx_lock.lock().unwrap_or_else(|e| e.into_inner()));
        let d = self.def(id);
        match d.kind {
            Kind::Str { .. } => return Err(SetError::TypeMismatch),
            Kind::Unused => return Err(SetError::Inactive),
            Kind::FxPar => return Err(SetError::NotParam),
            _ => {}
        }
        let raw = d.clamp(enc(d)?);
        let changed = self.store_raw(id, raw, origin);
        if changed {
            if let Some(slot @ 1..) = fx {
                self.load_fx_defaults(slot, origin, true);
            }
        }
        Ok(changed)
    }

    /// Set a typed value (clamped; floats quantised to the nearest step). Returns whether the
    /// stored value changed. A changed `/fx/N/type` loads the new type's parameter defaults.
    pub fn set(&self, id: ParamId, v: Value, origin: Origin) -> Result<bool, SetError> {
        self.set_with(id, origin, |d| d.encode(v))
    }

    /// Set a raw step (clamped into range).
    pub fn set_raw(&self, id: ParamId, raw: i32, origin: Origin) -> Result<bool, SetError> {
        self.set_with(id, origin, |_| Ok(raw))
    }

    /// Set from an OSC `,f` argument (floats: nearest step; ints/enums: rounded value).
    pub fn set_osc_float(&self, id: ParamId, f: f32, origin: Origin) -> Result<bool, SetError> {
        self.set_with(id, origin, |d| Ok(d.raw_from_osc_float(f)))
    }

    /// Set from an OSC `,i` argument (ints, enums, bitsets; floats take it as a step).
    pub fn set_osc_int(&self, id: ParamId, i: i32, origin: Origin) -> Result<bool, SetError> {
        self.set_with(id, origin, |_| Ok(i))
    }

    /// Set from a `.scn` token (`-oo`, `4k52`, `ON`, `%0101`, `"Kick"`).
    pub fn set_token(&self, id: ParamId, token: &str, origin: Origin) -> Result<bool, SetError> {
        if self.str_index[id.index()] != u16::MAX {
            return self.set_str(id, unquote(token.trim()), origin);
        }
        self.set_with(id, origin, |d| d.parse(token))
    }

    /// Set a string parameter (truncated to `maxlen` bytes on a char boundary).
    pub fn set_str(&self, id: ParamId, text: &str, origin: Origin) -> Result<bool, SetError> {
        let k = self.str_index[id.index()];
        if k == u16::MAX {
            return Err(SetError::TypeMismatch);
        }
        let changed = {
            let mut g = self.strings[k as usize]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut n = text.len().min(g.buf.len());
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            let b = &text.as_bytes()[..n];
            if &g.buf[..g.len] == b {
                false
            } else {
                g.buf[..n].copy_from_slice(b);
                g.len = n;
                true
            }
        };
        if changed {
            let gen = self.shared.values[id.index()]
                .fetch_add(1, SeqCst)
                .wrapping_add(1);
            self.notify(id, gen, origin);
        }
        Ok(changed)
    }

    /// Apply a `.scn`/`/node` line: `<node path> <values...>` assigns values to the node's
    /// fields in order (fewer values than fields leave the rest unchanged, as X32-Edit's
    /// `updateFromStringPos`), `<param path> <value>` sets one parameter. Unused FX parameter
    /// values are accepted and ignored. Returns the number of values applied. Stops at the
    /// first bad value. Allocation-free.
    pub fn apply_line(&self, line: &str, origin: Origin) -> Result<usize, LineError> {
        let mut toks = Tokens::new(line);
        let path = toks.next().ok_or(LineError::Empty)?;
        match self.lookup(path).ok_or(LineError::UnknownAddress)? {
            Addr::Param(p) => {
                let Some(tok) = toks.next() else {
                    return Ok(0);
                };
                if toks.next().is_some() {
                    return Err(LineError::TooManyValues);
                }
                self.apply_token(p, tok, origin)
                    .map_err(|err| LineError::Value { field: 0, err })?;
                Ok(1)
            }
            Addr::Node(n) => {
                let node = self.schema.node(n);
                let mut k = 0;
                for tok in toks {
                    if k >= node.param_count as usize {
                        return Err(LineError::TooManyValues);
                    }
                    let p = ParamId(node.first_param + k as u16);
                    self.apply_token(p, tok, origin)
                        .map_err(|err| LineError::Value { field: k, err })?;
                    k += 1;
                }
                Ok(k)
            }
        }
    }

    fn apply_token(&self, p: ParamId, tok: &str, origin: Origin) -> Result<(), SetError> {
        match self.set_token(p, tok, origin) {
            Ok(_) => Ok(()),
            Err(SetError::Inactive) => self.def(p).parse(tok).map(|_| ()),
            Err(e) => Err(e),
        }
    }

    // ---- internals ----------------------------------------------------------------------

    /// Store a raw value and notify on change.
    fn store_raw(&self, id: ParamId, raw: i32, origin: Origin) -> bool {
        let old = self.shared.values[id.index()].swap(raw, SeqCst);
        if old != raw {
            self.notify(id, raw, origin);
            true
        } else {
            false
        }
    }

    fn notify(&self, id: ParamId, raw: i32, origin: Origin) {
        let sh = &*self.shared;
        if !sh.dirty[id.index()].swap(true, SeqCst) {
            // capacity >= param count and each id is queued at most once: cannot fail
            let _ = sh.queue.push(id.0);
        }
        if !self.hooks.is_empty() {
            let c = Change {
                param: id.0,
                def: self.def_index(id),
                raw,
                origin,
            };
            for h in &self.hooks {
                h(&c);
            }
        }
    }

    /// Load the active type's parameter defaults into `/fx/<slot>/par` (unused slots 0).
    /// With `notify_all`, parameters whose raw value is unchanged are still notified (their
    /// meaning changed with the type). Caller holds `fx_lock` when called from a set.
    fn load_fx_defaults(&self, slot: usize, origin: Origin, notify_all: bool) {
        let s = self.schema;
        let ti = self.get_raw(s.fx_type_param(slot));
        let t = s.fx_type_number(slot, ti);
        let node = s.node(s.fx_par_node(slot));
        for k in 0..FX_PARAMS {
            let id = ParamId(node.first_param + k as u16);
            let raw = t.map_or(0, |t| s.fx_default(t, k));
            if !self.store_raw(id, raw, origin) && notify_all {
                self.notify(id, raw, origin);
            }
        }
    }

    /// Reset every parameter to the initial state of [`ParamStore::new`] (notifies changes).
    pub fn reset_to_defaults(&self) {
        let s = self.schema;
        {
            let _g = self.fx_lock.lock().unwrap_or_else(|e| e.into_inner());
            for i in 0..s.param_count() {
                let id = ParamId(i as u16);
                if self.str_index[i] != u16::MAX {
                    let _ = self.set_str(id, "", ORIGIN_LOCAL);
                } else if s.param(id).fx_slot == 0 {
                    self.store_raw(id, s.static_def(id).initial_raw(), ORIGIN_LOCAL);
                }
            }
            for slot in 1..=FX_SLOTS {
                self.load_fx_defaults(slot, ORIGIN_LOCAL, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn p(st: &ParamStore, path: &str) -> ParamId {
        st.schema()
            .lookup_param(path)
            .unwrap_or_else(|| panic!("{path}"))
    }

    fn line(st: &ParamStore, path: &str) -> String {
        let mut s = String::new();
        match st.lookup(path).unwrap() {
            Addr::Node(n) => st.format_node_line(n, &mut s).unwrap(),
            Addr::Param(q) => st.format_param_line(q, &mut s).unwrap(),
        }
        s
    }

    #[test]
    fn node_lines_round_trip() {
        let st = ParamStore::new();
        for l in [
            "/ch/01/mix ON -10.0 ON +0 OFF   -oo",
            "/ch/01/gate ON EXP2 -53.5 60.0 1  502  983 0",
            "/ch/01/config \"Kick In\" 1 RD 0",
            "/ch/01/grp %00000001 %000000",
            "/config/talk/A -12.0 OFF OFF %000000111111111111",
            "/ch/01/eq/1 PEQ 4k52 +3.25 1.6",
            "/-stat/selidx Ch19",
        ] {
            st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
            let path = l.split(' ').next().unwrap();
            assert_eq!(line(&st, path), l);
        }
        // -10.0 prints for steps 511 and 512 (equally near -10.0)
        assert!([511, 512].contains(&st.get_raw(p(&st, "/ch/01/mix/fader"))));
    }

    #[test]
    fn short_lines_and_errors() {
        let st = ParamStore::new();
        // fewer values: the rest unchanged
        assert_eq!(st.apply_line("/ch/02/mix ON  -5.0", 0), Ok(2));
        assert_eq!(st.get(p(&st, "/ch/02/mix/on")), Some(Value::Enum(1)));
        assert_eq!(st.apply_line("/nope 1", 0), Err(LineError::UnknownAddress));
        assert_eq!(st.apply_line("  ", 0), Err(LineError::Empty));
        assert_eq!(
            st.apply_line("/ch/02/grp %0 %0 %0", 0),
            Err(LineError::TooManyValues)
        );
        assert_eq!(
            st.apply_line("/ch/02/mix MAYBE", 0),
            Err(LineError::Value {
                field: 0,
                err: SetError::BadValue
            })
        );
        assert_eq!(st.apply_line("/ch/02/mix/fader", 0), Ok(0));
    }

    #[test]
    fn osc_floats_and_strings() {
        let st = ParamStore::new();
        let f = p(&st, "/ch/03/mix/fader");
        st.set_osc_float(f, 0.75, 0).unwrap();
        assert_eq!(st.get_raw(f), 767);
        assert_eq!(st.get_osc_float(f), 767.0 / 1023.0);
        let on = p(&st, "/ch/03/mix/on");
        st.set_osc_int(on, 1, 0).unwrap();
        assert_eq!(st.get_osc_float(on), 1.0);
        let name = p(&st, "/ch/03/config/name");
        assert_eq!(st.set_str(name, "A very long name", 0), Ok(true));
        assert_eq!(
            st.with_str(name, |s| s.to_string()).unwrap(),
            "A very long "
        );
        assert_eq!(st.set_osc_float(name, 0.0, 0), Err(SetError::TypeMismatch));
        let icon = p(&st, "/ch/03/config/icon");
        assert_eq!(st.get_raw(icon), 1); // clamped into 1..74
        assert_eq!(st.set_raw(icon, 500, 0), Ok(true));
        assert_eq!(st.get_raw(icon), 74);
    }

    #[test]
    fn fx_type_switch() {
        let st = ParamStore::new();
        let ty = p(&st, "/fx/1/type");
        let p1 = p(&st, "/fx/1/par/01");
        let p64 = p(&st, "/fx/1/par/64");
        assert_eq!(st.fx_type(1).unwrap().token, "HALL");
        assert_eq!(st.display_name(p1), "PreDelay");
        let mut s = String::new();
        st.format_value(p1, &mut s).unwrap();
        assert_eq!(s, "20");
        assert_eq!(st.set(p64, Value::Float(1.0), 0), Err(SetError::Inactive));
        st.apply_line("/fx/1 PIT", 0).unwrap();
        assert_eq!(st.fx_type(1).unwrap().token, "PIT");
        assert_ne!(st.display_name(p1), "PreDelay");
        // slot 5-8 list: HALL is not available
        assert_eq!(
            st.apply_line("/fx/5 HALL", 0),
            Err(LineError::Value {
                field: 0,
                err: SetError::BadValue
            })
        );
        st.apply_line("/fx/5 GEQ", 0).unwrap();
        assert_eq!(st.fx_type(5).unwrap().token, "GEQ");
        assert_eq!(st.get_raw(ty), 60);
    }

    #[test]
    fn rt_queue_coalesces_and_hooks_fire() {
        let mut st = ParamStore::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        st.add_hook(Box::new(move |c| {
            if c.origin == 42 {
                h.fetch_add(1, SeqCst);
            }
        }));
        let mut rt = st.take_rt_consumer().unwrap();
        assert!(st.take_rt_consumer().is_none());
        let a = p(&st, "/ch/01/mix/fader");
        let b = p(&st, "/bus/01/mix/fader");
        st.set(a, Value::Float(-10.0), 42).unwrap();
        st.set(a, Value::Float(-5.0), 42).unwrap();
        st.set(b, Value::Float(-3.0), 42).unwrap();
        st.set(b, Value::Float(-3.0), 42).unwrap(); // no change, no notification
        assert_eq!(hits.load(SeqCst), 3);
        let c1 = rt.pop().unwrap();
        assert_eq!(c1.param_id(), a);
        assert_eq!(st.schema().def_at(c1.def).decode(c1.raw), st.get(a));
        assert_eq!(rt.pop().unwrap().param_id(), b);
        assert!(rt.pop().is_none());
        // an FX type switch notifies all 64 parameters (+ the type)
        st.apply_line("/fx/2 DLY", 0).unwrap();
        let mut n = 0;
        while rt.pop().is_some() {
            n += 1;
        }
        assert_eq!(n, 65);
    }

    #[test]
    fn reset_restores_initial_state() {
        let st = ParamStore::new();
        let f = p(&st, "/main/st/mix/fader");
        let before = st.get_raw(f);
        st.set_raw(f, 900, 0).unwrap();
        st.apply_line("/fx/1 DLY", 0).unwrap();
        st.set_str(p(&st, "/ch/01/config/name"), "x", 0).unwrap();
        st.reset_to_defaults();
        assert_eq!(st.get_raw(f), before);
        assert_eq!(st.fx_type(1).unwrap().token, "HALL");
        assert_eq!(st.display_name(p(&st, "/fx/1/par/01")), "PreDelay");
        assert_eq!(
            st.with_str(p(&st, "/ch/01/config/name"), |s| s.is_empty()),
            Some(true)
        );
    }
}
