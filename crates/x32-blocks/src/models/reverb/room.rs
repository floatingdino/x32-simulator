//! `ROOM` (Room Reverb, Lexicon 480L room \[M]): 8-line FDN with a short, strongly diffused early field and
//! the Lexicon "pre-echoes": two recirculating echo lines (EcLeft/EcRight time, EcFbL/EcFbR feedback,
//! negative = phase-inverted) that are heard and also feed the tail. Forked from WING `ROOM`
//! (`fx_reverb/room.rs` @ 957b406: identical parameter set plus `Level`).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | PreDelay | 0..200 ms | pre-delay (echoes count from its end) |
//! | 1 | Decay | 0.3..29 s | mid T60 |
//! | 2 | Size | 4..76 m | size scale `size/50` (lines 30..105 ms at 50 m) |
//! | 3 | Damping | 1..20 kHz | HF T60 = 0.35 x Decay above it |
//! | 4 | Diffusion | 0..100 % | diffusion `/100` |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6/7 | LoCut / HiCut | Hz | wet output filters |
//! | 8 | BassMult | 0.25..4 | LF T60 multiplier below 700 Hz |
//! | 9 | Spread | 0..50 | build-up duration `/50` |
//! | 10 | Shape | 0..250 | build-up shape `/250` |
//! | 11 | Spin | 0..100 % | LFO rate 0.05..2.0 Hz |
//! | 12/13 | EcLeft / EcRight | 0..1200 ms | echo delay |
//! | 14/15 | EcFbL / EcFbR | -100..+100 % | echo recirculation (clamped to +-98 %) |
//!
//! Echo output level is fixed at [`ECHO_LEVEL`] with half of it fed into the tail \[I] (no level control).

use super::core::{Character, CoreParams, Echo};
use super::{db_gain, get, ReverbSpec};
use crate::fx::ParamBank;

/// Echo output level (fixed, linear).
pub const ECHO_LEVEL: f32 = 0.3;

pub const CHARACTER: Character = Character {
    line_ms: (30.0, 105.0),
    max_scale: 76.0 / 50.0,
    loop_ap_ms: (1.3, 5.3),
    loop_ap_gain: 0.65,
    diffuser_ms: [0.97, 1.83, 3.11, 4.73],
    diffuser_gain: 0.75,
    xover_hz: 700.0,
    hf_ratio: 0.35,
    mod_depth_ms: 0.12,
    er_window_ms: (3.0, 70.0),
    max_echo_s: 1.2,
    echo_feedback: true,
    tail_gain: 1.0,
};

/// The parameters ROOM, RPLT and CHAM share (positions 0..=9, 11), with `scale` from `size_to_scale`.
pub(crate) fn common(b: &ParamBank, size_max: f32, size_to_scale: fn(f32) -> f32) -> CoreParams {
    CoreParams {
        pre_ms: get(b, 0, 0.0, 200.0),
        decay_s: get(b, 1, 0.3, 29.0),
        scale: size_to_scale(get(b, 2, 4.0, size_max)),
        damp_hz: get(b, 3, 1000.0, 20_000.0),
        diffusion: get(b, 4, 0.0, 100.0) / 100.0,
        out_gain: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        hc_hz: get(b, 7, 200.0, 20_000.0),
        bass_mult: get(b, 8, 0.25, 4.0),
        spread: get(b, 9, 0.0, 50.0) / 50.0,
        mod_rate_hz: 0.05 + 1.95 * get(b, 11, 0.0, 100.0) / 100.0,
        mod_depth: 1.0,
        tail_level: 1.0,
        ..CoreParams::default()
    }
}

/// Recirculating echoes from positions 12..=15 at `level`.
pub(crate) fn echoes(b: &ParamBank, level: f32) -> [Echo; 2] {
    [0, 1].map(|c| Echo {
        time_ms: get(b, 12 + c, 0.0, 1200.0),
        feedback: get(b, 14 + c, -100.0, 100.0) / 100.0,
        level,
    })
}

fn map(b: &ParamBank) -> CoreParams {
    CoreParams {
        shape: get(b, 10, 0.0, 250.0) / 250.0,
        er_level: 0.5,
        echo: echoes(b, ECHO_LEVEL),
        echo_to_tail: 0.5,
        ..common(b, 76.0, |s| s / 50.0)
    }
}

pub static SPEC: ReverbSpec = ReverbSpec {
    token: "ROOM",
    character: CHARACTER,
    map,
};
