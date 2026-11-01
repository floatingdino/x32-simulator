//! Off-RT construction of the `x32-model parameter -> (graph node, block, param)` dispatch tables.
//!
//! Forked from wing-simulator wing-engine `params/map.rs` @ 957b406. Changes for the X32: the
//! model groups reduce to the FX slots (`/fx/N/type` selects the definitions of `/fx/N/par/01..64`,
//! with a per-slot type list); bindings carry a precomputed decode table ([`super::values`]); and
//! *send groups* combine several store parameters (send `on` / `level` / `type`, LR / mono assign)
//! into node send-sum gains (see [`ParamMapBuilder::send_group`]).

use std::fmt;

use x32_model::schema::{DEF_UNUSED, FX_PARAMS};
use x32_model::{Kind as FieldKind, ParamId, Schema};

use super::values::{Conv, TableRef, ValueTables, ValueTablesBuilder};
use crate::graph::NodeId;
use crate::mix::{MixField, MixLogic, MixNodes};

/// Parameter ids at or above this value address model targets: `/fx/N/par/NN` is
/// `TARGET_BASE + NN - 1` of the FX node's effect block.
pub const TARGET_BASE: u16 = 0x100;

pub(crate) const NONE: u32 = u32::MAX;
/// "No model selected yet" marker for an instance's current model.
pub(crate) const NO_MODEL: u16 = u16::MAX;
/// No send-sum input.
pub(crate) const NO_INPUT: u16 = u16::MAX;
/// Most tap choices of a send (`IN/LC, <-EQ, EQ->, PRE, POST, GRP`).
pub const MAX_SEND_TYPES: usize = 6;

/// Why a binding was rejected (off-RT, so errors carry text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindError {
    UnknownPath(String),
    NotNumeric(String),
    AlreadyBound(String),
    BadGroup(u32),
    TooManyBindings,
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::UnknownPath(p) => write!(f, "unknown path {p}"),
            BindError::NotNumeric(p) => write!(f, "{p} is not a numeric parameter"),
            BindError::AlreadyBound(p) => write!(f, "{p} is already bound"),
            BindError::BadGroup(g) => write!(f, "unknown send group {g}"),
            BindError::TooManyBindings => f.write_str("too many bindings"),
        }
    }
}

impl std::error::Error for BindError {}

/// Which input of a send group a parameter drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendPart {
    /// On/off (`on`, `st`, `mono`: raw != 0 is on).
    On,
    /// Level in dB (fader/level taper; `-oo` = 0).
    Level,
    /// Tap choice (enum index into the group's input table). With `pair`, the next group (the even
    /// send of an odd/even pair, which has no `type` of its own) follows it too.
    Type { pair: bool },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Plain {
        param: u16,
        table: TableRef,
    },
    Selector {
        inst: u32,
    },
    Target {
        inst: u32,
        pos: u16,
    },
    Send {
        group: u32,
        part: SendPart,
        table: TableRef,
    },
    /// A mix field composed by the pipeline's [`crate::mix::MixLogic`] (X036).
    Mix {
        field: MixField,
        table: TableRef,
    },
    /// One parameter delivered to several `(node, block, param)` targets
    /// (`fanout[first..first + count]`, X035: link flags, see [`ParamMapBuilder::bind_fanout`]).
    Fanout {
        first: u32,
        count: u32,
        table: TableRef,
    },
}

/// One target of a fan-out binding.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FanTarget {
    pub node: u32,
    pub block: u8,
    pub param: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Binding {
    pub node: u32,
    pub block: u8,
    pub kind: Kind,
}

/// `(FX type number, parameter position) -> expected definition / default`, from the schema.
pub(crate) struct FxTable {
    pub n_types: usize,
    /// `DEF_UNUSED` for positions beyond the type's parameter count.
    pub expected: Box<[u16]>,
    pub defaults: Box<[i32]>,
}

impl FxTable {
    fn new(s: &Schema) -> Self {
        let n_types = s.fx_types().len();
        let mut expected = vec![DEF_UNUSED; n_types * FX_PARAMS];
        let mut defaults = vec![0; n_types * FX_PARAMS];
        for (t, ty) in s.fx_types().iter().enumerate() {
            for k in 0..FX_PARAMS {
                expected[t * FX_PARAMS + k] = s.fx_param_def_index(Some(ty), k);
                defaults[t * FX_PARAMS + k] = s.fx_default(t, k);
            }
        }
        Self {
            n_types,
            expected: expected.into(),
            defaults: defaults.into(),
        }
    }

    /// Expected definition of `pos` under type `t` (`None`: unused position).
    #[inline]
    pub fn expected(&self, t: u16, pos: usize) -> Option<u16> {
        let t = t as usize;
        if t >= self.n_types || pos >= FX_PARAMS {
            return None;
        }
        Some(self.expected[t * FX_PARAMS + pos]).filter(|&d| d != DEF_UNUSED)
    }

    #[inline]
    pub fn default(&self, t: u16, pos: usize) -> i32 {
        self.defaults[t as usize * FX_PARAMS + pos]
    }
}

/// One bound FX slot (model selector + 64 targets).
pub(crate) struct ModelInst {
    pub node: u32,
    pub block: u8,
    /// FX slot `1..=8` (the type enum list differs for slots 5-8).
    pub slot: u8,
    /// Offset of this instance's targets in the mirror arrays.
    pub base: u32,
    pub selector: ParamId,
}

/// RT state of a send group (see [`ParamMapBuilder::send_group`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct SendGroup {
    pub node: u32,
    pub n_types: u8,
    /// Send-sum inputs per tap choice (up to 2: stereo sources).
    pub inputs: [[u16; 2]; MAX_SEND_TYPES],
    pub scale: f32,
    pub on: bool,
    pub gain: f32,
    pub ty: u8,
    /// Inputs and gain last sent.
    pub hot: [u16; 2],
    pub hot_gain: f32,
}

/// Compiled dispatch tables (see [`ParamMapBuilder`]).
pub struct ParamMap {
    pub(crate) schema: &'static Schema,
    pub(crate) node_map: Box<[u32]>,
    pub(crate) bindings: Box<[Binding]>,
    pub(crate) insts: Box<[ModelInst]>,
    pub(crate) fx: FxTable,
    pub(crate) groups: Box<[SendGroup]>,
    pub(crate) fanout: Box<[FanTarget]>,
    pub(crate) values: ValueTables,
    /// x32-model id of every mirrored target (parallel to the mirror arrays).
    pub(crate) mirror_ids: Box<[ParamId]>,
    /// Every bound parameter, for full syncs.
    pub(crate) bound: Box<[ParamId]>,
    /// 1 + highest graph node index referenced.
    pub(crate) num_graph_nodes: usize,
    /// The mix composer, when mix fields are bound (X036).
    pub(crate) mix: Option<MixLogic>,
}

impl ParamMap {
    /// Number of bound parameters.
    pub fn num_bound(&self) -> usize {
        self.bound.len()
    }

    /// Every bound parameter (binding order).
    pub fn bound(&self) -> &[ParamId] {
        &self.bound
    }

    /// Number of send groups.
    pub fn num_send_groups(&self) -> usize {
        self.groups.len()
    }

    /// Graph node and block a parameter is bound to, and its message param id (`TARGET_BASE +
    /// pos` for FX targets; `None` for selectors and send-group parts).
    pub fn binding_of(&self, id: ParamId) -> Option<(NodeId, u8, Option<u16>)> {
        let b = self
            .node_map
            .get(id.index())
            .copied()
            .filter(|&b| b != NONE)?;
        let b = self.bindings[b as usize];
        let p = match b.kind {
            Kind::Plain { param, .. } => Some(param),
            Kind::Target { pos, .. } => Some(TARGET_BASE + pos),
            Kind::Fanout { first, .. } => {
                let t = self.fanout[first as usize];
                return Some((NodeId(t.node), t.block, Some(t.param)));
            }
            Kind::Selector { .. } | Kind::Send { .. } | Kind::Mix { .. } => None,
        };
        Some((NodeId(b.node), b.block, p))
    }

    /// The mix field a parameter is bound to, if any.
    pub fn mix_field(&self, id: ParamId) -> Option<MixField> {
        let b = *self.node_map.get(id.index())?;
        match self.bindings.get(b as usize)?.kind {
            Kind::Mix { field, .. } => Some(field),
            _ => None,
        }
    }

    /// The decoded value a mix binding delivers for raw step `raw` (tests, tools).
    pub fn mix_value(&self, id: ParamId, raw: i32) -> Option<f32> {
        let b = *self.node_map.get(id.index())?;
        match self.bindings.get(b as usize)?.kind {
            Kind::Mix { table, .. } => Some(self.values.decode(table, raw)),
            _ => None,
        }
    }

    /// The value a plain binding delivers for raw step `raw` (tests, tools).
    pub fn plain_value(&self, id: ParamId, raw: i32) -> Option<f32> {
        let b = *self.node_map.get(id.index())?;
        match self.bindings.get(b as usize)?.kind {
            Kind::Plain { table, .. } | Kind::Fanout { table, .. } => {
                Some(self.values.decode(table, raw))
            }
            _ => None,
        }
    }

    /// Engineering value of `raw` under schema definition `def` (what FX targets deliver).
    pub fn eng_value(&self, def: u16, raw: i32) -> f32 {
        self.values.decode_def(def, raw)
    }
}

/// Builds a [`ParamMap`] on a control thread.
pub struct ParamMapBuilder {
    schema: &'static Schema,
    node_map: Vec<u32>,
    bindings: Vec<Binding>,
    insts: Vec<ModelInst>,
    groups: Vec<SendGroup>,
    fanout: Vec<FanTarget>,
    values: ValueTablesBuilder,
    mirror_ids: Vec<ParamId>,
    bound: Vec<ParamId>,
    max_node: usize,
    mix: Option<MixLogic>,
}

impl Default for ParamMapBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamMapBuilder {
    pub fn new() -> Self {
        let schema = Schema::get();
        Self {
            schema,
            node_map: vec![NONE; schema.param_count()],
            bindings: Vec::new(),
            insts: Vec::new(),
            groups: Vec::new(),
            fanout: Vec::new(),
            values: ValueTablesBuilder::new(schema),
            mirror_ids: Vec::new(),
            bound: Vec::new(),
            max_node: 0,
            mix: None,
        }
    }

    fn param_path(&self, id: ParamId) -> String {
        let mut s = String::new();
        let _ = self.schema.write_param_path(id, &mut s);
        s
    }

    fn bind(&mut self, id: ParamId, b: Binding) -> Result<(), BindError> {
        if self.node_map[id.index()] != NONE {
            return Err(BindError::AlreadyBound(self.param_path(id)));
        }
        if self.bindings.len() >= NONE as usize {
            return Err(BindError::TooManyBindings);
        }
        self.node_map[id.index()] = self.bindings.len() as u32;
        self.bindings.push(b);
        self.bound.push(id);
        self.max_node = self.max_node.max(b.node as usize + 1);
        Ok(())
    }

    fn lookup(&self, path: &str) -> Result<ParamId, BindError> {
        self.schema
            .lookup_param(path)
            .ok_or_else(|| BindError::UnknownPath(path.to_string()))
    }

    /// Numeric static definition of `id` (strings and FX placeholders are not bindable).
    fn numeric_def(&self, id: ParamId) -> Result<u16, BindError> {
        let def = self.schema.param(id).def;
        match self.schema.def_at(def).kind {
            FieldKind::Str { .. } | FieldKind::FxPar | FieldKind::Unused => {
                Err(BindError::NotNumeric(self.param_path(id)))
            }
            _ => Ok(def),
        }
    }

    /// Bind parameter `path` to `param` of `block` in graph node `node`, delivered as `conv` of its
    /// engineering value.
    pub fn bind_param(
        &mut self,
        path: &str,
        node: NodeId,
        block: u8,
        param: u16,
        conv: Conv,
    ) -> Result<(), BindError> {
        debug_assert!(param < TARGET_BASE);
        let id = self.lookup(path)?;
        let def = self.numeric_def(id)?;
        let table = self.values.table(def, conv);
        self.bind(
            id,
            Binding {
                node: node.0,
                block,
                kind: Kind::Plain { param, table },
            },
        )
    }

    /// Bind parameter `path` to several targets `(node, block, param)` at once, each receiving
    /// `conv` of its engineering value (e.g. `/config/chlink/1-2` -> ch 1 and ch 2, or
    /// `/config/linkcfg/dyn` -> every channel). Changes reach every target in the same cycle.
    pub fn bind_fanout(
        &mut self,
        path: &str,
        targets: &[(NodeId, u8, u16)],
        conv: Conv,
    ) -> Result<(), BindError> {
        let id = self.lookup(path)?;
        let def = self.numeric_def(id)?;
        let table = self.values.table(def, conv);
        let first = self.fanout.len() as u32;
        for &(node, block, param) in targets {
            debug_assert!(param < TARGET_BASE);
            self.max_node = self.max_node.max(node.0 as usize + 1);
            self.fanout.push(FanTarget {
                node: node.0,
                block,
                param,
            });
        }
        let node = targets.first().map_or(0, |t| t.0 .0);
        self.bind(
            id,
            Binding {
                node,
                block: targets.first().map_or(0, |t| t.1),
                kind: Kind::Fanout {
                    first,
                    count: targets.len() as u32,
                    table,
                },
            },
        )
    }

    /// Bind the fields of node `path` named in `layout` (`(field, param)`, engineering values) to
    /// `block` of `node`. Names the node does not have are skipped; returns how many were bound
    /// (0 if the node does not exist).
    pub fn bind_fields(
        &mut self,
        path: &str,
        node: NodeId,
        block: u8,
        layout: &[(&str, u16)],
    ) -> Result<usize, BindError> {
        let Some(n) = self.schema.lookup_node(path) else {
            return Ok(0);
        };
        let mut k = 0;
        for p in self.schema.params_of(n) {
            let name = self.schema.field_name(p);
            if let Some(&(_, param)) = layout.iter().find(|(f, _)| *f == name) {
                let def = self.numeric_def(p)?;
                let table = self.values.table(def, Conv::Eng);
                self.bind(
                    p,
                    Binding {
                        node: node.0,
                        block,
                        kind: Kind::Plain { param, table },
                    },
                )?;
                k += 1;
            }
        }
        Ok(k)
    }

    /// Bind FX slot `slot` (`1..=8`): `/fx/<slot>/type` selects the model (`Model { model }` with
    /// the FX *type number*, the index into `Schema::fx_types`, whatever the slot's enum list) and
    /// `/fx/<slot>/par/01..64` are targets `TARGET_BASE + 0..63` of `block` in `node`.
    pub fn bind_fx(&mut self, slot: usize, node: NodeId, block: u8) -> Result<(), BindError> {
        let s = self.schema;
        let selector = s.fx_type_param(slot);
        let inst = self.insts.len() as u32;
        let base = self.mirror_ids.len() as u32;
        self.bind(
            selector,
            Binding {
                node: node.0,
                block,
                kind: Kind::Selector { inst },
            },
        )?;
        for (pos, id) in s.params_of(s.fx_par_node(slot)).enumerate() {
            self.bind(
                id,
                Binding {
                    node: node.0,
                    block,
                    kind: Kind::Target {
                        inst,
                        pos: pos as u16,
                    },
                },
            )?;
            self.mirror_ids.push(id);
        }
        self.insts.push(ModelInst {
            node: node.0,
            block,
            slot: slot as u8,
            base,
            selector,
        });
        Ok(())
    }

    /// Whether `path` is a parameter of the schema.
    pub fn has_param(&self, path: &str) -> bool {
        self.schema.lookup_param(path).is_some()
    }

    /// Number of send groups created so far (ids are `0..n`).
    pub fn num_send_groups(&self) -> usize {
        self.groups.len()
    }

    /// A send group: the parameters bound to it with [`ParamMapBuilder::bind_send`] (on, level in
    /// dB, tap type) drive send-sum gains of `node` (`param::SEND + input`, block `MIX`):
    /// `gain = on * level * scale` goes to the inputs of the selected tap (`inputs[type]`, 1 or 2
    /// inputs), 0 to the inputs of the previously selected tap. Without a `Level` part the level
    /// is unity; without a `Type` part the tap is `inputs[0]`. Returns the group id.
    pub fn send_group(&mut self, node: NodeId, inputs: &[&[u16]], scale: f32) -> u32 {
        assert!(!inputs.is_empty() && inputs.len() <= MAX_SEND_TYPES);
        let mut table = [[NO_INPUT; 2]; MAX_SEND_TYPES];
        for (t, ins) in inputs.iter().enumerate() {
            assert!(ins.len() <= 2);
            for (k, &i) in ins.iter().enumerate() {
                table[t][k] = i;
            }
        }
        self.groups.push(SendGroup {
            node: node.0,
            n_types: inputs.len() as u8,
            inputs: table,
            scale,
            on: false,
            gain: 1.0,
            ty: 0,
            hot: [NO_INPUT; 2],
            hot_gain: 0.0,
        });
        self.max_node = self.max_node.max(node.index() + 1);
        self.groups.len() as u32 - 1
    }

    /// Bind parameter `path` as `part` of send group `group`.
    pub fn bind_send(&mut self, path: &str, group: u32, part: SendPart) -> Result<(), BindError> {
        let g = *self
            .groups
            .get(group as usize)
            .ok_or(BindError::BadGroup(group))?;
        if matches!(part, SendPart::Type { pair: true }) && group as usize + 1 >= self.groups.len()
        {
            return Err(BindError::BadGroup(group + 1));
        }
        let id = self.lookup(path)?;
        let def = self.numeric_def(id)?;
        let conv = match part {
            SendPart::Level => Conv::DbToGain,
            _ => Conv::Eng,
        };
        let table = self.values.table(def, conv);
        self.bind(
            id,
            Binding {
                node: g.node,
                block: crate::strip::block::MIX,
                kind: Kind::Send { group, part, table },
            },
        )
    }

    /// Enable the mix composer writing to `nodes` (X036). Bind its fields with
    /// [`ParamMapBuilder::bind_mix`].
    pub fn enable_mix(&mut self, nodes: MixNodes) {
        for &n in &nodes.strip {
            self.max_node = self.max_node.max(n as usize + 1);
        }
        self.mix = Some(MixLogic::new(nodes));
    }

    /// Bind parameter `path` as mix field `field`, decoded with `conv` (levels and faders
    /// `Conv::DbToGain`, everything else `Conv::Eng`). Requires [`ParamMapBuilder::enable_mix`].
    pub fn bind_mix(&mut self, path: &str, field: MixField, conv: Conv) -> Result<(), BindError> {
        let id = self.lookup(path)?;
        let def = self.numeric_def(id)?;
        let table = self.values.table(def, conv);
        self.bind(
            id,
            Binding {
                node: 0,
                block: crate::strip::block::MIX,
                kind: Kind::Mix { field, table },
            },
        )
    }

    pub fn build(self) -> ParamMap {
        ParamMap {
            schema: self.schema,
            node_map: self.node_map.into(),
            bindings: self.bindings.into(),
            insts: self.insts.into(),
            fx: FxTable::new(self.schema),
            groups: self.groups.into(),
            fanout: self.fanout.into(),
            values: self.values.build(),
            mirror_ids: self.mirror_ids.into(),
            bound: self.bound.into(),
            num_graph_nodes: self.max_node,
            mix: self.mix,
        }
    }
}
