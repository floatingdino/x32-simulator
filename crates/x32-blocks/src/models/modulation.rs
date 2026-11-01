//! FX family F5, modulation (X041e): `CRS` Stereo Chorus, `FLNG` Stereo Flanger, `PHAS` Stereo
//! Phaser, `DIMC` Dimensional Chorus.
//!
//! Forked from wing-simulator wing-blocks `models/fx_mod.rs` @ 957b406 (`ModDelay` CHORUS /
//! FLANGER, `Phaser`, `DimensionChorus` DIMCRS), moved onto the X32 schema positions and ranges
//! and onto the shared x32-dsp primitives (`lfo::Lfo` / `wave`, `detector::AhrEnvelope`,
//! `delay::DelayLine` Lagrange reads, `svf::Svf`, `shaper::soft_clip`).
//!
//! # Parameters (schema `data/schema/x32.json`, positions 0-based)
//!
//! | type | positions |
//! |---|---|
//! | `CRS` | 0 Speed Hz, 1 WidthL %, 2 WidthR %, 3 DelayL ms, 4 DelayR ms, 5 Mix %, 6 LoCut Hz, 7 HiCut Hz, 8 Phase deg, 9 Wave %, 10 Spread % |
//! | `FLNG` | 0 Speed, 1 WidthL, 2 WidthR, 3 DelayL, 4 DelayR, 5 Mix, 6 LoCut, 7 HiCut, 8 Phase, 9 FeedLC Hz, 10 FeedHC Hz, 11 Feed % |
//! | `PHAS` | 0 Speed, 1 Depth %, 2 Reso %, 3 Base 0..50, 4 Stages 2..12, 5 Mix, 6 Wave -50..50, 7 Phase, 8 EnvMod %, 9 Attack ms, 10 Hold ms, 11 Release ms |
//! | `DIMC` | 0 On, 1 Mode M/ST, 2 Dry, 3..6 Sw1..Sw4 (OFF/ON; enums arrive as indices) |
//!
//! # DSP
//!
//! ```text
//! CRS/FLNG  x_k --> + --> line_k ---- read at d_k(t) ----+--> spread --> LoCut/HiCut --> mix
//!                   ^                                    |
//!                   +-- Feed * FeedHC(FeedLC(.)) <-------+   (FLNG only)
//!   d_k(t) = Delay_k * (1 + s * Width_k * lfo(t + phase_k)),  s = 1/2 (CRS), 0.9 (FLNG)
//!   lfo = triangle -> sine morph by Wave (CRS; FLNG triangle), phase_L = 0, phase_R = Phase/360
//!
//! PHAS  x_k + Reso * wet_k[n-1] --> Stages first-order allpasses (one break frequency f_k) --> wet_k
//!       f_k = f_base * 2^(SWEEP_OCT * Depth * u_k + ENV_OCT * EnvMod * env)
//!       f_base = PHASER_F_MIN * 2^(BASE_OCT * Base / 50), u_k = unipolar skewed triangle (Wave)
//!       env = attack / hold / release follower of max(|L|, |R|), 1.0 at -6 dBFS
//!       out = x + Mix * (wet - x)
//!
//! DIMC  in (M: (L+R)/2 to both) -> 10 kHz LP -> soft clip -> BBD A (base + swing * tri)
//!                                                         -> BBD B (base - swing * tri) -> 10 kHz LP
//!       w = 0.5 * (A - B);  L = dry * x_L + w,  R = dry * x_R - w   (wet cancels in a mono sum)
//! ```
//!
//! [`ModDelayCore`] (chorus / flanger engine with its own [`ModDelaySettings`], no parameter
//! bank) is public so the combination effects (X041g: CR/R, FL/R, D/CR, D/FL, MODD) can reuse it.
//!
//! Inferred behaviour (\[I], no hardware capture yet; verify with tools/verify-hardware, X062):
//! * Width is the delay swing in % of the delay (CRS +/-50 % at 100, FLNG +/-90 % at 100: WING's
//!   laws); CRS Wave 0 = triangle, 100 = sine; FLNG uses a triangle. Phase offsets the R LFO.
//!   Spread cross-mixes the wet sides (0 = mono wet, 100 = full stereo). LoCut / HiCut are 12 dB/oct
//!   on the wet path, FeedLC / FeedHC 12 dB/oct in the flanger loop. Mix is a linear crossfade.
//!   After a reset the wet fades in over [`ONSET_S`] (no step when the empty line starts to
//!   deliver one delay after a type switch).
//! * Feed is the loop gain (+/-90 %): positive feedback adds comb peaks at `k / d`, negative at
//!   `(k + 1/2) / d` (tested).
//! * PHAS: Base is the bottom of the sweep (50 Hz .. 3.2 kHz over 0..50), Depth sweeps up to 5
//!   octaves above it, EnvMod shifts by up to +/-5 octaves at full envelope; Reso is the feedback
//!   of the chain output (0..0.8); Wave skews the triangle (-50 falling saw, 0 triangle, +50 rising
//!   saw); a Stages change crossfades between chain taps. Notches at mix 50 % sit where the chain
//!   phase is an odd multiple of pi: `Stages / 2` of them (tested against the closed form).
//! * DIMC (Roland SDD-320 Dimension D): BBD centre 5 ms, buttons 1-3 at 0.25 Hz with swing 0.4 /
//!   0.7 / 1.0 ms, button 4 at 0.5 Hz with 1.2 ms ([`DIM_BUTTONS`], WING's table); combined buttons
//!   take the fastest rate and the summed swing (capped at [`DIM_MAX_SWING_MS`]); no button or
//!   On = OFF bypasses (dry only, whatever Dry says); Dry OFF removes the direct signal.
//!
//! Real-time: constructors allocate the delay lines (CRS 75 ms, FLNG 38 ms, DIMC 7.5 ms per side);
//! every `FxModel` method is allocation-free (`tests/fx_modulation.rs`). Latency 0. Owner: X041e.

use x32_dsp::delay::DelayLine;
use x32_dsp::detector::AhrEnvelope;
use x32_dsp::lfo::{wave, Lfo};
use x32_dsp::shaper::soft_clip;
use x32_dsp::svf::{Svf, SvfMode};

use crate::fx::{Build, FxModel, ModelEntry, ParamBank, TypeSpec};

use core::f32::consts::PI;
use core::f64::consts::FRAC_1_SQRT_2;

/// Parameter glide time constant (mix, depth, wave, phase, feedback, gains), seconds.
pub const GLIDE_S: f64 = 0.02;
/// Delay-time glide of the chorus / flanger base delay, seconds.
pub const DELAY_GLIDE_S: f64 = 0.05;
/// Wet fade-in after a reset (s): the empty delay line would otherwise start the wet signal with a
/// step one delay after a type switch.
pub const ONSET_S: f64 = 0.05;
/// Envelope level (linear peak) that counts as full envelope (-6 dBFS) \[I].
pub const ENV_REF: f32 = 0.5;

/// Registry entry of `CRS`.
pub const CRS: ModelEntry = ModelEntry {
    token: "CRS",
    build: Build::Stereo(|fs, _| Box::new(ModDelayFx::chorus(fs))),
};

/// Registry entry of `FLNG`.
pub const FLNG: ModelEntry = ModelEntry {
    token: "FLNG",
    build: Build::Stereo(|fs, _| Box::new(ModDelayFx::flanger(fs))),
};

/// Registry entry of `PHAS`.
pub const PHAS: ModelEntry = ModelEntry {
    token: "PHAS",
    build: Build::Stereo(|fs, _| Box::new(Phaser::new(fs))),
};

/// Registry entry of `DIMC`.
pub const DIMC: ModelEntry = ModelEntry {
    token: "DIMC",
    build: Build::Stereo(|fs, _| Box::new(DimensionChorus::new(fs))),
};

// ---------------------------------------------------------------------------------------------
// shared pieces
// ---------------------------------------------------------------------------------------------

/// Per-sample one-pole glide towards a target (WING `Lag`).
#[derive(Clone, Copy, Debug)]
struct Lag {
    v: f32,
    t: f32,
    a: f32,
}

impl Lag {
    const fn new(v: f32) -> Self {
        Self { v, t: v, a: 1.0 }
    }

    fn set_tau(&mut self, tau_s: f64, fs: f64) {
        self.a = (1.0 - (-1.0 / (tau_s * fs).max(1.0)).exp()) as f32;
    }

    #[inline(always)]
    fn tick(&mut self) -> f32 {
        self.v += self.a * (self.t - self.v);
        self.v
    }

    fn snap(&mut self) {
        self.v = self.t;
    }

    /// Land exactly on the target once within float noise (call once per block).
    fn settle(&mut self) {
        if (self.t - self.v).abs() < 1e-7 {
            self.v = self.t;
        }
    }
}

/// Frequency parameter clamped to `lo..` and below 0.45 fs.
fn hz(v: f32, lo: f32, fs: f64) -> f64 {
    (v.max(lo) as f64).min(fs * 0.45)
}

fn flush(x: &mut f32) {
    if x.abs() < 1e-15 {
        *x = 0.0;
    }
}

// ---------------------------------------------------------------------------------------------
// chorus / flanger core
// ---------------------------------------------------------------------------------------------

/// Which modulated-delay voicing a [`ModDelayCore`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModKind {
    /// Delay swing `+/- Width/2`, no feedback path.
    Chorus,
    /// Delay swing `+/- 0.9 Width`, feedback loop with FeedLC / FeedHC.
    Flanger,
}

impl ModKind {
    /// Delay swing per unit width.
    pub fn swing(self) -> f32 {
        match self {
            Self::Chorus => CHORUS_SWING,
            Self::Flanger => FLANGE_SWING,
        }
    }

    /// Longest base delay (ms) the type offers.
    pub fn max_delay_ms(self) -> f32 {
        match self {
            Self::Chorus => CHORUS_MAX_DELAY_MS,
            Self::Flanger => FLANGER_MAX_DELAY_MS,
        }
    }
}

/// Chorus sweep: delay = base * (1 + CHORUS_SWING * width * lfo) \[I].
pub const CHORUS_SWING: f32 = 0.5;
/// Flanger sweep: delay = base * (1 + FLANGE_SWING * width * lfo) \[I].
pub const FLANGE_SWING: f32 = 0.9;
/// Largest flanger loop gain (Feed +/-90 %).
pub const MAX_FEED: f32 = 0.9;
/// `CRS` DelayL/R maximum (ms).
pub const CHORUS_MAX_DELAY_MS: f32 = 50.0;
/// `FLNG` DelayL/R maximum (ms).
pub const FLANGER_MAX_DELAY_MS: f32 = 20.0;
/// Shortest base delay (ms) of either.
pub const MIN_DELAY_MS: f32 = 0.5;

/// Settings of a [`ModDelayCore`] in engineering units (what the X32 knobs show).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModDelaySettings {
    /// LFO rate (Hz).
    pub speed_hz: f32,
    /// Width L / R (0..100 %): delay swing.
    pub width_pct: [f32; 2],
    /// Base delay L / R (ms).
    pub delay_ms: [f32; 2],
    /// Dry / wet (0..100 %).
    pub mix_pct: f32,
    /// Wet low cut (Hz).
    pub lo_cut_hz: f32,
    /// Wet high cut (Hz).
    pub hi_cut_hz: f32,
    /// R LFO phase offset (0..180 deg).
    pub phase_deg: f32,
    /// LFO shape: 0 triangle .. 100 sine.
    pub wave_pct: f32,
    /// Wet stereo spread (0 = mono .. 100 = full stereo).
    pub spread_pct: f32,
    /// Flanger loop gain (-90..90 %; ignored by the chorus).
    pub feed_pct: f32,
    /// Flanger loop low cut (Hz).
    pub feed_lc_hz: f32,
    /// Flanger loop high cut (Hz).
    pub feed_hc_hz: f32,
}

impl ModDelaySettings {
    /// `CRS` schema defaults.
    pub fn chorus() -> Self {
        Self {
            speed_hz: 0.48,
            width_pct: [20.0; 2],
            delay_ms: [15.1, 16.6],
            mix_pct: 100.0,
            lo_cut_hz: 83.0,
            hi_cut_hz: 10_400.0,
            phase_deg: 120.0,
            wave_pct: 100.0,
            spread_pct: 100.0,
            feed_pct: 0.0,
            feed_lc_hz: 10.0,
            feed_hc_hz: 20_000.0,
        }
    }

    /// `FLNG` schema defaults.
    pub fn flanger() -> Self {
        Self {
            speed_hz: 0.32,
            width_pct: [80.0; 2],
            delay_ms: [4.2; 2],
            mix_pct: 100.0,
            lo_cut_hz: 83.0,
            hi_cut_hz: 15_100.0,
            phase_deg: 180.0,
            wave_pct: 0.0,
            spread_pct: 100.0,
            feed_pct: 70.0,
            feed_lc_hz: 122.0,
            feed_hc_hz: 11_500.0,
        }
    }
}

/// Stereo modulated-delay engine of `CRS` and `FLNG` (and of the X041g combinations): one
/// Lagrange-read delay line per side, a shared LFO with an R phase offset, optional feedback,
/// wet spread, wet LoCut / HiCut and a dry / wet mix. Every continuous setting glides.
pub struct ModDelayCore {
    kind: ModKind,
    fs: f64,
    s: ModDelaySettings,
    lines: [DelayLine; 2],
    max_d: f32,
    lfo: Lfo,
    base: [Lag; 2],
    width: [Lag; 2],
    mix: Lag,
    spread: Lag,
    wave: Lag,
    phase: Lag,
    feed: Lag,
    lc: [Svf; 2],
    hc: [Svf; 2],
    flc: [Svf; 2],
    fhc: [Svf; 2],
    /// Wet onset ramp (0 -> 1 over [`ONSET_S`] after a reset) and its per-sample step.
    onset: f32,
    onset_inc: f32,
    last_delay: [f32; 2],
}

impl ModDelayCore {
    /// A core at `fs` with `settings` applied and settled (allocates the lines).
    pub fn new(kind: ModKind, fs: f64, settings: &ModDelaySettings) -> Self {
        let max_ms = kind.max_delay_ms() * (1.0 + kind.swing());
        let n = (max_ms as f64 * 1e-3 * fs).ceil() as usize + 4;
        let mut c = Self {
            kind,
            fs,
            s: *settings,
            lines: [DelayLine::new(n), DelayLine::new(n)],
            max_d: n as f32 - 2.0,
            lfo: Lfo::default(),
            base: [Lag::new(100.0); 2],
            width: [Lag::new(0.0); 2],
            mix: Lag::new(1.0),
            spread: Lag::new(1.0),
            wave: Lag::new(1.0),
            phase: Lag::new(0.0),
            feed: Lag::new(0.0),
            lc: [Svf::default(); 2],
            hc: [Svf::default(); 2],
            flc: [Svf::default(); 2],
            fhc: [Svf::default(); 2],
            onset: 1.0,
            onset_inc: (1.0 / (ONSET_S * fs).max(1.0)) as f32,
            last_delay: [0.0; 2],
        };
        c.for_lags(|l| l.set_tau(GLIDE_S, fs));
        for b in &mut c.base {
            b.set_tau(DELAY_GLIDE_S, fs);
        }
        c.set(settings);
        c.reset();
        c
    }

    /// The voicing.
    pub fn kind(&self) -> ModKind {
        self.kind
    }

    /// The applied settings.
    pub fn settings(&self) -> &ModDelaySettings {
        &self.s
    }

    /// Apply `settings` (control rate; audible values glide from here).
    pub fn set(&mut self, settings: &ModDelaySettings) {
        let s = *settings;
        self.s = s;
        let fs = self.fs;
        let ms = (fs * 1e-3) as f32;
        let dmax = self.kind.max_delay_ms();
        for k in 0..2 {
            self.base[k].t = s.delay_ms[k].clamp(MIN_DELAY_MS, dmax) * ms;
            self.width[k].t = s.width_pct[k].clamp(0.0, 100.0) * 0.01;
        }
        self.lfo.set_rate(s.speed_hz.clamp(0.0, 20.0) as f64, fs);
        self.phase.t = s.phase_deg.clamp(0.0, 360.0) / 360.0;
        self.mix.t = s.mix_pct.clamp(0.0, 100.0) * 0.01;
        self.spread.t = s.spread_pct.clamp(0.0, 100.0) * 0.01;
        self.wave.t = s.wave_pct.clamp(0.0, 100.0) * 0.01;
        self.feed.t = match self.kind {
            ModKind::Chorus => 0.0,
            ModKind::Flanger => (s.feed_pct * 0.01).clamp(-MAX_FEED, MAX_FEED),
        };
        let lc = hz(s.lo_cut_hz, 10.0, fs);
        let hc = hz(s.hi_cut_hz, 20.0, fs);
        let flc = hz(s.feed_lc_hz, 10.0, fs);
        let fhc = hz(s.feed_hc_hz, 20.0, fs);
        for k in 0..2 {
            self.lc[k].set(SvfMode::Highpass, fs, lc, FRAC_1_SQRT_2, 0.0);
            self.hc[k].set(SvfMode::Lowpass, fs, hc, FRAC_1_SQRT_2, 0.0);
            self.flc[k].set(SvfMode::Highpass, fs, flc, FRAC_1_SQRT_2, 0.0);
            self.fhc[k].set(SvfMode::Lowpass, fs, fhc, FRAC_1_SQRT_2, 0.0);
        }
    }

    fn for_lags(&mut self, f: impl Fn(&mut Lag)) {
        for l in self.base.iter_mut().chain(self.width.iter_mut()) {
            f(l);
        }
        for l in [
            &mut self.mix,
            &mut self.spread,
            &mut self.wave,
            &mut self.phase,
            &mut self.feed,
        ] {
            f(l);
        }
    }

    /// Clear the lines, filters and LFO phase; settle every glide.
    pub fn reset(&mut self) {
        for l in &mut self.lines {
            l.reset();
        }
        for f in self
            .lc
            .iter_mut()
            .chain(&mut self.hc)
            .chain(&mut self.flc)
            .chain(&mut self.fhc)
        {
            f.reset();
        }
        self.lfo.reset();
        self.for_lags(Lag::snap);
        self.onset = 0.0;
        self.last_delay = [self.base[0].v, self.base[1].v];
    }

    /// Delays (samples, L / R) of the last processed sample.
    pub fn current_delays(&self) -> (f32, f32) {
        (self.last_delay[0], self.last_delay[1])
    }

    /// LFO rate (Hz).
    pub fn lfo_rate_hz(&self) -> f64 {
        self.lfo.increment() * self.fs
    }

    /// Process a stereo block in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let feedback = self.kind == ModKind::Flanger;
        let swing = self.kind.swing();
        let max_d = self.max_d;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let u = self.lfo.tick();
            let w = self.wave.tick();
            let ph = self.phase.tick();
            let m = [
                wave::tri_sine(u as f32, w),
                wave::tri_sine(Lfo::offset(u, ph as f64), w),
            ];
            let g = self.feed.tick();
            let x = [*xl, *xr];
            let mut y = [0.0f32; 2];
            for k in 0..2 {
                let base = self.base[k].tick();
                let wd = self.width[k].tick();
                // read before the push: line delay d - 1 is input delay d (Lagrange needs >= 1)
                let d = (base * (1.0 + swing * wd * m[k])).clamp(2.0, max_d);
                self.last_delay[k] = d;
                let v = self.lines[k].read_lagrange3(d - 1.0);
                let mut s = x[k];
                if feedback {
                    s += g * self.fhc[k].process(self.flc[k].process(v));
                    if s.abs() < 1e-20 {
                        s = 0.0;
                    }
                }
                self.lines[k].push(s);
                y[k] = v;
            }
            let sp = self.spread.tick();
            if self.onset < 1.0 {
                self.onset = (self.onset + self.onset_inc).min(1.0);
                y = [y[0] * self.onset, y[1] * self.onset];
            }
            let (a, b) = (0.5 + 0.5 * sp, 0.5 - 0.5 * sp);
            let y = [a * y[0] + b * y[1], a * y[1] + b * y[0]];
            let mix = self.mix.tick();
            let yl = self.hc[0].process(self.lc[0].process(y[0]));
            let yr = self.hc[1].process(self.lc[1].process(y[1]));
            *xl = x[0] + mix * (yl - x[0]);
            *xr = x[1] + mix * (yr - x[1]);
        }
        for f in self
            .lc
            .iter_mut()
            .chain(&mut self.hc)
            .chain(&mut self.flc)
            .chain(&mut self.fhc)
        {
            f.flush_denormals();
        }
        self.for_lags(Lag::settle);
    }
}

// ---------------------------------------------------------------------------------------------
// CRS / FLNG
// ---------------------------------------------------------------------------------------------

/// `CRS` positions.
pub mod crs {
    pub const SPEED: u16 = 0;
    pub const WIDTH_L: u16 = 1;
    pub const WIDTH_R: u16 = 2;
    pub const DELAY_L: u16 = 3;
    pub const DELAY_R: u16 = 4;
    pub const MIX: u16 = 5;
    pub const LO_CUT: u16 = 6;
    pub const HI_CUT: u16 = 7;
    pub const PHASE: u16 = 8;
    pub const WAVE: u16 = 9;
    pub const SPREAD: u16 = 10;
}

/// `FLNG` positions.
pub mod flng {
    pub const SPEED: u16 = 0;
    pub const WIDTH_L: u16 = 1;
    pub const WIDTH_R: u16 = 2;
    pub const DELAY_L: u16 = 3;
    pub const DELAY_R: u16 = 4;
    pub const MIX: u16 = 5;
    pub const LO_CUT: u16 = 6;
    pub const HI_CUT: u16 = 7;
    pub const PHASE: u16 = 8;
    pub const FEED_LC: u16 = 9;
    pub const FEED_HC: u16 = 10;
    pub const FEED: u16 = 11;
}

/// `CRS` / `FLNG` model: the X32 parameter bank on a [`ModDelayCore`].
pub struct ModDelayFx {
    params: ParamBank,
    core: ModDelayCore,
}

impl ModDelayFx {
    /// `CRS` at `fs`, at its defaults.
    pub fn chorus(fs: f64) -> Self {
        Self::with(ModKind::Chorus, "CRS", fs)
    }

    /// `FLNG` at `fs`, at its defaults.
    pub fn flanger(fs: f64) -> Self {
        Self::with(ModKind::Flanger, "FLNG", fs)
    }

    fn with(kind: ModKind, token: &str, fs: f64) -> Self {
        let params = ParamBank::new(TypeSpec::by_token(token).expect("modulation type"));
        let s = Self::settings_of(kind, &params);
        Self {
            params,
            core: ModDelayCore::new(kind, fs, &s),
        }
    }

    /// The engine.
    pub fn core(&self) -> &ModDelayCore {
        &self.core
    }

    /// Settings for the staged parameters.
    fn settings_of(kind: ModKind, p: &ParamBank) -> ModDelaySettings {
        // positions 0..=8 are shared by both types
        let mut s = match kind {
            ModKind::Chorus => ModDelaySettings::chorus(),
            ModKind::Flanger => ModDelaySettings::flanger(),
        };
        s.speed_hz = p.get(crs::SPEED);
        s.width_pct = [p.get(crs::WIDTH_L), p.get(crs::WIDTH_R)];
        s.delay_ms = [p.get(crs::DELAY_L), p.get(crs::DELAY_R)];
        s.mix_pct = p.get(crs::MIX);
        s.lo_cut_hz = p.get(crs::LO_CUT);
        s.hi_cut_hz = p.get(crs::HI_CUT);
        s.phase_deg = p.get(crs::PHASE);
        match kind {
            ModKind::Chorus => {
                s.wave_pct = p.get(crs::WAVE);
                s.spread_pct = p.get(crs::SPREAD);
            }
            ModKind::Flanger => {
                s.wave_pct = 0.0;
                s.spread_pct = 100.0;
                s.feed_lc_hz = p.get(flng::FEED_LC);
                s.feed_hc_hz = p.get(flng::FEED_HC);
                s.feed_pct = p.get(flng::FEED);
            }
        }
        s
    }
}

impl FxModel for ModDelayFx {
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
            let s = Self::settings_of(self.core.kind, &self.params);
            self.core.set(&s);
        }
    }
    fn reset(&mut self) {
        self.core.reset();
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.core.process(l, r);
    }
}

// ---------------------------------------------------------------------------------------------
// PHAS
// ---------------------------------------------------------------------------------------------

/// `PHAS` positions.
pub mod phas {
    pub const SPEED: u16 = 0;
    pub const DEPTH: u16 = 1;
    pub const RESO: u16 = 2;
    pub const BASE: u16 = 3;
    pub const STAGES: u16 = 4;
    pub const MIX: u16 = 5;
    pub const WAVE: u16 = 6;
    pub const PHASE: u16 = 7;
    pub const ENV_MOD: u16 = 8;
    pub const ATTACK: u16 = 9;
    pub const HOLD: u16 = 10;
    pub const RELEASE: u16 = 11;
}

/// Break frequency at Base 0 (Hz) \[I].
pub const PHASER_F_MIN: f32 = 50.0;
/// Octaves spanned by Base 0..50 \[I].
pub const PHASER_BASE_OCT: f32 = 6.0;
/// Octaves of LFO sweep at Depth 100 % \[I].
pub const PHASER_SWEEP_OCT: f32 = 5.0;
/// Octaves of envelope shift at EnvMod +/-100 % and full envelope \[I].
pub const PHASER_ENV_OCT: f32 = 5.0;
/// Most allpass stages.
pub const PHASER_MAX_STAGES: usize = 12;
/// Loop gain at Reso 80 %.
pub const PHASER_MAX_RESO: f32 = 0.8;
/// Control-rate period (samples) of the break-frequency update (interpolated per sample).
const CR: u32 = 16;

/// Lowest break frequency (Hz) for Base `base` (0..50).
pub fn phaser_base_hz(base: f32) -> f32 {
    PHASER_F_MIN * (PHASER_BASE_OCT * base.clamp(0.0, 50.0) / 50.0).exp2()
}

/// First-order allpass coefficient of break frequency `f` (Hz): `(a + z^-1) / (1 + a z^-1)`.
#[inline]
pub fn allpass_coef(f: f32, fs: f32) -> f32 {
    let t = (PI * f / fs).tan();
    (t - 1.0) / (t + 1.0)
}

/// `PHAS` Stereo Phaser (module doc).
pub struct Phaser {
    params: ParamBank,
    fs: f64,
    lfo: Lfo,
    phase_off: f64,
    duty: f32,
    f_base: f32,
    env: AhrEnvelope,
    z: [[f32; PHASER_MAX_STAGES]; 2],
    fb: [f32; 2],
    a: [f32; 2],
    a_step: [f32; 2],
    ctr: u32,
    primed: bool,
    depth: Lag,
    emod: Lag,
    mix: Lag,
    reso: Lag,
    stage: Lag,
    last_freq: [f32; 2],
}

impl Phaser {
    /// A `PHAS` at `fs`, at its defaults.
    pub fn new(fs: f64) -> Self {
        let mut m = Self {
            params: ParamBank::new(TypeSpec::by_token("PHAS").expect("PHAS type")),
            fs,
            lfo: Lfo::default(),
            phase_off: 0.0,
            duty: 0.5,
            f_base: 500.0,
            env: AhrEnvelope::default(),
            z: [[0.0; PHASER_MAX_STAGES]; 2],
            fb: [0.0; 2],
            a: [0.0; 2],
            a_step: [0.0; 2],
            ctr: 0,
            primed: false,
            depth: Lag::new(0.5),
            emod: Lag::new(0.0),
            mix: Lag::new(0.5),
            reso: Lag::new(0.0),
            stage: Lag::new(4.0),
            last_freq: [0.0; 2],
        };
        m.for_lags(|l| l.set_tau(GLIDE_S, fs));
        m.stage.set_tau(0.015, fs);
        m.apply();
        m.reset();
        m
    }

    /// Break frequencies (Hz, L / R) of the last control-rate update.
    pub fn current_freqs(&self) -> (f32, f32) {
        (self.last_freq[0], self.last_freq[1])
    }

    /// LFO rate (Hz).
    pub fn lfo_rate_hz(&self) -> f64 {
        self.lfo.increment() * self.fs
    }

    /// Envelope follower value normalised to [`ENV_REF`] (0..1).
    pub fn envelope(&self) -> f32 {
        self.env.normalized(ENV_REF)
    }

    fn for_lags(&mut self, f: impl Fn(&mut Lag)) {
        for l in [
            &mut self.depth,
            &mut self.emod,
            &mut self.mix,
            &mut self.reso,
            &mut self.stage,
        ] {
            f(l);
        }
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let fs = self.fs;
        self.lfo
            .set_rate(p.get(phas::SPEED).clamp(0.0, 20.0) as f64, fs);
        self.phase_off = (p.get(phas::PHASE).clamp(0.0, 360.0) / 360.0) as f64;
        self.duty = 0.5 + p.get(phas::WAVE).clamp(-50.0, 50.0) * 0.01;
        self.f_base = phaser_base_hz(p.get(phas::BASE));
        self.env.set_times(
            p.get(phas::ATTACK).clamp(1.0, 1000.0),
            p.get(phas::HOLD).clamp(0.0, 2000.0),
            p.get(phas::RELEASE).clamp(1.0, 1000.0),
            fs,
        );
        self.depth.t = p.get(phas::DEPTH).clamp(0.0, 100.0) * 0.01;
        self.emod.t = p.get(phas::ENV_MOD).clamp(-100.0, 100.0) * 0.01;
        self.mix.t = p.get(phas::MIX).clamp(0.0, 100.0) * 0.01;
        self.reso.t = (p.get(phas::RESO).clamp(0.0, 80.0) * 0.01).min(PHASER_MAX_RESO);
        self.stage.t = p
            .get(phas::STAGES)
            .round()
            .clamp(2.0, PHASER_MAX_STAGES as f32);
    }
}

impl FxModel for Phaser {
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
        self.lfo.reset();
        self.env.reset();
        self.z = [[0.0; PHASER_MAX_STAGES]; 2];
        self.fb = [0.0; 2];
        self.a_step = [0.0; 2];
        self.ctr = 0;
        self.primed = false;
        self.for_lags(Lag::snap);
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let fs = self.fs as f32;
        let fmax = 0.45 * fs;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            self.env.tick(xl.abs().max(xr.abs()));
            let u = self.lfo.tick();
            let depth = self.depth.tick();
            let emod = self.emod.tick();
            if self.ctr == 0 {
                self.ctr = CR;
                let en = self.env.normalized(ENV_REF);
                for k in 0..2 {
                    let uk = if k == 0 {
                        u as f32
                    } else {
                        Lfo::offset(u, self.phase_off)
                    };
                    let m = wave::unipolar(wave::skew(uk, self.duty));
                    let oct = PHASER_SWEEP_OCT * depth * m + PHASER_ENV_OCT * emod * en;
                    let f = (self.f_base * oct.exp2()).clamp(20.0, fmax);
                    self.last_freq[k] = f;
                    let target = allpass_coef(f, fs);
                    if !self.primed {
                        self.a[k] = target;
                    }
                    self.a_step[k] = (target - self.a[k]) / CR as f32;
                }
                self.primed = true;
            }
            self.ctr -= 1;
            let mix = self.mix.tick();
            let reso = self.reso.tick();
            let st = self.stage.tick();
            let lo = (st.floor() as usize).clamp(1, PHASER_MAX_STAGES);
            let frac = st - lo as f32;
            let x = [*xl, *xr];
            let mut out = [0.0f32; 2];
            for k in 0..2 {
                self.a[k] += self.a_step[k];
                let a = self.a[k];
                let z = &mut self.z[k];
                let mut s = x[k] + reso * self.fb[k];
                let (mut tap_lo, mut tap_hi) = (0.0, 0.0);
                // run one stage past `lo` only while crossfading
                let n = if frac > 0.0 {
                    (lo + 1).min(PHASER_MAX_STAGES)
                } else {
                    lo
                };
                for (i, zi) in z.iter_mut().take(n).enumerate() {
                    let y = a * s + *zi;
                    *zi = s - a * y;
                    s = y;
                    if i + 1 == lo {
                        tap_lo = s;
                    } else if i == lo {
                        tap_hi = s;
                    }
                }
                if n == lo {
                    tap_hi = tap_lo;
                }
                let wet = tap_lo + frac * (tap_hi - tap_lo);
                self.fb[k] = wet;
                out[k] = x[k] + mix * (wet - x[k]);
            }
            *xl = out[0];
            *xr = out[1];
        }
        for k in 0..2 {
            for z in self.z[k].iter_mut() {
                flush(z);
            }
            flush(&mut self.fb[k]);
        }
        self.env.flush_denormals();
        self.for_lags(Lag::settle);
    }
}

// ---------------------------------------------------------------------------------------------
// DIMC
// ---------------------------------------------------------------------------------------------

/// `DIMC` positions.
pub mod dimc {
    pub const ON: u16 = 0;
    pub const MODE: u16 = 1;
    pub const DRY: u16 = 2;
    pub const SW1: u16 = 3;
    pub const SW2: u16 = 4;
    pub const SW3: u16 = 5;
    pub const SW4: u16 = 6;
}

/// Per button: (LFO rate Hz, delay swing ms peak) \[I] (WING DIMCRS table, SDD-320 modes 1-4).
pub const DIM_BUTTONS: [(f32, f32); 4] = [(0.25, 0.4), (0.25, 0.7), (0.25, 1.0), (0.5, 1.2)];
/// BBD centre delay (ms).
pub const DIM_BASE_MS: f32 = 5.0;
/// Swing cap for combined buttons (ms).
pub const DIM_MAX_SWING_MS: f32 = 2.5;
/// BBD anti-alias / reconstruction low-pass (Hz).
pub const DIM_BBD_HZ: f64 = 10_000.0;
/// Wet gain of `A - B`.
pub const DIM_WET: f32 = 0.5;

/// Effective (LFO rate Hz, swing ms) of the pressed buttons, `None` when none is pressed
/// (bypass): the fastest rate and the summed swing, capped at [`DIM_MAX_SWING_MS`] \[I].
pub fn dim_modulation(sw: [bool; 4]) -> Option<(f32, f32)> {
    let mut rate = 0.0f32;
    let mut swing = 0.0f32;
    let mut any = false;
    for (on, (r, s)) in sw.iter().zip(DIM_BUTTONS) {
        if *on {
            any = true;
            rate = rate.max(r);
            swing += s;
        }
    }
    any.then_some((rate, swing.min(DIM_MAX_SWING_MS)))
}

/// `DIMC` Dimensional Chorus (module doc).
pub struct DimensionChorus {
    params: ParamBank,
    fs: f64,
    lines: [DelayLine; 2],
    lfo: Lfo,
    base: f32,
    stereo_in: bool,
    swing: Lag,
    wet: Lag,
    dry: Lag,
    pre: [Svf; 2],
    post: [Svf; 2],
    last_delay: [f32; 2],
}

impl DimensionChorus {
    /// A `DIMC` at `fs`, at its defaults.
    pub fn new(fs: f64) -> Self {
        let n = ((DIM_BASE_MS + DIM_MAX_SWING_MS) as f64 * 1e-3 * fs).ceil() as usize + 4;
        let lp = Svf::new(
            SvfMode::Lowpass,
            fs,
            DIM_BBD_HZ.min(fs * 0.45),
            FRAC_1_SQRT_2,
            0.0,
        );
        let mut m = Self {
            params: ParamBank::new(TypeSpec::by_token("DIMC").expect("DIMC type")),
            fs,
            lines: [DelayLine::new(n), DelayLine::new(n)],
            lfo: Lfo::default(),
            base: DIM_BASE_MS * (fs * 1e-3) as f32,
            stereo_in: true,
            swing: Lag::new(0.0),
            wet: Lag::new(0.0),
            dry: Lag::new(1.0),
            pre: [lp; 2],
            post: [lp; 2],
            last_delay: [0.0; 2],
        };
        for l in [&mut m.swing, &mut m.wet, &mut m.dry] {
            l.set_tau(DELAY_GLIDE_S, fs);
        }
        m.apply();
        m.reset();
        m
    }

    /// Effective modulation (rate Hz, swing ms) of the staged buttons; `None` = bypass (no
    /// button, or On = OFF).
    pub fn modulation(&self) -> Option<(f32, f32)> {
        let p = &self.params;
        if !p.on(dimc::ON) {
            return None;
        }
        dim_modulation([
            p.on(dimc::SW1),
            p.on(dimc::SW2),
            p.on(dimc::SW3),
            p.on(dimc::SW4),
        ])
    }

    /// LFO rate (Hz).
    pub fn lfo_rate_hz(&self) -> f64 {
        self.lfo.increment() * self.fs
    }

    /// BBD delays (samples, A / B) of the last processed sample.
    pub fn current_delays(&self) -> (f32, f32) {
        (self.last_delay[0], self.last_delay[1])
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let ms = (self.fs * 1e-3) as f32;
        self.stereo_in = self.params.index(dimc::MODE) != 0;
        match self.modulation() {
            Some((rate, swing)) => {
                self.lfo.set_rate(rate as f64, self.fs);
                self.swing.t = swing * ms;
                self.wet.t = 1.0;
                self.dry.t = if self.params.on(dimc::DRY) { 1.0 } else { 0.0 };
            }
            None => {
                self.swing.t = 0.0;
                self.wet.t = 0.0;
                self.dry.t = 1.0;
            }
        }
    }
}

impl FxModel for DimensionChorus {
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
        for l in &mut self.lines {
            l.reset();
        }
        for s in self.pre.iter_mut().chain(&mut self.post) {
            s.reset();
        }
        self.lfo.reset();
        for l in [&mut self.swing, &mut self.wet, &mut self.dry] {
            l.snap();
        }
        self.last_delay = [self.base; 2];
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let stereo = self.stereo_in;
        let base = self.base;
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let (il, ir) = if stereo {
                (*xl, *xr)
            } else {
                let m = 0.5 * (*xl + *xr);
                (m, m)
            };
            let tri = wave::tri(self.lfo.tick() as f32);
            let s = self.swing.tick() * tri;
            let (da, db) = (base + s, base - s);
            self.last_delay = [da, db];
            // read before the push: line delay d - 1 is input delay d
            let a = self.post[0].process(self.lines[0].read_lagrange3(da - 1.0));
            let b = self.post[1].process(self.lines[1].read_lagrange3(db - 1.0));
            self.lines[0].push(soft_clip(self.pre[0].process(il)));
            self.lines[1].push(soft_clip(self.pre[1].process(ir)));
            let w = self.wet.tick() * DIM_WET * (a - b);
            let d = self.dry.tick();
            *xl = d * *xl + w;
            *xr = d * *xr - w;
        }
        for s in self.pre.iter_mut().chain(&mut self.post) {
            s.flush_denormals();
        }
        for l in [&mut self.swing, &mut self.wet, &mut self.dry] {
            l.settle();
        }
    }
}
