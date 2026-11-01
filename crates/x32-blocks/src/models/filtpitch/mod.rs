//! FX family F6 (X041f): `FILT` (Mood Filter), `ROTA` (Rotary Speaker), `PAN` (Tremolo / Panner),
//! `SUB` (Sub Octaver, dual), `PIT` (Stereo Pitch Shifter) and `PIT2` (Dual Pitch Shifter).
//!
//! Forked from wing-simulator wing-blocks @ 957b406 with the same hardware references
//! (docs/research/wing-reuse.md 5): `models/fx_mod.rs` (`MOOD`, `ROTARY`, `PANNER`) and
//! `models/fx_pitch.rs` (`SUB`, `PITCH`, `D-PITCH`); the shared pitch voice engine is
//! `x32_dsp::pitch` (X030). Parameter lists, ranges and order: `data/schema/x32.json` through
//! [`crate::fx::TypeSpec`] (positions 0-based); behaviour: docs/research/models.md 8.5.
//!
//! | type | topology | module | positions | latency |
//! |---|---|---|---|---|
//! | `FILT` | stereo (side-chain: L processed, R = envelope key) | [`mood`] | Speed Depth Reso Base Mode Mix Wave Phase EnvMod Attack Release Drive 4-Pole SideChain | 0 |
//! | `ROTA` | stereo (mono sum -> two mics) | [`rotary`] | LoSpeed HiSpeed Accel Distance Balance Mix Stop Fast | 0 |
//! | `PAN` | stereo | [`panner`] | Speed Phase Wave Depth EnvSpd EnvDepth Attack Hold Release | 0 |
//! | `SUB` | dual (`Split(5)`) | [`sub`] half | On Range Dry Oct1 Oct2 (A, then B) | 0 |
//! | `PIT` | stereo | [`pitch`] | Semi Cent Delay LoCut HiCut Mix | 0 (wet delay = Delay + window) |
//! | `PIT2` | stereo (two voices from the mono sum) | [`pitch`] | Semi1 Cent1 Delay1 Gain1 Pan1 Mix Semi2 Cent2 Delay2 Gain2 Pan2 HiCut | 0 (as PIT) |
//!
//! **Latency.** No type delays its *dry* signal, so every model reports `latency() = 0` (and the
//! registry's `max_latency` is 0). The pitch shifters' wet voice is delayed by their `Delay`
//! parameter plus the shifter window (user-visible, like a harmonizer's own delay;
//! [`pitch::StereoPitch::wet_delay_range`]); `ROTA`'s wet signal by 1 ms plus the Doppler swing.
//! X32 does not report FX latency (signal-flow.md 9 \[I]).
//!
//! **Memory.** `PIT` / `PIT2` keep their delay lines (500 ms + shifter window, ~0.26 / 0.13 MB
//! at 48 kHz) in an [`crate::fx::ArenaStorage`], so in an FX 1-4 slot they share the slot arena
//! with the reverbs / delays (fx-framework.md 6). The other types are small (< 2 kB of lines).
//!
//! Every type passes the generic harness (`tests/fx_filtpitch.rs`): mix 0 % (`FILT`, `ROTA`,
//! `PIT`, `PIT2`), depth 0 % (`PAN`) or both halves off (`SUB`) is bit-exact dry.

pub mod mood;
pub mod panner;
pub mod pitch;
pub mod rotary;
pub mod sub;

use crate::fx::{Build, HalfMap, ModelEntry};

/// Parameter glide time constant (mix, depth, gains).
pub(crate) const GLIDE_S: f64 = 0.02;

/// Per-sample one-pole glide towards a target (Wing `Lag`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lag {
    pub v: f32,
    pub t: f32,
    a: f32,
}

impl Lag {
    pub const fn new(v: f32) -> Self {
        Self { v, t: v, a: 1.0 }
    }

    pub fn set_tau(&mut self, tau_s: f64, fs: f64) {
        self.a = (1.0 - x32_dsp::smooth::one_pole_coeff(tau_s, fs)) as f32;
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.v += self.a * (self.t - self.v);
        self.v
    }

    pub fn snap(&mut self) {
        self.v = self.t;
    }

    /// Land exactly on the target once within float noise (no denormal tails, exact bypass).
    pub fn settle(&mut self) {
        if (self.t - self.v).abs() < 1e-7 {
            self.v = self.t;
        }
    }
}

#[inline]
pub(crate) fn wrap(x: f64) -> f64 {
    x - x.floor()
}

/// A frequency parameter clamped to `lo..=hi` and below 0.45 fs.
pub(crate) fn hz(v: f32, lo: f32, hi: f32, fs: f64) -> f64 {
    v.clamp(lo, hi).min((fs * 0.45) as f32) as f64
}

/// Butterworth Q (12 dB/oct cuts).
pub(crate) const Q_BW: f64 = core::f64::consts::FRAC_1_SQRT_2;

/// Registry entry of `FILT` (Mood Filter).
pub const FILT: ModelEntry = ModelEntry {
    token: "FILT",
    build: Build::Stereo(|fs, _| Box::new(mood::MoodFilter::new(fs))),
};

/// Registry entry of `ROTA` (Rotary Speaker).
pub const ROTA: ModelEntry = ModelEntry {
    token: "ROTA",
    build: Build::Stereo(|fs, _| Box::new(rotary::Rotary::new(fs))),
};

/// Registry entry of `PAN` (Tremolo / Panner).
pub const PAN: ModelEntry = ModelEntry {
    token: "PAN",
    build: Build::Stereo(|fs, _| Box::new(panner::Panner::new(fs))),
};

/// Registry entry of `SUB` (Sub Octaver: two one-channel halves, positions A then B).
pub const SUB: ModelEntry = ModelEntry {
    token: "SUB",
    build: Build::Dual {
        half: |fs, _| Box::new(sub::SubOctaver::new(fs)),
        map: HalfMap::Split(sub::NPAR),
    },
};

/// Registry entry of `PIT` (Stereo Pitch Shifter).
pub const PIT: ModelEntry = ModelEntry {
    token: "PIT",
    build: Build::Stereo(|fs, _| Box::new(pitch::StereoPitch::new(fs))),
};

/// Registry entry of `PIT2` (Dual Pitch Shifter: two voices, one stereo instance).
pub const PIT2: ModelEntry = ModelEntry {
    token: "PIT2",
    build: Build::Stereo(|fs, _| Box::new(pitch::DualPitch::new(fs))),
};

/// The six types of this family, by token.
pub const TOKENS: [&str; 6] = ["FILT", "ROTA", "PAN", "SUB", "PIT", "PIT2"];
