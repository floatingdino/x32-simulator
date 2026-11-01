//! `PLAT` (Plate Reverb, Lexicon PCM-70 plate \[M32]): bright, modulated plate with an explicit bass
//! crossover. No WING model has this reference; its control set is exactly the WING `BPLATE`'s
//! (`fx_reverb/plate.rs` `BPLATE_SPEC` @ 957b406: size, decay, bass mult + crossover, mod depth / speed),
//! whose voicing is forked here \[I]: 16 lines of 16..60 ms at size 100, deep chorus-like line modulation,
//! HF ratio 0.45, a short low-level ER (plate attack).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | PreDelay | 0..200 ms | pre-delay |
//! | 1 | Decay | 0.5..10 s | mid T60 |
//! | 2 | Size | 2..100 | size scale 0.25..1 |
//! | 3 | Damping | 1..20 kHz | HF T60 = 0.45 x Decay above it |
//! | 4 | Diffusion | 1..30 | diffusion `(d-1)/29` |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6/7 | LoCut / HiCut | Hz | wet output filters |
//! | 8 | BassMult | 0.5..2 | LF T60 multiplier below Xover |
//! | 9 | Xover | 10..500 Hz | bass-multiplier crossover |
//! | 10 | ModDepth | 1..50 | LFO depth `d/20` x 0.35 ms (limited to half the shortest line) |
//! | 11 | ModSpeed | 0..100 | LFO rate 0.05..2.5 Hz |

use super::core::{Character, CoreParams};
use super::{db_gain, get, ReverbSpec};
use crate::fx::ParamBank;

pub const CHARACTER: Character = Character {
    line_ms: (16.0, 60.0),
    max_scale: 1.0,
    loop_ap_ms: (1.3, 5.1),
    loop_ap_gain: 0.65,
    diffuser_ms: [1.13, 2.71, 6.11, 8.93],
    diffuser_gain: 0.75,
    xover_hz: 217.0,
    hf_ratio: 0.45,
    mod_depth_ms: 0.35,
    er_window_ms: (0.5, 10.0),
    max_echo_s: 0.0,
    echo_feedback: false,
    tail_gain: 1.0,
};

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        pre_ms: get(b, 0, 0.0, 200.0),
        decay_s: get(b, 1, 0.5, 10.0),
        scale: 0.25 + 0.75 * (get(b, 2, 2.0, 100.0) - 2.0) / 98.0,
        damp_hz: get(b, 3, 1000.0, 20_000.0),
        diffusion: (get(b, 4, 1.0, 30.0) - 1.0) / 29.0,
        out_gain: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        hc_hz: get(b, 7, 200.0, 20_000.0),
        bass_mult: get(b, 8, 0.5, 2.0),
        xover_hz: get(b, 9, 10.0, 500.0),
        mod_depth: get(b, 10, 1.0, 50.0) / 20.0,
        mod_rate_hz: 0.05 + 2.45 * get(b, 11, 0.0, 100.0) / 100.0,
        shape: 0.2,
        spread: 0.3,
        er_level: 0.1,
        tail_level: 1.0,
        ..CoreParams::default()
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "PLAT",
    character: CHARACTER,
    map,
};
