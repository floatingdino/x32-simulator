//! X32 processing blocks (gate, dynamics, EQ, insert, ...) and the effect models.
//!
//! Stub (X001); blocks are built on `x32-dsp` in later tasks.
//!
//! - [`eq`]: channel 4-band and bus / main / matrix 6-band EQ (X033).

pub mod eq;

pub mod dynamics;
pub mod gate;
pub mod input;
pub mod key;
pub mod lowcut;

/// Number of FX slots on the X32.
pub const FX_SLOTS: usize = 8;

#[cfg(test)]
mod tests {
    #[test]
    fn fx_slots() {
        assert_eq!(super::FX_SLOTS, 8);
    }
}
