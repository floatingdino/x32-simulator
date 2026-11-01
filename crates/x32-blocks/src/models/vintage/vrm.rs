//! `VRM` (Vintage Room, Quantec QRS \[M]\[M32]): 16-line FDN room with a dense early-reflection pattern,
//! separate L/R first reflections and Freeze. Forked from WING `V-ROOM` (`fx_reverb/vintage.rs` @ 957b406:
//! same parameters; X32 has no `ADD`, Size 2..100 instead of 1..50, Level +-12 dB instead of +-6).
//!
//! | pos | name | range | mapping \[I] |
//! |---|---|---|---|
//! | 0 | RevDelay | 0..200 ms | pre-delay of the whole wet signal (reflections count from its end) |
//! | 1 | Decay | 0.1..20 s | mid T60 |
//! | 2 | Size | 2..100 | size scale `0.2 + 0.8 (size-2)/98` (lines 22..80 ms at 100) |
//! | 3 | Density | 1..30 | diffusion `(d-1)/29` (input diffusers + in-loop allpasses) |
//! | 4 | ERLevel | 0..100 % | ER bank level `/100`, first reflections at 0.6 x that |
//! | 5 | Level | -12..+12 dB | output gain |
//! | 6 | LoMult | 0.1..10 | LF T60 multiplier below 350 Hz |
//! | 7 | HiMult | 0.1..10 | HF T60 multiplier above 2 kHz (*) |
//! | 8/9 | LoCut / HiCut | Hz | wet output filters (HI CUT capped at the 15 kHz bandwidth) |
//! | 10/11 | ERLeft / ERRight | 0..200 ms | first-reflection delay, left / right (plain taps, half fed into the tail) |
//! | 12 | Freeze | OFF/ON | T60 -> 3000 s in every band (loop gain capped just below 1), modulation off (lossless integer line reads), input muted |
//!
//! (*) An HF T60 longer than the mid T60 (`HiMult` > 1) is capped in the top octaves by the interpolation
//! loss of the modulated reads (core). The QRS is essentially unmodulated: a slow, shallow drift only breaks
//! up metallic modes. The unit's bandwidth (15 kHz \[I]) band-limits the input permanently.

use super::{VintageParams, VintageSpec};
use crate::fx::ParamBank;
use crate::models::reverb::core::{Character, CoreParams, Echo};
use crate::models::reverb::{db_gain, get};

/// HF multiplier corner (Hz).
pub const DAMP_HZ: f32 = 2000.0;
/// QRS audio bandwidth \[I].
pub const BANDWIDTH_HZ: f32 = 15_000.0;
/// Freeze T60 (s); the core caps the loop gain just below 1.
pub const FREEZE_T60: f32 = 3000.0;
/// First-reflection level relative to `ERLevel`.
pub const REFL_GAIN: f32 = 0.6;

pub const CHARACTER: Character = Character {
    line_ms: (22.0, 80.0),
    max_scale: 1.0,
    loop_ap_ms: (1.1, 4.3),
    loop_ap_gain: 0.62,
    diffuser_ms: [0.83, 1.57, 2.71, 4.13],
    diffuser_gain: 0.75,
    xover_hz: 350.0,
    hf_ratio: 0.69,
    mod_depth_ms: 0.08,
    er_window_ms: (4.0, 60.0),
    max_echo_s: 0.2,
    echo_feedback: false,
    tail_gain: 1.0,
};

fn map(b: &ParamBank) -> VintageParams {
    let frz = b.on(12);
    let er = get(b, 4, 0.0, 100.0) / 100.0;
    let refl = |pos| Echo {
        time_ms: get(b, pos, 0.0, 200.0),
        feedback: 0.0,
        level: REFL_GAIN * er,
    };
    VintageParams {
        core: CoreParams {
            pre_ms: get(b, 0, 0.0, 200.0),
            scale: 0.2 + 0.8 * (get(b, 2, 2.0, 100.0) - 2.0) / 98.0,
            decay_s: if frz {
                FREEZE_T60
            } else {
                get(b, 1, 0.1, 20.0)
            },
            bass_mult: if frz { 1.0 } else { get(b, 6, 0.1, 10.0) },
            hf_ratio: Some(if frz { 1.0 } else { get(b, 7, 0.1, 10.0) }),
            damp_hz: DAMP_HZ,
            lc_hz: get(b, 8, 10.0, 500.0),
            hc_hz: get(b, 9, 200.0, 20_000.0),
            shape: 0.3,
            spread: 0.5,
            diffusion: (get(b, 3, 1.0, 30.0) - 1.0) / 29.0,
            mod_rate_hz: 0.25,
            // frozen: static lines (the core then reads whole samples: a lossless loop)
            mod_depth: if frz { 0.0 } else { 1.0 },
            er_level: er,
            tail_level: 1.0,
            echo: [refl(10), refl(11)],
            echo_to_tail: 0.5,
            out_gain: db_gain(get(b, 5, -12.0, 12.0)),
            ..CoreParams::default()
        },
        input: if frz { 0.0 } else { 1.0 },
        xformer: 0.0,
        band_limit: 1.0,
        noise: 0.0,
    }
}

pub static SPEC: VintageSpec = VintageSpec {
    token: "VRM",
    character: CHARACTER,
    bandwidth_hz: BANDWIDTH_HZ,
    map,
};
