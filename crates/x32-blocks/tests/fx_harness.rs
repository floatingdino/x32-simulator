//! The generic FX harness (X040, `x32_blocks::fx::harness`) on the reference models (GEQ stereo,
//! GEQ2 through the generic Dual wrapper) and on the pass-through stub every other type runs
//! until its family task lands (so the harness itself is exercised on all 61 types).

use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase};
use x32_blocks::fx::{Registry, TypeSpec};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn geq_passes_the_generic_harness() {
    // all bands and the level at 0 dB (the defaults) are bit-exact dry
    check_type(&TypeCase::new("GEQ").neutral(&[]));
}

#[test]
fn geq2_passes_the_generic_harness() {
    check_type(&TypeCase::new("GEQ2").neutral(&[]));
}

#[test]
fn every_stub_passes_the_generic_harness() {
    for s in TypeSpec::all() {
        if !Registry::is_implemented(s.number) {
            check_type(&TypeCase::new(s.token).neutral(&[]));
        }
    }
}
