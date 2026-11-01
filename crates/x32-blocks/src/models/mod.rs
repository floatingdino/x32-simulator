//! FX models, one module per family (X041a-l; docs/research/fx-framework.md).
//!
//! Merge convention (backlog/README.md): each family adds exactly one `pub mod <family>;` line
//! below and one registration line per model in [`MODELS`] (plus its own `[[bench]]` block in
//! `crates/x32-blocks/Cargo.toml`), so parallel family merges stay additive. Types not listed in
//! [`MODELS`] run as pass-through stubs (`crate::fx::StubModel`).

use crate::fx::ModelEntry;

pub mod dynfx; // X041h (family F8: DES DES2 WAVD LIM CMB CMB2)
pub mod geq; // X040 reference (family F1: X041a)

/// Every implemented FX type (see the module docs). One line per model.
pub static MODELS: &[ModelEntry] = &[
    geq::GEQ,    // X040
    geq::GEQ2,   // X040
    dynfx::DES,  // X041h
    dynfx::DES2, // X041h
    dynfx::WAVD, // X041h
    dynfx::LIM,  // X041h
    dynfx::CMB,  // X041h
    dynfx::CMB2, // X041h
];
