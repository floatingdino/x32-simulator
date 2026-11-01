//! `VREV` (Vintage Reverb, EMT 250 \[M]\[M32]): 8 long, chorused FDN lines with in-loop allpasses, separate
//! bass / mid / treble decay, front or rear output taps. Forked from WING `V-REV` (`fx_reverb/vintage.rs`
//! @ 957b406, same parameter set). X32 changes: `Level`; `Mod` is the modulation *depth* (WING: rate);
//! `Vintage` replaces WING `trans` and switches the whole EMT character (input transformer, the 12 kHz
//! band-limit of the unit and its noise floor) instead of an output transformer only, so with `Vintage`
//! OFF the 10..20 kHz HI CUT range is fully usable.
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | PreDelay | 0..120 ms | pre-delay |
//! | 1 | Decay | 0.4..4.5 s | mid T60 |
//! | 2 | Mod | 0..100 % | LFO depth `Mod/100` x 0.3 ms at 0.6 Hz (chorused loops) |
//! | 3 | Vintage | OFF/ON | input transformer `tanh(1.8 x)/1.8`, 12 kHz band-limit (input + HI CUT ceiling), -84 dBFS noise floor |
//! | 4 | Output | FRONT/REAR | output tap set: front = core taps + light ER, rear = orthogonal taps, no ER |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6/7 | LoCut / HiCut | 10..500 Hz / 10..20 kHz | wet output filters (12 dB/oct) |
//! | 8 | LoMult | 0.5..2 | LF T60 multiplier below 500 Hz |
//! | 9 | HiMult | 0.25..1 | HF T60 multiplier above 3 kHz |

use super::{VintageParams, VintageSpec};
use crate::fx::ParamBank;
use crate::models::reverb::core::{Character, CoreParams};
use crate::models::reverb::{db_gain, get};

/// HF multiplier corner (Hz).
pub const DAMP_HZ: f32 = 3000.0;
/// EMT 250 audio bandwidth (its published response) \[I].
pub const BANDWIDTH_HZ: f32 = 12_000.0;
/// LFO rate (Hz).
pub const MOD_RATE_HZ: f32 = 0.6;

pub const CHARACTER: Character = Character {
    line_ms: (26.0, 88.0),
    max_scale: 1.0,
    loop_ap_ms: (2.3, 8.9),
    loop_ap_gain: 0.65,
    diffuser_ms: [1.21, 2.37, 3.89, 5.71],
    diffuser_gain: 0.7,
    xover_hz: 500.0,
    hf_ratio: 0.67,
    mod_depth_ms: 0.3,
    er_window_ms: (6.0, 90.0),
    max_echo_s: 0.0,
    echo_feedback: false,
    tail_gain: 1.1,
};

fn map(b: &ParamBank) -> VintageParams {
    let rear = if b.index(4) >= 1 { 1.0 } else { 0.0 };
    let vintage = if b.on(3) { 1.0 } else { 0.0 };
    VintageParams {
        core: CoreParams {
            pre_ms: get(b, 0, 0.0, 120.0),
            scale: 1.0,
            decay_s: get(b, 1, 0.4, 4.5),
            bass_mult: get(b, 8, 0.5, 2.0),
            hf_ratio: Some(get(b, 9, 0.25, 1.0)),
            damp_hz: DAMP_HZ,
            lc_hz: get(b, 6, 10.0, 500.0),
            hc_hz: get(b, 7, 10_000.0, 20_000.0),
            shape: 0.4,
            spread: 0.4,
            diffusion: 0.75,
            mod_rate_hz: MOD_RATE_HZ,
            mod_depth: get(b, 2, 0.0, 100.0) / 100.0,
            er_level: 0.25 * (1.0 - rear),
            tail_level: 1.0,
            rear,
            out_gain: db_gain(get(b, 5, -12.0, 12.0)),
            ..CoreParams::default()
        },
        input: 1.0,
        xformer: vintage,
        band_limit: vintage,
        noise: vintage,
    }
}

pub static SPEC: VintageSpec = VintageSpec {
    token: "VREV",
    character: CHARACTER,
    bandwidth_hz: BANDWIDTH_HZ,
    map,
};
