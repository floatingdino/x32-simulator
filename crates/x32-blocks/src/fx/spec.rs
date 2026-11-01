//! Typed per-type FX parameter decoding from the schema (`data/schema/x32.json` via
//! `x32_model::Schema`): [`TypeSpec`] lists every type's parameters with their definition, range,
//! default and every value a position can take (in the engineering units the pipeline delivers);
//! [`ParamBank`] is the staged-parameter store most models embed.
//!
//! Built once on first use (control thread); lookups afterwards are allocation-free.

use std::sync::OnceLock;

use x32_engine::params::values::eng_value;
use x32_model::schema::FX_PARAMS;
use x32_model::{FieldDef, Kind, Schema};

/// One parameter of an FX type.
#[derive(Debug, Clone, Copy)]
pub struct ParamSpec {
    /// Schema name (`Time`, `FactorL`, `20`, `LvlA`).
    pub name: &'static str,
    /// Value definition (kind, taper, range, steps).
    pub def: &'static FieldDef,
    /// Default as a raw store step.
    pub default_raw: i32,
    /// Default in engineering units.
    pub default: f32,
}

impl ParamSpec {
    /// Raw step range (inclusive).
    pub fn range(&self) -> (i32, i32) {
        self.def.range()
    }

    /// Engineering value of raw step `raw` (what the pipeline delivers).
    pub fn value(&self, raw: i32) -> f32 {
        eng_value(self.def, self.def.clamp(raw))
    }

    /// Number of steps.
    pub fn steps(&self) -> usize {
        let (a, b) = self.range();
        (b - a + 1).max(1) as usize
    }

    /// Every value of the parameter, lowest step first (at most `limit` evenly spaced steps,
    /// always including both ends).
    pub fn values(&self, limit: usize) -> impl Iterator<Item = f32> + '_ {
        let (a, b) = self.range();
        let n = self.steps();
        let take = n.min(limit.max(2));
        (0..take).map(move |i| {
            let raw = if take == n {
                a + i as i32
            } else {
                a + ((b - a) as i64 * i as i64 / (take - 1) as i64) as i32
            };
            self.value(raw)
        })
    }

    /// True for an enum (switch, mode) parameter.
    pub fn is_enum(&self) -> bool {
        matches!(self.def.kind, Kind::Enum(_))
    }

    /// Enum tokens (empty for numeric parameters).
    pub fn tokens(&self) -> &'static [&'static str] {
        self.def.enum_values()
    }
}

/// One of the 61 FX types with its parameter list.
#[derive(Debug)]
pub struct TypeSpec {
    /// FX type number (index into `Schema::fx_types`, the number `Model { model }` carries).
    pub number: u16,
    /// `.scn` / OSC token (`GEQ2`).
    pub token: &'static str,
    /// Long name (`Dual Graphic EQ`).
    pub name: &'static str,
    /// Parameters by position.
    pub params: Box<[ParamSpec]>,
    type_index: [i32; 8],
}

static SPECS: OnceLock<Box<[TypeSpec]>> = OnceLock::new();

impl TypeSpec {
    /// All 61 types in type-number order.
    pub fn all() -> &'static [TypeSpec] {
        SPECS.get_or_init(|| {
            let s = Schema::get();
            s.fx_types()
                .iter()
                .enumerate()
                .map(|(t, ty)| TypeSpec {
                    number: t as u16,
                    token: ty.token,
                    name: ty.name,
                    params: (0..ty.params.len())
                        .map(|k| {
                            let def = s.fx_param_def(Some(ty), k);
                            let raw = s.fx_default(t, k);
                            ParamSpec {
                                name: ty.params[k].name,
                                def,
                                default_raw: raw,
                                default: eng_value(def, def.clamp(raw)),
                            }
                        })
                        .collect(),
                    type_index: ty.type_index,
                })
                .collect()
        })
    }

    /// Type by number.
    pub fn by_number(t: u16) -> Option<&'static TypeSpec> {
        Self::all().get(t as usize)
    }

    /// Type by token (`GEQ`, `D/RV`).
    pub fn by_token(token: &str) -> Option<&'static TypeSpec> {
        Self::all().iter().find(|t| t.token == token)
    }

    /// Number of parameters.
    pub fn len(&self) -> usize {
        self.params.len()
    }

    /// True for a type without parameters (none exist; for clippy).
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    /// Position of the first parameter named `name`.
    pub fn pos(&self, name: &str) -> Option<u16> {
        self.params
            .iter()
            .position(|p| p.name == name)
            .map(|p| p as u16)
    }

    /// Parameter at `pos`.
    pub fn param(&self, pos: u16) -> Option<&ParamSpec> {
        self.params.get(pos as usize)
    }

    /// Default of `pos` in engineering units (0 for unused positions).
    pub fn default(&self, pos: u16) -> f32 {
        self.param(pos).map_or(0.0, |p| p.default)
    }

    /// Whether FX slot `slot` (`1..=8`) offers this type (slots 5-8: the 34 insert types).
    pub fn allowed_in(&self, slot: usize) -> bool {
        (1..=8).contains(&slot) && self.type_index[slot - 1] >= 0
    }

    /// The `/fx/N/type` enum index of this type in slot `slot` (`1..=8`).
    pub fn type_index(&self, slot: usize) -> Option<i32> {
        (1..=8)
            .contains(&slot)
            .then(|| self.type_index[slot - 1])
            .filter(|&i| i >= 0)
    }
}

/// Staged parameter values of one model (up to 64 positions) with a dirty mask. Models embed it:
/// `set_param` -> [`ParamBank::set`], `param` -> [`ParamBank::param`], `commit` drains
/// [`ParamBank::take_dirty`] and recomputes what changed. RT-safe.
#[derive(Debug, Clone)]
pub struct ParamBank {
    vals: [f32; FX_PARAMS],
    defaults: [f32; FX_PARAMS],
    len: u16,
    dirty: u64,
}

impl ParamBank {
    /// The parameters of `spec`, at their defaults (all dirty).
    pub fn new(spec: &TypeSpec) -> Self {
        Self::from_defaults(spec.params.iter().map(|p| p.default))
    }

    /// One half of a dual type: positions `0..len/2` with the A side's defaults.
    pub fn half(spec: &TypeSpec) -> Self {
        let n = spec.len() / 2;
        Self::from_defaults(spec.params[..n].iter().map(|p| p.default))
    }

    /// A bank with these defaults.
    pub fn from_defaults(defaults: impl IntoIterator<Item = f32>) -> Self {
        let mut d = [0.0; FX_PARAMS];
        let mut len = 0;
        for (slot, v) in d.iter_mut().zip(defaults) {
            *slot = v;
            len += 1;
        }
        Self {
            vals: d,
            defaults: d,
            len,
            dirty: mask(len),
        }
    }

    /// Number of positions.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// True without positions.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Back to the defaults (every position dirty).
    pub fn load_defaults(&mut self) {
        self.vals = self.defaults;
        self.dirty = mask(self.len);
    }

    /// Stage `pos`; false (ignored) for unused positions and non-finite values.
    #[inline]
    pub fn set(&mut self, pos: u16, v: f32) -> bool {
        if pos >= self.len || !v.is_finite() {
            return false;
        }
        self.vals[pos as usize] = v;
        self.dirty |= 1 << pos;
        true
    }

    /// Staged value of `pos` (0 for unused positions).
    #[inline]
    pub fn get(&self, pos: u16) -> f32 {
        self.vals.get(pos as usize).copied().unwrap_or(0.0)
    }

    /// Staged value of `pos`, `None` for unused positions.
    #[inline]
    pub fn param(&self, pos: u16) -> Option<f32> {
        (pos < self.len).then(|| self.vals[pos as usize])
    }

    /// `get(pos) != 0` (ON/OFF switches).
    #[inline]
    pub fn on(&self, pos: u16) -> bool {
        self.get(pos) != 0.0
    }

    /// `get(pos)` as an enum index.
    #[inline]
    pub fn index(&self, pos: u16) -> usize {
        self.get(pos).max(0.0) as usize
    }

    /// Positions changed since the last call (bit `pos`), clearing the mask.
    #[inline]
    pub fn take_dirty(&mut self) -> u64 {
        std::mem::take(&mut self.dirty)
    }
}

const fn mask(len: u16) -> u64 {
    if len >= 64 {
        u64::MAX
    } else {
        (1u64 << len) - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_and_slot_lists() {
        let all = TypeSpec::all();
        assert_eq!(all.len(), 61);
        let dly = TypeSpec::by_token("DLY").unwrap();
        assert_eq!(dly.number, 10);
        assert_eq!(dly.len(), 12);
        assert!(dly.allowed_in(1) && dly.allowed_in(4));
        assert!(!dly.allowed_in(5), "delays are FX 1-4 only");
        assert_eq!(dly.pos("Time"), Some(1));
        // enum by index (non-numeric tokens), float in its unit
        let fl = dly.param(3).unwrap();
        assert!(fl.is_enum());
        assert_eq!(fl.tokens()[0], "1/4");
        assert_eq!(fl.default, 4.0, "FactorL default `1` is index 4");
        assert_eq!(dly.default(1), 223.0);
        let geq2 = TypeSpec::by_token("GEQ2").unwrap();
        assert_eq!(geq2.type_index(5), Some(0));
        assert_eq!(geq2.type_index(1), Some(27));
        let n58 = all.iter().filter(|t| t.allowed_in(5)).count();
        assert_eq!(n58, 34, "FX 5-8 insert types");
        let time = dly.param(1).unwrap();
        let v: Vec<f32> = time.values(3).collect();
        assert_eq!(v, [1.0, 1500.0, 3000.0]);
        assert_eq!(time.steps(), 3000);
        assert_eq!(geq2.param(0).unwrap().values(1000).count(), 61);
    }

    #[test]
    fn bank_stages_and_masks() {
        let geq = TypeSpec::by_token("GEQ").unwrap();
        let mut b = ParamBank::new(geq);
        assert_eq!(b.len(), 32);
        assert_eq!(b.take_dirty(), (1 << 32) - 1);
        assert!(b.set(5, 3.0));
        assert!(!b.set(32, 1.0));
        assert!(!b.set(1, f32::NAN));
        assert_eq!(b.take_dirty(), 1 << 5);
        assert_eq!(b.param(5), Some(3.0));
        b.load_defaults();
        assert_eq!(b.get(5), 0.0);
        let half = ParamBank::half(TypeSpec::by_token("GEQ2").unwrap());
        assert_eq!(half.len(), 32);
        let full = ParamBank::from_defaults([1.0; 64]);
        assert_eq!(full.len(), 64);
    }
}
