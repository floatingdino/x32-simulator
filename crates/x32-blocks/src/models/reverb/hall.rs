//! `HALL` (Hall Reverb, Lexicon 480L hall \[M]): large, smooth algorithmic hall. 16-line FDN, long dense
//! build-up, gentle modulation. Forked from WING `HALL` (`fx_reverb/hall.rs` @ 957b406: same 11 controls
//! plus the X32 `Level`).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | PreDelay | 0..200 ms | pre-delay |
//! | 1 | Decay | 0.2..5 s | mid T60 |
//! | 2 | Size | 2..100 | size scale 0.25..1 (lines 34..110 ms at 100, ER window) |
//! | 3 | Damping | 1..20 kHz | HF T60 = 0.3 x Decay above it |
//! | 4 | Diffusion | 1..30 | diffusion `(d-1)/29` |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6/7 | LoCut / HiCut | 10..500 / 200..20k Hz | wet output filters |
//! | 8 | BassMult | 0.5..2 | LF T60 multiplier below 600 Hz |
//! | 9 | Spread | 0..50 | build-up duration `/50` |
//! | 10 | Shape | 0..250 | build-up shape `/250` |
//! | 11 | ModSpeed | 0..100 | LFO rate 0.05..2.5 Hz |

use super::core::{Character, CoreParams};
use super::{db_gain, get, ReverbSpec};
use crate::fx::ParamBank;

pub const CHARACTER: Character = Character {
    line_ms: (34.0, 110.0),
    max_scale: 1.0,
    loop_ap_ms: (2.1, 7.9),
    loop_ap_gain: 0.6,
    diffuser_ms: [1.43, 2.61, 4.37, 6.83],
    diffuser_gain: 0.72,
    xover_hz: 600.0,
    hf_ratio: 0.3,
    mod_depth_ms: 0.25,
    er_window_ms: (8.0, 160.0),
    max_echo_s: 0.0,
    echo_feedback: false,
    tail_gain: 1.1,
};

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        pre_ms: get(b, 0, 0.0, 200.0),
        decay_s: get(b, 1, 0.2, 5.0),
        scale: 0.25 + 0.75 * (get(b, 2, 2.0, 100.0) - 2.0) / 98.0,
        damp_hz: get(b, 3, 1000.0, 20_000.0),
        diffusion: (get(b, 4, 1.0, 30.0) - 1.0) / 29.0,
        out_gain: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        hc_hz: get(b, 7, 200.0, 20_000.0),
        bass_mult: get(b, 8, 0.5, 2.0),
        spread: get(b, 9, 0.0, 50.0) / 50.0,
        shape: get(b, 10, 0.0, 250.0) / 250.0,
        mod_rate_hz: 0.05 + 2.45 * get(b, 11, 0.0, 100.0) / 100.0,
        mod_depth: 1.0,
        er_level: 0.35,
        tail_level: 1.0,
        ..CoreParams::default()
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "HALL",
    character: CHARACTER,
    map,
};
