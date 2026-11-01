//! Off-RT value decoding: every raw store step a bound parameter can take is converted to its
//! engineering value (and the binding's [`Conv`]) when the tables are built, so the RT dispatcher
//! decodes with one bounded table read (no `exp`, no taper code, no branching on the field kind).
//!
//! The X32 store keeps integer *steps* ([`x32_model::value`]): enum indices, ints, bitsets and
//! float steps. All float definitions of the schema total ~42k steps, so the full engineering
//! table for every definition (used for `/fx/N/par` targets, whose definition follows the FX type)
//! is ~170 kB; per-binding conversions ([`Conv`] other than `Eng`) add a table per distinct
//! `(definition, conversion)` pair.

use std::collections::HashMap;

use x32_model::{parse_number, FieldDef, Kind, Schema, FADER_MIN_DB};

/// How a binding turns a field's engineering value into the processor's unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conv {
    /// Engineering value: floats in dB/Hz/ms/%/..., ints as numbers, enums whose tokens are all
    /// numbers (dyn `ratio` 1.1..100, `hpslope` 12/18/24, ...) as that number, other enums as
    /// their index, bitsets as their bits.
    Eng,
    /// dB -> linear gain; the fader/level `-oo` step ([`FADER_MIN_DB`]) is exactly 0.
    DbToGain,
    /// `1 - v` (`mix/on` ON = not muted -> mute flag).
    Invert,
    /// `v * scale + offset` (pan `-100..100` -> `-1..1`; FX source enum -> node input).
    Affine { scale: f32, offset: f32 },
}

impl Conv {
    fn apply(self, v: f32) -> f32 {
        match self {
            Conv::Eng => v,
            Conv::DbToGain if v <= FADER_MIN_DB => 0.0,
            Conv::DbToGain => x32_dsp::gain::db_to_lin(v),
            Conv::Invert => 1.0 - v,
            Conv::Affine { scale, offset } => v * scale + offset,
        }
    }

    fn key(self) -> (u8, u32, u32) {
        match self {
            Conv::Eng => (0, 0, 0),
            Conv::DbToGain => (1, 0, 0),
            Conv::Invert => (2, 0, 0),
            Conv::Affine { scale, offset } => (3, scale.to_bits(), offset.to_bits()),
        }
    }
}

/// A decode table: `values[off + clamp(raw - min, 0, len - 1)]`; `len == 0` decodes `raw as f32`
/// (bitsets, very wide int ranges).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TableRef {
    off: u32,
    len: u32,
    min: i32,
}

/// Engineering value of `raw` under `def` (control thread; the table builder's source of truth).
pub fn eng_value(def: &FieldDef, raw: i32) -> f32 {
    match def.kind {
        Kind::Float(f) => f.value(raw),
        Kind::Enum(tokens) => match numeric_tokens(tokens) {
            true => tokens
                .get(raw.max(0) as usize)
                .and_then(|t| parse_number(t))
                .unwrap_or(0.0) as f32,
            false => raw as f32,
        },
        Kind::Int { .. } => raw as f32,
        Kind::Bitset { .. } => raw as u32 as f32,
        Kind::Str { .. } | Kind::FxPar | Kind::Unused => 0.0,
    }
}

fn numeric_tokens(tokens: &[&str]) -> bool {
    !tokens.is_empty() && tokens.iter().all(|t| parse_number(t).is_some())
}

/// The decode tables of one [`super::ParamMap`] (immutable after build).
pub struct ValueTables {
    values: Box<[f32]>,
    /// `Conv::Eng` table per schema definition index.
    by_def: Box<[TableRef]>,
}

impl ValueTables {
    /// Decode `raw` with a table. RT-safe.
    #[inline]
    pub fn decode(&self, t: TableRef, raw: i32) -> f32 {
        if t.len == 0 {
            return raw as f32;
        }
        let i = (raw.wrapping_sub(t.min)).clamp(0, t.len as i32 - 1) as u32;
        self.values[(t.off + i) as usize]
    }

    /// Engineering value of `raw` under schema definition `def`. RT-safe.
    #[inline]
    pub fn decode_def(&self, def: u16, raw: i32) -> f32 {
        match self.by_def.get(def as usize) {
            Some(&t) => self.decode(t, raw),
            None => raw as f32,
        }
    }

    /// Number of precomputed values.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// True if no value is tabulated.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Builds [`ValueTables`] (control thread).
pub struct ValueTablesBuilder {
    schema: &'static Schema,
    values: Vec<f32>,
    by_def: Vec<TableRef>,
    cache: HashMap<(u16, (u8, u32, u32)), TableRef>,
}

/// Widest int range tabulated (wider ranges decode by cast).
const MAX_INT_TABLE: i64 = 1 << 16;

impl ValueTablesBuilder {
    pub fn new(schema: &'static Schema) -> Self {
        let mut b = Self {
            schema,
            values: Vec::new(),
            by_def: Vec::new(),
            cache: HashMap::new(),
        };
        b.by_def = (0..schema.def_count())
            .map(|d| b.table(d as u16, Conv::Eng))
            .collect();
        b
    }

    /// Table for definition `def` under `conv` (deduplicated).
    pub fn table(&mut self, def: u16, conv: Conv) -> TableRef {
        let key = (def, conv.key());
        if let Some(&t) = self.cache.get(&key) {
            return t;
        }
        let d = self.schema.def_at(def);
        let (min, len) = match d.kind {
            Kind::Float(f) => (0, f.steps as i64),
            Kind::Enum(v) => (0, v.len() as i64),
            Kind::Int { min, max } if (max as i64 - min as i64) < MAX_INT_TABLE => {
                (min, max as i64 - min as i64 + 1)
            }
            Kind::Unused => (0, 1),
            // bitsets, wide ints: `raw as f32` (Conv::Eng only; conversions need a table)
            _ if conv == Conv::Eng => (0, 0),
            Kind::Int { min, .. } => (min, MAX_INT_TABLE),
            _ => (0, 0),
        };
        let off = self.values.len() as u32;
        for k in 0..len {
            let raw = min.wrapping_add(k as i32);
            self.values.push(conv.apply(eng_value(d, raw)));
        }
        let t = TableRef {
            off,
            len: len as u32,
            min,
        };
        self.cache.insert(key, t);
        t
    }

    pub fn build(self) -> ValueTables {
        ValueTables {
            values: self.values.into(),
            by_def: self.by_def.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x32_model::{ParamStore, Value};

    #[test]
    fn tables_match_the_model_decoder() {
        let s = Schema::get();
        let mut b = ValueTablesBuilder::new(s);
        let fader = s.static_def(s.lookup_param("/ch/01/mix/fader").unwrap());
        let fdef = s.param(s.lookup_param("/ch/01/mix/fader").unwrap()).def;
        let gain = b.table(fdef, Conv::DbToGain);
        let pan = b.table(
            s.param(s.lookup_param("/ch/01/mix/pan").unwrap()).def,
            Conv::Affine {
                scale: 0.01,
                offset: 0.0,
            },
        );
        let t = b.build();
        assert!(t.len() > 40_000);
        // every definition, every step: the table equals FieldDef::decode
        for d in 0..s.def_count() as u16 {
            let def = s.def_at(d);
            let (lo, hi) = def.range();
            for raw in lo..=hi.min(lo + 30_000) {
                let want = match def.decode(raw) {
                    Some(Value::Float(v)) => v,
                    Some(Value::Enum(_)) => eng_value(def, raw),
                    Some(Value::Int(i)) => i as f32,
                    Some(Value::Bitset(b)) => b as f32,
                    _ => continue,
                };
                assert_eq!(t.decode_def(d, raw), want, "def {d} raw {raw}");
            }
        }
        assert_eq!(t.decode(gain, 0), 0.0);
        assert_eq!(t.decode(gain, 1023), x32_dsp::gain::db_to_lin(10.0));
        let unity = fader.float().unwrap().quantize(0.0);
        assert!((t.decode(gain, unity) - 1.0).abs() < 2e-3); // no exact 0 dB step (767 = -0.01 dB)
        assert_eq!(t.decode(gain, -5), 0.0); // clamped
        assert_eq!(t.decode(pan, 0), -1.0);
        assert_eq!(t.decode(pan, 100), 1.0);
        // numeric enums decode to their number
        let st = ParamStore::new();
        let ratio = s.lookup_param("/ch/01/dyn/ratio").unwrap();
        let rd = s.param(ratio).def;
        assert_eq!(t.decode_def(rd, 0), 1.1);
        assert_eq!(t.decode_def(rd, 11), 100.0);
        let slope = s.lookup_param("/ch/01/preamp/hpslope").unwrap();
        assert_eq!(t.decode_def(s.param(slope).def, 2), 24.0);
        let ty = s.lookup_param("/ch/01/eq/1/type").unwrap();
        assert_eq!(t.decode_def(st.def_index(ty), 3), 3.0); // VEQ: index
    }
}
