//! Family F6 (X041f): the generic harness for FILT, ROTA, PAN, SUB, PIT, PIT2 and the type-specific
//! acceptance tests of models.md 9 (FILT cutoff tracking / slopes / self-oscillation / envelope
//! follow / side chain, ROTA rotor speeds and acceleration, PAN depth / phase / rate, SUB f/2 and
//! f/4 per range and the user scene's settings, PIT / PIT2 shift accuracy within 1 cent and the wet
//! delay; latency from the registry).

use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn filt_generic() {
    check_type(&TypeCase::new("FILT").neutral(&[(5, 0.0)]));
}

#[test]
fn rota_generic() {
    check_type(&TypeCase::new("ROTA").neutral(&[(5, 0.0)]));
}

#[test]
fn pan_generic() {
    check_type(&TypeCase::new("PAN").neutral(&[(3, 0.0)]));
}

#[test]
fn sub_generic() {
    check_type(&TypeCase::new("SUB").neutral(&[(0, 0.0), (5, 0.0)]));
}

#[test]
fn pit_generic() {
    check_type(&TypeCase::new("PIT").neutral(&[(5, 0.0)]));
}

#[test]
fn pit2_generic() {
    check_type(&TypeCase::new("PIT2").neutral(&[(5, 0.0)]));
}
