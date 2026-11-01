//! FX family F7, combination effects (X041g): `D/RV` Delay + Chamber, `CR/R` Chorus + Chamber,
//! `FL/R` Flanger + Chamber, `D/CR` Delay + Chorus, `D/FL` Delay + Flanger, `MODD` Modulation
//! Delay.
//!
//! Composed from the family cores (docs/research/wing-reuse.md 5, "compose"): the X041d delay
//! primitives (`models::delay`: crossfading integer read head `Head`, feedback filters, smoothing),
//! the X041e chorus / flanger engine [`ModDelayCore`] and the X041b FDN [`ReverbCore`] as a small
//! PCM-70-style chamber (8 lines, the geometry of WING `DEL/REV`, wing-blocks
//! `models/fx_reverb/special.rs` @ 957b406, which is also the pattern of the delay-into-reverb send).
//!
//! # Parameters (schema `data/schema/x32.json`, positions 0-based)
//!
//! Enums arrive as indices (`Pattern` into [`PATTERNS`] + cross flag, MODD `Factor` into
//! [`MODD_FACTORS`], `Serial` PAR/SER, `Rtype` AMB/CLUB/HALL).
//!
//! | type | positions |
//! |---|---|
//! | `D/RV` | 0 Time ms, 1 Pattern, 2 FeedHC Hz, 3 Feedback %, 4 X-Feed %, 5 Balance, 6 PreDelay ms, 7 Decay s, 8 Size 2..100, 9 Damp Hz, 10 LoCut Hz, 11 Mix % |
//! | `CR/R` | 0 Speed Hz, 1 Depth %, 2 Delay ms, 3 Phase deg, 4 Wave %, 5 Balance, 6..11 as `D/RV` |
//! | `FL/R` | 0 Speed Hz, 1 Depth %, 2 Delay ms, 3 Phase deg, 4 Feed %, 5 Balance, 6..11 as `D/RV` |
//! | `D/CR` | 0..5 as `D/RV`, 6 Speed, 7 Depth, 8 Delay, 9 Phase, 10 Wave, 11 Mix |
//! | `D/FL` | 0..5 as `D/RV`, 6 Speed, 7 Depth, 8 Delay, 9 Phase, 10 Feed, 11 Mix |
//! | `MODD` | 0 Time ms, 1 Factor, 2 Feedback %, 3 FeedLC Hz, 4 FeedHC Hz, 5 Depth %, 6 Speed Hz, 7 Serial PAR/SER, 8 Rtype, 9 Decay 1..10, 10 Damp Hz, 11 Balance, 12 Mix % |
//!
//! # DSP
//!
//! Every type is "effect A, effect B fed by a blend of the input and A, balance between A and B,
//! dry / wet mix":
//!
//! ```text
//!   x --> A ------------------------------------+-- gA --+
//!   |     |                                     |        +--> wet;  out = (1 - Mix) x + Mix wet
//!   +-----+-- (1 - xf) x + xf A --> B ----------+-- gB --+
//!
//!   (gA, gB) = (min(1, 1 - Balance/100), min(1, 1 + Balance/100))   0 dB both at centre
//!
//!   D/RV, D/CR, D/FL  A = delay, B = chamber / chorus / flanger, xf = X-Feed / 100
//!   CR/R, FL/R        A = chorus / flanger, B = chamber, xf = 1 (series)
//!   MODD              A = chorus(delay), B = reverb, xf = 1 (SER) / 0 (PAR)
//!
//!   delay (D types)   L = Time, R = Time * ratio(Pattern); FeedHC (1-pole LP) in the loop; the X
//!                     patterns cross the feedback (L <- R, R <- L), like DLY Mode X
//!   delay (MODD)      both sides Time * Factor; FeedLC / FeedHC (1-pole) in the loop; the echo
//!                     is read MODD_CHORUS_MS early and passes a chorus centred on MODD_CHORUS_MS
//!                     (Depth = width, Speed = rate, L / R in anti-phase), so the echoes land at
//!                     exactly Time * Factor and only the echoes are modulated
//! ```
//!
//! * Delay times are whole samples (`round(ms * fs / 1000)`, as DLY) and change by crossfading the
//!   read position ([`crate::models::delay::XFADE_S`]); feedback, X-Feed, balance and mix glide
//!   ([`crate::models::delay::SMOOTH_S`]), so does the MODD PAR / SER switch (an X-Feed glide).
//! * After a reset the effects' input (not the dry path) fades in over [`INPUT_ONSET_S`], so a type
//!   switch onto a running signal leaves no step for the delay / echoes / reflections to repeat.
//! * Chorus / flanger: [`ModDelayCore`] at 100 % wet with no LoCut / HiCut (10 Hz / 20 kHz), spread
//!   100 %, both delays = Delay, both widths = Depth; the chorus Wave morphs triangle -> sine as in
//!   CRS, the flanger runs a triangle with Feed in its loop (no loop filters).
//! * Chamber: [`ReverbCore`] with [`CHAMBER`] (WING DEL/REV geometry); Decay = mid T60, Size `s`
//!   -> scale `0.25 + 0.95 (s - 2) / 98`, Damp = HF T60 corner, LoCut 12 dB/oct on the wet,
//!   PreDelay. MODD's AMB / CLUB / HALL are presets of the same engine ([`MODD_ROOMS`]: T60 per
//!   Decay unit, size, pre-delay, early level), so their T60s are ordered at every Decay.
//!
//! Inferred behaviour (\[I], no hardware capture yet; verify with tools/verify-hardware, X062):
//! the A/B topology and the X-Feed crossfade (0 = parallel, 100 = B hears only the delay); CR/R and
//! FL/R in series; the balance law (as DLY's tap balance: centre = both at 0 dB); MODD's Factor
//! applying to both sides, its chorus centre / anti-phase, the room presets and the Decay unit
//! (1..10 has no unit in the schema); feedback capped at [`crate::models::delay::MAX_FEED`].
//!
//! Memory: the delay lines (one per side, `max time + 1` samples) and the chamber's large buffers
//! sit side by side in one [`ArenaStorage`] layout (lines first, then the core), so in the rack the
//! six types share the FX slot's arena with the reverbs and the delays. The lines are cleared in
//! O(1) (reads older than the last reset return 0); the model claims the arena through the line
//! storage and resets every part when it changed hands. Chorus / flanger lines (< 0.1 s) are owned.
//!
//! Real-time: constructors allocate; every `FxModel` method is allocation-free (`tests/fx_combo.rs`).
//! Latency 0. Owner: X041g.

use x32_dsp::smooth::one_pole_coeff;

use crate::fx::{ArenaStorage, Build, FxModel, ModelEntry, ParamBank, SlotArena, TypeSpec};
use crate::models::delay::{
    balance, loop_gain, ms_to_samples, Cut, Head, Ring, Smooth, MAX_TIME_MS, SMOOTH_S, XFADE_S,
};
use crate::models::modulation::{ModDelayCore, ModDelaySettings, ModKind};
use crate::models::reverb::core::{Character, CoreParams, ReverbCore};

/// Delay ratios (R / L) of the D/RV, D/CR, D/FL `Pattern` enum; indices 7.. are the same ratios
/// with cross feedback (`1/4X` .. `1X`).
pub const PATTERNS: [f64; 7] = [0.25, 1.0 / 3.0, 0.375, 0.5, 2.0 / 3.0, 0.75, 1.0];
/// MODD `Factor` (`1 1/2 2/3 3/2`).
pub const MODD_FACTORS: [f64; 4] = [1.0, 0.5, 2.0 / 3.0, 1.5];
/// MODD chorus centre delay (ms) \[I]; the echo is read this much early to compensate.
pub const MODD_CHORUS_MS: f32 = 5.0;
/// MODD R LFO phase (deg) \[I].
pub const MODD_CHORUS_PHASE: f32 = 180.0;
/// Processing chunk (stack scratch for the B input).
const CHUNK: usize = 64;
/// Values below this are flushed in the delay loop.
const FLUSH: f32 = 1e-20;
/// Fade-in of the effects' input after a reset (s): a type switch starts the model on a running
/// signal, and every delay, echo and early reflection would otherwise repeat that step (seconds
/// later for a long delay, where no output fade can hide it).
pub const INPUT_ONSET_S: f64 = 0.01;

/// Small PCM-70-style chamber of the combinations (WING `DEL/REV` geometry).
pub const CHAMBER: Character = Character {
    line_ms: (24.0, 86.0),
    max_scale: 1.2,
    loop_ap_ms: (2.0, 7.0),
    loop_ap_gain: 0.6,
    diffuser_ms: [1.4, 2.6, 4.3, 6.7],
    diffuser_gain: 0.72,
    xover_hz: 600.0,
    hf_ratio: 0.3,
    mod_depth_ms: 0.2,
    er_window_ms: (8.0, 80.0),
    max_echo_s: 0.0,
    echo_feedback: false,
    tail_gain: 1.1,
};

/// One MODD reverb preset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// Mid T60 (s) per Decay unit (Decay 1..10).
    pub t60_per_unit: f32,
    /// Size scale.
    pub scale: f32,
    pub pre_ms: f32,
    pub er_level: f32,
    pub shape: f32,
    pub spread: f32,
}

/// MODD `Rtype` AMB, CLUB, HALL \[I].
pub const MODD_ROOMS: [Room; 3] = [
    Room {
        t60_per_unit: 0.08,
        scale: 0.3,
        pre_ms: 0.0,
        er_level: 0.5,
        shape: 0.2,
        spread: 0.3,
    },
    Room {
        t60_per_unit: 0.2,
        scale: 0.6,
        pre_ms: 8.0,
        er_level: 0.4,
        shape: 0.3,
        spread: 0.5,
    },
    Room {
        t60_per_unit: 0.45,
        scale: 1.2,
        pre_ms: 20.0,
        er_level: 0.25,
        shape: 0.4,
        spread: 0.8,
    },
];

/// Registry entry of `D/RV`.
pub const DRV: ModelEntry = ModelEntry {
    token: "D/RV",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::DelayReverb, fs))),
};
/// Registry entry of `CR/R`.
pub const CRR: ModelEntry = ModelEntry {
    token: "CR/R",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::ChorusReverb, fs))),
};
/// Registry entry of `FL/R`.
pub const FLR: ModelEntry = ModelEntry {
    token: "FL/R",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::FlangerReverb, fs))),
};
/// Registry entry of `D/CR`.
pub const DCR: ModelEntry = ModelEntry {
    token: "D/CR",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::DelayChorus, fs))),
};
/// Registry entry of `D/FL`.
pub const DFL: ModelEntry = ModelEntry {
    token: "D/FL",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::DelayFlanger, fs))),
};
/// Registry entry of `MODD`.
pub const MODD: ModelEntry = ModelEntry {
    token: "MODD",
    build: Build::Stereo(|fs, _| Box::new(Combo::new(Kind::ModDelay, fs))),
};

/// The six types, by token.
pub const TOKENS: [&str; 6] = ["D/RV", "CR/R", "FL/R", "D/CR", "D/FL", "MODD"];

/// Positions shared by `D/RV`, `D/CR`, `D/FL` (0..=5) and the chamber positions (6..=10) of
/// `D/RV`, `CR/R`, `FL/R`.
pub mod pos {
    pub const TIME: u16 = 0;
    pub const PATTERN: u16 = 1;
    pub const FEED_HC: u16 = 2;
    pub const FEEDBACK: u16 = 3;
    pub const XFEED: u16 = 4;
    /// Balance of every type but MODD.
    pub const BALANCE: u16 = 5;
    pub const PRE_DELAY: u16 = 6;
    pub const DECAY: u16 = 7;
    pub const SIZE: u16 = 8;
    pub const DAMP: u16 = 9;
    pub const LO_CUT: u16 = 10;
    /// Mix of every type but MODD.
    pub const MIX: u16 = 11;
    /// CR/R, FL/R modulation positions.
    pub const MOD_SPEED: u16 = 0;
    pub const MOD_DEPTH: u16 = 1;
    pub const MOD_DELAY: u16 = 2;
    pub const MOD_PHASE: u16 = 3;
    /// Wave (CR/R) or Feed (FL/R).
    pub const MOD_WAVE_FEED: u16 = 4;
    /// D/CR, D/FL modulation positions (Wave / Feed at 10).
    pub const DMOD_SPEED: u16 = 6;
}

/// `MODD` positions.
pub mod modd {
    pub const TIME: u16 = 0;
    pub const FACTOR: u16 = 1;
    pub const FEEDBACK: u16 = 2;
    pub const FEED_LC: u16 = 3;
    pub const FEED_HC: u16 = 4;
    pub const DEPTH: u16 = 5;
    pub const SPEED: u16 = 6;
    pub const SERIAL: u16 = 7;
    pub const RTYPE: u16 = 8;
    pub const DECAY: u16 = 9;
    pub const DAMP: u16 = 10;
    pub const BALANCE: u16 = 11;
    pub const MIX: u16 = 12;
}

/// Which combination a [`Combo`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    DelayReverb,
    ChorusReverb,
    FlangerReverb,
    DelayChorus,
    DelayFlanger,
    ModDelay,
}

impl Kind {
    /// Schema token.
    pub fn token(self) -> &'static str {
        match self {
            Self::DelayReverb => "D/RV",
            Self::ChorusReverb => "CR/R",
            Self::FlangerReverb => "FL/R",
            Self::DelayChorus => "D/CR",
            Self::DelayFlanger => "D/FL",
            Self::ModDelay => "MODD",
        }
    }

    fn has_delay(self) -> bool {
        !matches!(self, Self::ChorusReverb | Self::FlangerReverb)
    }

    fn has_reverb(self) -> bool {
        !matches!(self, Self::DelayChorus | Self::DelayFlanger)
    }

    fn mod_kind(self) -> ModKind {
        match self {
            Self::FlangerReverb | Self::DelayFlanger => ModKind::Flanger,
            _ => ModKind::Chorus,
        }
    }

    /// The modulation core is effect A (else B).
    fn mod_first(self) -> bool {
        matches!(
            self,
            Self::ChorusReverb | Self::FlangerReverb | Self::ModDelay
        )
    }

    /// Longest delay-section line (samples) at `fs` (0 without a delay).
    pub fn line_len(self, fs: f64) -> usize {
        match self {
            Self::ChorusReverb | Self::FlangerReverb => 0,
            Self::ModDelay => ms_to_samples(MAX_TIME_MS * MODD_FACTORS[3], fs) + 1,
            _ => ms_to_samples(MAX_TIME_MS, fs) + 1,
        }
    }

    fn balance_pos(self) -> u16 {
        if self == Self::ModDelay {
            modd::BALANCE
        } else {
            pos::BALANCE
        }
    }

    fn mix_pos(self) -> u16 {
        if self == Self::ModDelay {
            modd::MIX
        } else {
            pos::MIX
        }
    }
}

// ---------------------------------------------------------------------------------------------
// delay lines in a borrowed memory
// ---------------------------------------------------------------------------------------------

/// Write cursor of a ring of `len` samples kept in someone else's memory (any length; O(1) clear:
/// samples older than the last clear read as 0).
#[derive(Clone, Copy, Debug)]
struct Cursor {
    len: usize,
    w: usize,
    filled: usize,
}

impl Cursor {
    fn new(len: usize) -> Self {
        Self {
            len,
            w: 0,
            filled: 0,
        }
    }

    fn clear(&mut self) {
        self.w = 0;
        self.filled = 0;
    }

    #[inline(always)]
    fn push(&mut self, buf: &mut [f32], x: f32) {
        self.w += 1;
        if self.w == self.len {
            self.w = 0;
        }
        buf[self.w] = if x.abs() < FLUSH { 0.0 } else { x };
        if self.filled < self.len {
            self.filled += 1;
        }
    }
}

/// A [`Cursor`] over its memory, readable by [`Head`].
struct View<'a> {
    buf: &'a [f32],
    c: &'a Cursor,
}

impl Ring for View<'_> {
    #[inline(always)]
    fn read(&self, d: usize) -> f32 {
        let k = d - 1;
        if k < self.c.filled {
            let i = if self.c.w >= k {
                self.c.w - k
            } else {
                self.c.w + self.c.len - k
            };
            self.buf[i]
        } else {
            0.0
        }
    }
}

/// The delay section (D/RV, D/CR, D/FL, MODD): one line per side in `[L | R]` of the storage.
struct DelaySection {
    cur: [Cursor; 2],
    /// Loop (feedback) read position per side and its target.
    loop_head: [Head; 2],
    loop_t: [usize; 2],
    /// Output read position (MODD: earlier than the loop by the chorus delay); `None` = the loop tap.
    out_head: [Head; 2],
    out_t: Option<[usize; 2]>,
    feed: Smooth,
    cross: bool,
    cut: [Cut; 2],
}

impl DelaySection {
    fn new(len: usize) -> Self {
        Self {
            cur: [Cursor::new(len); 2],
            loop_head: [Head::new(1); 2],
            loop_t: [1; 2],
            out_head: [Head::new(1); 2],
            out_t: None,
            feed: Smooth::default(),
            cross: false,
            cut: [Cut::default(); 2],
        }
    }

    fn reset(&mut self) {
        for k in 0..2 {
            self.cur[k].clear();
            self.loop_head[k] = Head::new(self.loop_t[k]);
            self.out_head[k] = Head::new(self.out_t.map_or(1, |t| t[k]));
            self.cut[k].reset();
        }
        self.feed.settle();
    }

    /// In place: input -> delayed (wet) signal.
    fn process(&mut self, mem: &mut [f32], l: &mut [f32], r: &mut [f32], inc: f32, c: f32) {
        let len = self.cur[0].len;
        let (ml, mr) = mem.split_at_mut(len);
        let mr = &mut mr[..len];
        let [cl, cr] = &mut self.cur;
        let [hl, hr] = &mut self.loop_head;
        let [ol, or] = &mut self.out_head;
        let [fl_cut, fr_cut] = &mut self.cut;
        let [tl, tr] = self.loop_t;
        let cross = self.cross;
        let out_t = self.out_t;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let (vl, vr) = (View { buf: ml, c: cl }, View { buf: mr, c: cr });
            let yl = hl.read(&vl, tl, inc);
            let yr = hr.read(&vr, tr, inc);
            let (el, er) = match out_t {
                Some([a, b]) => (ol.read(&vl, a, inc), or.read(&vr, b, inc)),
                None => (yl, yr),
            };
            let (fl, fr) = (fl_cut.tick(yl), fr_cut.tick(yr));
            let g = self.feed.tick(c);
            let (pl, pr) = if cross {
                (g * fr, g * fl)
            } else {
                (g * fl, g * fr)
            };
            cl.push(ml, *xl + pl);
            cr.push(mr, *xr + pr);
            *xl = el;
            *xr = er;
        }
        fl_cut.flush();
        fr_cut.flush();
    }
}

// ---------------------------------------------------------------------------------------------
// the model
// ---------------------------------------------------------------------------------------------

/// One of the six combination types (module doc).
pub struct Combo {
    kind: Kind,
    params: ParamBank,
    fs: f64,
    /// Delay lines `[L | R]` (empty without a delay); the reverb core's storage follows it in the
    /// slot arena and shares its owner id.
    store: ArenaStorage,
    delay: Option<DelaySection>,
    modc: ModDelayCore,
    reverb: Option<ReverbCore<8>>,
    xf_inc: f32,
    sm: f32,
    /// B input blend (X-Feed), balance gains A / B, dry / wet.
    xfeed: Smooth,
    ga: Smooth,
    gb: Smooth,
    mix: Smooth,
    /// Input fade-in after a reset (0 -> 1, [`INPUT_ONSET_S`]) and its per-sample step.
    onset: f32,
    onset_inc: f32,
}

impl Combo {
    /// The type `kind` at `fs` at its defaults. Allocates (control thread).
    pub fn new(kind: Kind, fs: f64) -> Self {
        let params = ParamBank::new(TypeSpec::by_token(kind.token()).expect("combo type"));
        let len = kind.line_len(fs);
        let mod_defaults = match kind.mod_kind() {
            ModKind::Chorus => ModDelaySettings::chorus(),
            ModKind::Flanger => ModDelaySettings::flanger(),
        };
        let mut m = Self {
            kind,
            params,
            fs,
            store: ArenaStorage::new(2 * len),
            delay: kind.has_delay().then(|| DelaySection::new(len)),
            modc: ModDelayCore::new(kind.mod_kind(), fs, &mod_defaults),
            reverb: kind.has_reverb().then(|| ReverbCore::new(CHAMBER, fs)),
            xf_inc: (1.0 / (XFADE_S * fs).max(1.0)) as f32,
            sm: (1.0 - one_pole_coeff(SMOOTH_S, fs)) as f32,
            xfeed: Smooth::default(),
            ga: Smooth::default(),
            gb: Smooth::default(),
            mix: Smooth::default(),
            onset: 1.0,
            onset_inc: (1.0 / (INPUT_ONSET_S * fs).max(1.0)) as f32,
        };
        m.apply();
        m.reset();
        m
    }

    /// The type.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Committed (L, R) delay-section times in samples (the loop; MODD's echoes land there too).
    pub fn delay_samples(&self) -> Option<(usize, usize)> {
        self.delay.as_ref().map(|d| (d.loop_t[0], d.loop_t[1]))
    }

    /// Delay section's feedback is crossed (an `X` pattern).
    pub fn cross_feedback(&self) -> bool {
        self.delay.as_ref().is_some_and(|d| d.cross)
    }

    /// The chorus / flanger engine.
    pub fn mod_core(&self) -> &ModDelayCore {
        &self.modc
    }

    /// The chamber / reverb engine.
    pub fn reverb_core(&self) -> Option<&ReverbCore<8>> {
        self.reverb.as_ref()
    }

    /// Committed (A, B) balance gains.
    pub fn balance_gains(&self) -> (f32, f32) {
        (self.ga.t, self.gb.t)
    }

    /// Committed X-Feed (share of A in B's input, 0..1).
    pub fn xfeed(&self) -> f32 {
        self.xfeed.t
    }

    /// Chamber / reverb parameters for the staged values.
    pub fn reverb_params(&self) -> CoreParams {
        let p = &self.params;
        if self.kind == Kind::ModDelay {
            let room = MODD_ROOMS[p.index(modd::RTYPE).min(MODD_ROOMS.len() - 1)];
            CoreParams {
                pre_ms: room.pre_ms,
                scale: room.scale,
                decay_s: room.t60_per_unit * p.get(modd::DECAY).clamp(1.0, 10.0),
                damp_hz: p.get(modd::DAMP).clamp(1000.0, 20_000.0),
                lc_hz: 10.0,
                hc_hz: 20_000.0,
                shape: room.shape,
                spread: room.spread,
                diffusion: 0.8,
                mod_rate_hz: 0.4,
                mod_depth: 1.0,
                er_level: room.er_level,
                tail_level: 1.0,
                ..CoreParams::default()
            }
        } else {
            let size = p.get(pos::SIZE).clamp(2.0, 100.0);
            CoreParams {
                pre_ms: p.get(pos::PRE_DELAY).clamp(0.0, 200.0),
                scale: 0.25 + 0.95 * (size - 2.0) / 98.0,
                decay_s: p.get(pos::DECAY).clamp(0.1, 5.0),
                damp_hz: p.get(pos::DAMP).clamp(1000.0, 20_000.0),
                lc_hz: p.get(pos::LO_CUT).clamp(10.0, 500.0),
                hc_hz: 20_000.0,
                shape: 0.3,
                spread: 0.5,
                diffusion: 0.8,
                mod_rate_hz: 0.4,
                mod_depth: 1.0,
                er_level: 0.3,
                tail_level: 1.0,
                ..CoreParams::default()
            }
        }
    }

    /// Chorus / flanger settings for the staged values.
    pub fn mod_settings(&self) -> ModDelaySettings {
        let p = &self.params;
        let mut s = *self.modc.settings();
        s.mix_pct = 100.0;
        s.lo_cut_hz = 10.0;
        s.hi_cut_hz = 20_000.0;
        s.spread_pct = 100.0;
        s.feed_lc_hz = 10.0;
        s.feed_hc_hz = 20_000.0;
        s.feed_pct = 0.0;
        s.wave_pct = 0.0;
        if self.kind == Kind::ModDelay {
            s.speed_hz = p.get(modd::SPEED);
            s.width_pct = [p.get(modd::DEPTH); 2];
            s.delay_ms = [MODD_CHORUS_MS; 2];
            s.phase_deg = MODD_CHORUS_PHASE;
            s.wave_pct = 100.0;
            return s;
        }
        let base = if self.kind.mod_first() {
            pos::MOD_SPEED
        } else {
            pos::DMOD_SPEED
        };
        s.speed_hz = p.get(base);
        s.width_pct = [p.get(base + 1); 2];
        s.delay_ms = [p.get(base + 2); 2];
        s.phase_deg = p.get(base + 3);
        match self.kind.mod_kind() {
            ModKind::Chorus => s.wave_pct = p.get(base + 4),
            ModKind::Flanger => s.feed_pct = p.get(base + 4),
        }
        s
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let fs = self.fs;
        let s = self.mod_settings();
        self.modc.set(&s);
        if let Some(rp) = self.reverb.is_some().then(|| self.reverb_params()) {
            if let Some(rv) = &mut self.reverb {
                rv.set_params(&rp);
            }
        }
        let p = &self.params;
        let (a, b) = balance(p.get(self.kind.balance_pos()) * 0.01);
        self.ga.t = a;
        self.gb.t = b;
        self.mix.t = p.get(self.kind.mix_pos()).clamp(0.0, 100.0) * 0.01;
        self.xfeed.t = match self.kind {
            Kind::ChorusReverb | Kind::FlangerReverb => 1.0,
            Kind::ModDelay => {
                if p.index(modd::SERIAL) == 0 {
                    0.0
                } else {
                    1.0
                }
            }
            _ => p.get(pos::XFEED).clamp(0.0, 100.0) * 0.01,
        };
        let kind = self.kind;
        if let Some(d) = &mut self.delay {
            let max = d.cur[0].len - 1;
            let time = (p.get(pos::TIME) as f64).clamp(1.0, MAX_TIME_MS);
            if kind == Kind::ModDelay {
                let f = MODD_FACTORS[p.index(modd::FACTOR).min(MODD_FACTORS.len() - 1)];
                let t = ms_to_samples(time * f, fs).min(max);
                let early = (MODD_CHORUS_MS as f64 * 1e-3 * fs).round() as usize;
                d.loop_t = [t; 2];
                d.out_t = Some([t.saturating_sub(early).max(1); 2]);
                d.feed.t = loop_gain(p.get(modd::FEEDBACK));
                d.cross = false;
                let (lc, hc) = (p.get(modd::FEED_LC), p.get(modd::FEED_HC));
                for c in &mut d.cut {
                    c.set(fs, lc, hc, false);
                }
            } else {
                let pat = p.index(pos::PATTERN).min(2 * PATTERNS.len() - 1);
                let ratio = PATTERNS[pat % PATTERNS.len()];
                d.loop_t = [
                    ms_to_samples(time, fs).min(max),
                    ms_to_samples(time * ratio, fs).min(max),
                ];
                d.out_t = None;
                d.cross = pat >= PATTERNS.len();
                d.feed.t = loop_gain(p.get(pos::FEEDBACK));
                let hc = p.get(pos::FEED_HC);
                for c in &mut d.cut {
                    c.set(fs, 10.0, hc, false);
                }
            }
        }
    }

    fn chunk(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        let (inc, c) = (self.xf_inc, self.sm);
        // effect input (faded in after a reset) in xl / xr; A in al / ar
        let (mut xl, mut xr) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
        let (xl, xr) = (&mut xl[..n], &mut xr[..n]);
        xl.copy_from_slice(l);
        xr.copy_from_slice(r);
        if self.onset < 1.0 {
            for i in 0..n {
                self.onset = (self.onset + self.onset_inc).min(1.0);
                xl[i] *= self.onset;
                xr[i] *= self.onset;
            }
        }
        let (mut al, mut ar) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
        let (al, ar) = (&mut al[..n], &mut ar[..n]);
        al.copy_from_slice(xl);
        ar.copy_from_slice(xr);
        if let Some(d) = &mut self.delay {
            d.process(self.store.slice(), al, ar, inc, c);
        }
        let mod_first = self.kind.mod_first();
        if mod_first {
            self.modc.process(al, ar);
        }
        // B input: x + xf (A - x)
        let (mut bl, mut br) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
        let (bl, br) = (&mut bl[..n], &mut br[..n]);
        for i in 0..n {
            let xf = self.xfeed.tick(c);
            bl[i] = xl[i] + xf * (al[i] - xl[i]);
            br[i] = xr[i] + xf * (ar[i] - xr[i]);
        }
        match &mut self.reverb {
            Some(rv) => rv.process(bl, br),
            None => self.modc.process(bl, br),
        }
        for i in 0..n {
            let (ga, gb, m) = (self.ga.tick(c), self.gb.tick(c), self.mix.tick(c));
            let wl = ga * al[i] + gb * bl[i];
            let wr = ga * ar[i] + gb * br[i];
            l[i] = l[i] * (1.0 - m) + wl * m;
            r[i] = r[i] * (1.0 - m) + wr * m;
        }
    }
}

impl FxModel for Combo {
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
        self.apply();
    }

    fn reset(&mut self) {
        self.store.claim();
        self.onset = 0.0;
        if let Some(d) = &mut self.delay {
            d.reset();
        }
        self.modc.reset();
        if let Some(rv) = &mut self.reverb {
            rv.reset();
        }
        for s in [&mut self.xfeed, &mut self.ga, &mut self.gb, &mut self.mix] {
            s.settle();
        }
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.store.claim() {
            // the slot arena was used by another type since we last ran: start clean
            self.reset();
        }
        let n = l.len().min(r.len());
        for (a, b) in l[..n].chunks_mut(CHUNK).zip(r[..n].chunks_mut(CHUNK)) {
            self.chunk(a, b);
        }
    }

    fn arena_len(&self) -> usize {
        self.store.len() + self.reverb.as_ref().map_or(0, |rv| rv.arena_len())
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        let off = self.store.len();
        // SAFETY: forwarded contract (one user of the arena at a time); the parts are disjoint.
        unsafe {
            self.store.attach_at(arena.clone(), 0);
            if let Some(rv) = &mut self.reverb {
                if off == 0 {
                    rv.attach_arena(arena);
                } else {
                    rv.attach_arena_at(arena, off, &self.store);
                }
            }
        }
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_ring_reads_wraps_and_clears() {
        let mut buf = [0.0f32; 5];
        let mut c = Cursor::new(5);
        for i in 1..=3 {
            c.push(&mut buf, i as f32);
        }
        let v = View { buf: &buf, c: &c };
        assert_eq!((v.read(1), v.read(3), v.read(4)), (3.0, 1.0, 0.0));
        for i in 4..=12 {
            c.push(&mut buf, i as f32);
        }
        let v = View { buf: &buf, c: &c };
        assert_eq!((v.read(1), v.read(5)), (12.0, 8.0));
        c.clear();
        let v = View { buf: &buf, c: &c };
        assert_eq!(v.read(1), 0.0);
    }

    #[test]
    fn defaults_and_sizes() {
        let fs = 48_000.0;
        assert_eq!(Kind::DelayReverb.line_len(fs), 144_001);
        assert_eq!(Kind::ModDelay.line_len(fs), 216_001);
        // D/RV 240 ms, pattern 3/4
        let m = Combo::new(Kind::DelayReverb, fs);
        assert_eq!(m.delay_samples(), Some((11_520, 8_640)));
        assert!(!m.cross_feedback());
        // MODD 300 ms x 1
        let m = Combo::new(Kind::ModDelay, fs);
        assert_eq!(m.delay_samples(), Some((14_400, 14_400)));
        assert_eq!(m.xfeed(), 1.0, "SER");
        assert!(Combo::new(Kind::ChorusReverb, fs).delay_samples().is_none());
    }
}
