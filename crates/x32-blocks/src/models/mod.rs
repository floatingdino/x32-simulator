//! FX models, one module per family (X041a-l; docs/research/fx-framework.md).
//!
//! Merge convention (backlog/README.md): each family adds exactly one `pub mod <family>;` line
//! below and one registration line per model in [`MODELS`] (plus its own `[[bench]]` block in
//! `crates/x32-blocks/Cargo.toml`), so parallel family merges stay additive. Types not listed in
//! [`MODELS`] run as pass-through stubs (`crate::fx::StubModel`).

use crate::fx::ModelEntry;

pub mod amp; // X041l (family F12: AMP AMP2 DRV DRV2)
pub mod combo; // X041g (family F7: D/RV CR/R FL/R D/CR D/FL MODD)
pub mod delay; // X041d (family F4: DLY, 3TAP, 4TAP)
pub mod dynfx; // X041h (family F8: DES DES2 WAVD LIM CMB CMB2)
pub mod enhance; // X041k (family F11: ENH ENH2 EXC EXC2 IMG EDI SON)
pub mod filtpitch; // X041f (family F6: FILT ROTA PAN SUB PIT PIT2)
pub mod geq; // X040 reference (family F1: X041a)
pub mod modulation; // X041e (family F5: CRS FLNG PHAS DIMC)
pub mod pultec; // X041i (family F9: P1A P1A2 PQ5 PQ5S)
pub mod reverb; // X041b (family F2: Lexicon-style reverbs)
pub mod vcomp; // X041j (family F10: vintage compressors)
pub mod vintage; // X041c (family F3: VREV VRM GATE RVRS)

/// Every implemented FX type (see the module docs). One line per model.
pub static MODELS: &[ModelEntry] = &[
    geq::GEQ,         // X040
    geq::GEQ2,        // X040
    reverb::HALL,     // X041b
    reverb::AMBI,     // X041b
    reverb::RPLT,     // X041b
    reverb::ROOM,     // X041b
    reverb::CHAM,     // X041b
    reverb::PLAT,     // X041b
    geq::TEQ,         // X041a
    geq::TEQ2,        // X041a
    vcomp::FAC,       // X041j
    vcomp::FAC1M,     // X041j
    vcomp::FAC2,      // X041j
    vcomp::LEC,       // X041j
    vcomp::LEC2,      // X041j
    vcomp::ULC,       // X041j
    vcomp::ULC2,      // X041j
    delay::DLY,       // X041d
    delay::THREE_TAP, // X041d
    delay::FOUR_TAP,  // X041d
    dynfx::DES,       // X041h
    dynfx::DES2,      // X041h
    dynfx::WAVD,      // X041h
    dynfx::LIM,       // X041h
    dynfx::CMB,       // X041h
    dynfx::CMB2,      // X041h
    vintage::VREV,    // X041c
    vintage::VRM,     // X041c
    vintage::GATE,    // X041c
    vintage::RVRS,    // X041c
    modulation::CRS,  // X041e
    modulation::FLNG, // X041e
    modulation::PHAS, // X041e
    modulation::DIMC, // X041e
    pultec::P1A,      // X041i
    pultec::P1A2,     // X041i
    pultec::PQ5,      // X041i
    pultec::PQ5S,     // X041i
    filtpitch::FILT,  // X041f
    filtpitch::ROTA,  // X041f
    filtpitch::PAN,   // X041f
    filtpitch::SUB,   // X041f
    filtpitch::PIT,   // X041f
    filtpitch::PIT2,  // X041f
    amp::AMP,         // X041l
    amp::AMP2,        // X041l
    amp::DRV,         // X041l
    amp::DRV2,        // X041l
    combo::DRV,       // X041g
    combo::CRR,       // X041g
    combo::FLR,       // X041g
    combo::DCR,       // X041g
    combo::DFL,       // X041g
    combo::MODD,      // X041g
    enhance::ENH,     // X041k
    enhance::ENH2,    // X041k
    enhance::EXC,     // X041k
    enhance::EXC2,    // X041k
    enhance::IMG,     // X041k
    enhance::EDI,     // X041k
    enhance::SON,     // X041k
];
