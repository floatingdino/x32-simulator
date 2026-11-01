//! `CHAM` (Chamber Reverb, Lexicon 480L chamber \[M]): an echo chamber's fast, very dense build-up and even
//! decay. 8-line FDN with strong in-loop diffusion; the reflections are two plain delayed taps (ERLeft /
//! ERRight 0..500 ms after the pre-delay) at ERLvlL / ERLvlR, heard and fed into the tail. Forked from
//! WING `CHAMBER` (`fx_reverb/chamber.rs` @ 957b406; X32 has 0..500 ms reflection times and % levels).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0..=11 | as `ROOM` | | (Size 4..76 m, scale `size/50`; HF T60 0.4 x Decay; crossover 500 Hz) |
//! | 12/13 | ERLeft / ERRight | 0..500 ms | reflection delay |
//! | 14/15 | ERLvlL / ERLvlR | 0..100 % | reflection level `REFL_GAIN x %/100` (half of it also into the tail) |

use super::core::{Character, CoreParams, Echo};
use super::room::common;
use super::{get, ReverbSpec};
use crate::fx::ParamBank;

/// Reflection level at 100 % (linear) \[I].
pub const REFL_GAIN: f32 = 0.5;

pub const CHARACTER: Character = Character {
    line_ms: (26.0, 90.0),
    max_scale: 76.0 / 50.0,
    loop_ap_ms: (1.7, 6.7),
    loop_ap_gain: 0.7,
    diffuser_ms: [1.13, 2.29, 3.53, 5.41],
    diffuser_gain: 0.75,
    xover_hz: 500.0,
    hf_ratio: 0.4,
    mod_depth_ms: 0.1,
    er_window_ms: (3.0, 60.0),
    max_echo_s: 0.5,
    echo_feedback: false,
    tail_gain: 1.0,
};

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        shape: get(b, 10, 0.0, 250.0) / 250.0,
        er_level: 0.4,
        echo: [0, 1].map(|c| Echo {
            time_ms: get(b, 12 + c, 0.0, 500.0),
            feedback: 0.0,
            level: REFL_GAIN * get(b, 14 + c, 0.0, 100.0) / 100.0,
        }),
        echo_to_tail: 0.5,
        ..common(b, 76.0, |s| s / 50.0)
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "CHAM",
    character: CHARACTER,
    map,
};
