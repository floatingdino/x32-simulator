//! `RPLT` (Rich Plate Reverb, Lexicon 480L plate \[M]): Lexicon-style plate with recirculating pre-echoes.
//! Forked from WING `PLATE` (`fx_reverb/plate.rs` `PLATE_SPEC` @ 957b406: same controls, Size 4..39 here).
//!
//! A mechanical plate has no discrete early reflections: the echo density reaches its maximum within a few
//! ms and the tail is bright and smooth. The core is configured as a plate: 16 short FDN lines (14..52 ms
//! at scale 1), Dattorro-length input diffusers at high gain, strong in-loop allpasses, an ER window of
//! only 0.5..15 ms at low level (the "attack" of the build-up) and a high HF ratio (0.5, bright decay).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0..=9, 11 | as `ROOM` | | Size 4..39 m: scale `(size+16)/56` (0.36..0.98); crossover 600 Hz |
//! | 10 | Attack | 0..100 | onset sharpness: build-up shape `0.7 (1 - attack/100)` (100 = explosive) |
//! | 12..=15 | EcLeft EcRight EcFbL EcFbR | | pre-echoes as `ROOM` (fixed level 0.3, half into the tail) |

use super::core::{Character, CoreParams};
use super::room::{common, echoes, ECHO_LEVEL};
use super::{get, ReverbSpec};
use crate::fx::ParamBank;

/// Dattorro's input diffuser lengths (142, 107, 379, 277 samples at 29.761 kHz) in ms.
pub const DATTORRO_DIFF_MS: [f32; 4] = [4.77, 3.60, 12.73, 9.31];

pub const CHARACTER: Character = Character {
    line_ms: (14.0, 52.0),
    max_scale: 55.0 / 56.0,
    loop_ap_ms: (1.1, 4.3),
    loop_ap_gain: 0.7,
    diffuser_ms: DATTORRO_DIFF_MS,
    diffuser_gain: 0.72,
    xover_hz: 600.0,
    hf_ratio: 0.5,
    mod_depth_ms: 0.15,
    er_window_ms: (0.5, 15.0),
    max_echo_s: 1.2,
    echo_feedback: true,
    tail_gain: 1.0,
};

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        shape: 0.7 * (1.0 - get(b, 10, 0.0, 100.0) / 100.0),
        er_level: 0.15,
        echo: echoes(b, ECHO_LEVEL),
        echo_to_tail: 0.5,
        ..common(b, 39.0, |s| (s + 16.0) / 56.0)
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "RPLT",
    character: CHARACTER,
    map,
};
