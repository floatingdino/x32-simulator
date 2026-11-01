//! FX family F2 (X041b): the Lexicon-480L-style reverbs `HALL`, `AMBI`, `RPLT`, `ROOM`, `CHAM` and the
//! PCM-70-style `PLAT`, all on the shared FDN engine in [`core`] (design, sources and RT notes there).
//!
//! Forked from wing-simulator wing-blocks `models/fx_reverb/{core,hall,ambi,plate,room,chamber}.rs` @ 957b406:
//! the WING HALL / AMBI / ROOM / CHAMBER / PLATE (= X32 RPLT) have the same hardware reference and (nearly)
//! the same parameter sets (docs/research/models.md 8.1 and 10); X32 `PLAT` takes the WING BPLATE parameter
//! set and voicing (identical controls: crossover, mod depth / speed). Owner: X041b.
//!
//! Every type outputs the **wet** signal only (X32 reverbs have no mix control; they run as send effects or
//! as 100 % wet inserts). Parameters are the schema's (`data/schema/x32.json`, positions 0-based):
//!
//! | type | lines | file | positions |
//! |---|---|---|---|
//! | `HALL` | 16 | [`hall`] | PreDelay Decay Size Damping Diffusion(1..30) Level LoCut HiCut BassMult Spread Shape ModSpeed |
//! | `AMBI` | 8 | [`ambi`] | PreDelay Decay Size Damping Diffusion(1..30) Level LoCut HiCut Mod TailGain |
//! | `RPLT` | 16 | [`rplt`] | PreDelay Decay Size(4..39) Damping Diffusion(0..100) Level LoCut HiCut BassMult Spread Attack Spin EcLeft EcRight EcFbL EcFbR |
//! | `ROOM` | 8 | [`room`] | PreDelay Decay Size(4..76) Damping Diffusion(0..100) Level LoCut HiCut BassMult Spread Shape Spin EcLeft EcRight EcFbL EcFbR |
//! | `CHAM` | 8 | [`cham`] | as ROOM, then ERLeft ERRight (0..500 ms) ERLvlL ERLvlR (0..100 %) |
//! | `PLAT` | 16 | [`plat`] | PreDelay Decay Size Damping Diffusion(1..30) Level LoCut HiCut BassMult Xover ModDepth ModSpeed |
//!
//! Common mappings (\[I] = inferred, no X32 measurement yet; X062 records hardware IRs): `Decay` = mid-band
//! T60 (s, Jot absorbent gains, measured within 10 %: tests); `BassMult` = T60 multiplier below the type's
//! crossover (`PLAT`: `Xover`); `Damping` = frequency above which the T60 falls to the type's HF ratio x
//! `Decay`; `LoCut` / `HiCut` = 12 dB/oct (Butterworth, -3 dB at the set frequency) filters on the wet
//! output; `PreDelay` delays the whole wet signal (echoes and reflections count from its end); `Shape` /
//! `Spread` (/ `Attack`) = Lexicon envelope and duration of the build-up (ER tap bank feeding the tail);
//! `Diffusion` = input diffusion; `ModSpeed` / `Spin` / `Mod` = LFO rate of the modulated FDN lines;
//! `Level` = output gain (dB).
//!
//! Memory: every buffer is allocated at construction (`fs`-dependent, ~0.5-1.2 MB per instance at 48 kHz);
//! the large ones live in an [`crate::fx::ArenaStorage`], so in the rack the six types (and every other
//! arena user) of one FX slot share one [`crate::fx::SlotArena`] sized for the largest.

pub mod ambi;
pub mod cham;
pub mod core;
pub mod hall;
pub mod plat;
pub mod room;
pub mod rplt;

use self::core::{Character, CoreParams, ReverbCore};
use crate::fx::{Build, FxModel, ModelEntry, ParamBank, SlotArena, TypeSpec};

/// Static description of one X32 reverb type.
pub struct ReverbSpec {
    /// Schema token.
    pub token: &'static str,
    pub character: Character,
    /// Staged parameters (engineering units, schema positions) to core parameters.
    pub map: fn(&ParamBank) -> CoreParams,
}

/// An X32 reverb type on an `N`-line core.
pub struct Reverb<const N: usize> {
    spec: &'static ReverbSpec,
    params: ParamBank,
    core: ReverbCore<N>,
}

impl<const N: usize> Reverb<N> {
    /// The type of `spec` at `fs`, defaults loaded and applied. Allocates (control thread).
    pub fn new(spec: &'static ReverbSpec, fs: f64) -> Self {
        let ts = TypeSpec::by_token(spec.token).expect("reverb type in the schema");
        let mut r = Self {
            spec,
            params: ParamBank::new(ts),
            core: ReverbCore::new(spec.character, fs),
        };
        r.apply();
        r.core.reset();
        r
    }

    /// Core parameters the staged values map to.
    pub fn core_params(&self) -> CoreParams {
        (self.spec.map)(&self.params)
    }

    pub fn core(&self) -> &ReverbCore<N> {
        &self.core
    }

    pub fn core_mut(&mut self) -> &mut ReverbCore<N> {
        &mut self.core
    }

    fn apply(&mut self) {
        let p = (self.spec.map)(&self.params);
        self.core.set_params(&p);
    }
}

impl<const N: usize> FxModel for Reverb<N> {
    fn load_defaults(&mut self) {
        self.params.load_defaults();
    }

    fn set_param(&mut self, pos: u16, value: f32) {
        self.params.set(pos, value);
    }

    fn param(&self, pos: u16) -> Option<f32> {
        self.params.param(pos)
    }

    fn commit(&mut self) {
        if self.params.take_dirty() != 0 {
            self.apply();
        }
    }

    fn reset(&mut self) {
        self.core.reset();
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.core.process(l, r);
    }

    fn arena_len(&self) -> usize {
        self.core.arena_len()
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the arena at a time).
        unsafe { self.core.attach_arena(arena) }
    }
}

/// Staged value of `pos` clamped to `lo..=hi` (the pipeline delivers in-range values; this guards the
/// mappings against anything else).
#[inline]
pub(crate) fn get(b: &ParamBank, pos: u16, lo: f32, hi: f32) -> f32 {
    b.get(pos).clamp(lo, hi)
}

/// dB to linear gain.
#[inline]
pub(crate) fn db_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Registry entry of `HALL` (16 lines).
pub const HALL: ModelEntry = ModelEntry {
    token: "HALL",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<16>::new(&hall::SPEC, fs))),
};
/// Registry entry of `AMBI` (8 lines).
pub const AMBI: ModelEntry = ModelEntry {
    token: "AMBI",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<8>::new(&ambi::SPEC, fs))),
};
/// Registry entry of `RPLT` (16 lines).
pub const RPLT: ModelEntry = ModelEntry {
    token: "RPLT",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<16>::new(&rplt::SPEC, fs))),
};
/// Registry entry of `ROOM` (8 lines).
pub const ROOM: ModelEntry = ModelEntry {
    token: "ROOM",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<8>::new(&room::SPEC, fs))),
};
/// Registry entry of `CHAM` (8 lines).
pub const CHAM: ModelEntry = ModelEntry {
    token: "CHAM",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<8>::new(&cham::SPEC, fs))),
};
/// Registry entry of `PLAT` (16 lines).
pub const PLAT: ModelEntry = ModelEntry {
    token: "PLAT",
    build: Build::Stereo(|fs, _| Box::new(Reverb::<16>::new(&plat::SPEC, fs))),
};

/// The six types of this family, by token.
pub const TOKENS: [&str; 6] = ["HALL", "AMBI", "RPLT", "ROOM", "CHAM", "PLAT"];
