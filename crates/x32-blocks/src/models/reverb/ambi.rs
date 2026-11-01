//! `AMBI` (Ambience, Lexicon 480L ambience \[M]): a short, dense early-reflection field with a controllable
//! tail, to add space without an audible reverb. 8-line FDN with short lines; the ER field is front-loaded
//! and always present, TailGain scales the FDN tail. Forked from WING `AMBI` (`fx_reverb/ambi.rs` @ 957b406).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | PreDelay | 0..200 ms | pre-delay |
//! | 1 | Decay | 0.2..7.3 s | mid T60 (no bass multiplier: LF = mid) |
//! | 2 | Size | 2..100 | size scale 0.3..1 (lines 10..42 ms at 100, ER window 2..40 ms) |
//! | 3 | Damping | 1..20 kHz | HF T60 = 0.35 x Decay above it |
//! | 4 | Diffusion | 1..30 | diffusion `(d-1)/29` |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6/7 | LoCut / HiCut | Hz | wet output filters |
//! | 8 | Mod | 0..100 % | LFO rate 0.05..2.5 Hz |
//! | 9 | TailGain | 0..100 % | tail level `/100` |

use super::core::{Character, CoreParams};
use super::{db_gain, get, ReverbSpec};
use crate::fx::ParamBank;

pub const CHARACTER: Character = Character {
    line_ms: (10.0, 42.0),
    max_scale: 1.0,
    loop_ap_ms: (0.9, 3.7),
    loop_ap_gain: 0.65,
    diffuser_ms: [0.53, 1.07, 1.79, 2.71],
    diffuser_gain: 0.75,
    xover_hz: 500.0,
    hf_ratio: 0.35,
    mod_depth_ms: 0.08,
    er_window_ms: (2.0, 40.0),
    max_echo_s: 0.0,
    echo_feedback: false,
    tail_gain: 1.0,
};

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        pre_ms: get(b, 0, 0.0, 200.0),
        decay_s: get(b, 1, 0.2, 7.3),
        scale: 0.3 + 0.7 * (get(b, 2, 2.0, 100.0) - 2.0) / 98.0,
        damp_hz: get(b, 3, 1000.0, 20_000.0),
        diffusion: (get(b, 4, 1.0, 30.0) - 1.0) / 29.0,
        out_gain: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        hc_hz: get(b, 7, 200.0, 20_000.0),
        mod_rate_hz: 0.05 + 2.45 * get(b, 8, 0.0, 100.0) / 100.0,
        tail_level: get(b, 9, 0.0, 100.0) / 100.0,
        bass_mult: 1.0,
        shape: 0.1,
        spread: 1.0,
        mod_depth: 1.0,
        er_level: 0.8,
        ..CoreParams::default()
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "AMBI",
    character: CHARACTER,
    map,
};
