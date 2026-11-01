//! The FX model registry: which [`FxModel`] implements each of the 61 X32 types. Registered
//! models come from [`crate::models::MODELS`] (one line per model, added by the family tasks);
//! every other type is a [`StubModel`] so the whole catalogue is selectable, stored and routed
//! from day one. [`Registry::max_latency`] is the latency bound tests and the rack use (never a
//! hard-coded slot latency, backlog/README.md).

use super::wrap::{Dual, HalfMap};
use super::{FxModel, StubModel, TypeSpec};

/// Builds a model for a sample rate and the largest block it will process (control thread,
/// allocates).
pub type Builder = fn(fs: f64, max_block: usize) -> Box<dyn FxModel>;

/// How a registered type is built.
#[derive(Clone, Copy)]
pub enum Build {
    /// One stereo model (stereo, linked, M/S via [`super::MidSide`] inside the builder).
    Stereo(Builder),
    /// Two independent halves (A = left, B = right) of `half`, positions routed by `map`.
    Dual {
        /// Builder of one half (its positions are the half's, e.g. GEQ2's `0..32`).
        half: Builder,
        /// Type position -> half routing.
        map: HalfMap,
    },
}

/// One registered FX type.
#[derive(Clone, Copy)]
pub struct ModelEntry {
    /// The type's `.scn` token (`GEQ`, `GEQ2`); must match the schema.
    pub token: &'static str,
    /// The builder.
    pub build: Build,
}

/// Processing topology of a type (models.md section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    /// Both channels processed together (stereo, linked stereo, M/S). Its halves cannot run on two
    /// strips in the same block: inserted on two different strips it runs one block late
    /// (`crate::fx::rack` module docs).
    Stereo,
    /// Two independent mono halves; each half can be an insert on a different strip.
    Dual,
}

/// Types made of two independent A/B halves (models.md section 7, "dual"). `PIT2` ("dual
/// voices") and `FAC1M` (M/S) are stereo-coupled.
pub const DUAL_TYPES: [&str; 16] = [
    "SUB", "GEQ2", "TEQ2", "DES2", "P1A2", "PQ5S", "WAVD", "CMB2", "FAC2", "LEC2", "ULC2", "ENH2",
    "EXC2", "SON", "AMP2", "DRV2",
];

/// Family task owning each type (models.md section 9).
pub fn owner_task(token: &str) -> &'static str {
    match token {
        "GEQ" | "GEQ2" | "TEQ" | "TEQ2" => "X041a",
        "HALL" | "AMBI" | "RPLT" | "ROOM" | "CHAM" | "PLAT" => "X041b",
        "VREV" | "VRM" | "GATE" | "RVRS" => "X041c",
        "DLY" | "3TAP" | "4TAP" => "X041d",
        "CRS" | "FLNG" | "PHAS" | "DIMC" => "X041e",
        "FILT" | "ROTA" | "PAN" | "SUB" | "PIT" | "PIT2" => "X041f",
        "D/RV" | "CR/R" | "FL/R" | "D/CR" | "D/FL" | "MODD" => "X041g",
        "DES" | "DES2" | "WAVD" | "LIM" | "CMB" | "CMB2" => "X041h",
        "P1A" | "P1A2" | "PQ5" | "PQ5S" => "X041i",
        "FAC" | "FAC1M" | "FAC2" | "LEC" | "LEC2" | "ULC" | "ULC2" => "X041j",
        "ENH" | "ENH2" | "EXC" | "EXC2" | "IMG" | "EDI" | "SON" => "X041k",
        "AMP" | "AMP2" | "DRV" | "DRV2" => "X041l",
        _ => "X041",
    }
}

/// The registry (static; see the module docs).
pub struct Registry;

impl Registry {
    /// Every registered model ([`crate::models::MODELS`]).
    pub fn entries() -> &'static [ModelEntry] {
        crate::models::MODELS
    }

    /// The registered entry of type `t`, if a family implemented it.
    pub fn entry(t: u16) -> Option<&'static ModelEntry> {
        let tok = TypeSpec::by_number(t)?.token;
        Self::entries().iter().find(|e| e.token == tok)
    }

    /// True if type `t` has a real implementation.
    pub fn is_implemented(t: u16) -> bool {
        Self::entry(t).is_some()
    }

    /// Catalogue topology of type `t`.
    pub fn topology(t: u16) -> Topology {
        match TypeSpec::by_number(t) {
            Some(s) if DUAL_TYPES.contains(&s.token) => Topology::Dual,
            _ => Topology::Stereo,
        }
    }

    /// Position routing of dual type `t` (`Split(npar / 2)` for stubs).
    pub fn half_map(t: u16) -> HalfMap {
        match Self::entry(t).map(|e| e.build) {
            Some(Build::Dual { map, .. }) => map,
            _ => HalfMap::Split(TypeSpec::by_number(t).map_or(0, |s| s.len() / 2) as u16),
        }
    }

    /// One half of dual type `t` (stub if not implemented). Allocates.
    pub fn build_half(t: u16, fs: f64, max_block: usize) -> Box<dyn FxModel> {
        let mut m = match Self::entry(t).map(|e| e.build) {
            Some(Build::Dual { half, .. }) => half(fs, max_block),
            _ => Box::new(StubModel::half(t)),
        };
        m.load_defaults();
        m.commit();
        m
    }

    /// Type `t` as one stereo model: its stereo builder, a [`Dual`] of two halves, or a stub.
    /// Defaults loaded and committed. Allocates.
    pub fn build_stereo(t: u16, fs: f64, max_block: usize) -> Box<dyn FxModel> {
        let spec = TypeSpec::by_number(t).expect("FX type number");
        let mut m: Box<dyn FxModel> = match Self::topology(t) {
            Topology::Dual => Box::new(Dual::new(
                spec,
                Self::build_half(t, fs, max_block),
                Self::build_half(t, fs, max_block),
                Self::half_map(t),
            )),
            Topology::Stereo => match Self::entry(t).map(|e| e.build) {
                Some(Build::Stereo(b)) => b(fs, max_block),
                _ => Box::new(StubModel::new(t)),
            },
        };
        m.load_defaults();
        m.commit();
        m
    }

    /// Latency bound of type `t` at `fs` (largest [`FxModel::max_latency`] of its instance(s)).
    /// Builds an instance (control thread).
    pub fn max_latency(t: u16, fs: f64, max_block: usize) -> usize {
        Self::build_stereo(t, fs, max_block).max_latency()
    }

    /// Latency bound of FX slot `slot` (`1..=8`): the largest over the types it offers.
    pub fn slot_max_latency(slot: usize, fs: f64, max_block: usize) -> usize {
        TypeSpec::all()
            .iter()
            .filter(|s| s.allowed_in(slot))
            .map(|s| {
                if Self::is_implemented(s.number) {
                    Self::max_latency(s.number, fs, max_block)
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_matches_catalogue() {
        let all = TypeSpec::all();
        for e in Registry::entries() {
            let s = TypeSpec::by_token(e.token)
                .unwrap_or_else(|| panic!("{} is not an X32 FX token", e.token));
            let want = Registry::topology(s.number);
            let got = match e.build {
                Build::Stereo(_) => Topology::Stereo,
                Build::Dual { map, .. } => {
                    assert_eq!(map.len(), s.len(), "{}: map covers every position", e.token);
                    Topology::Dual
                }
            };
            assert_eq!(got, want, "{}: topology", e.token);
            let dup = Registry::entries()
                .iter()
                .filter(|x| x.token == e.token)
                .count();
            assert_eq!(dup, 1, "{} registered once", e.token);
        }
        for d in DUAL_TYPES {
            let s = TypeSpec::by_token(d).unwrap();
            assert_eq!(s.len() % 2, 0, "{d}: even parameter count");
        }
        assert!(all.iter().all(|s| owner_task(s.token) != "X041"));
        // every type builds (stub or real) and round-trips its defaults
        for s in all {
            let m = Registry::build_stereo(s.number, 48_000.0, 64);
            for (k, p) in s.params.iter().enumerate() {
                assert_eq!(m.param(k as u16), Some(p.default), "{} #{k}", s.token);
            }
        }
    }
}
