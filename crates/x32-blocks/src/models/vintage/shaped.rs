//! Shaped (non-linear-envelope) reverbs `GATE` (Gated Reverb) and `RVRS` (Reverse Reverb), X041c.
//!
//! Hardware reference: the AMS RMX16 "Nonlin" / "Reverse" and Lexicon 224 / 480L non-linear and reverse
//! programs \[M]\[M32] (docs/research/models.md 8.2). Those are linear effects built from a dense, diffused
//! pattern of delay taps whose gain envelope is fixed: flat-then-cut (gated) or rising-then-cut (reverse).
//! This engine implements exactly that (our own design; see the family docs in [`super`] for why the WING
//! trigger-gate models are not forked):
//!
//! ```text
//!  in L/R -> 4 Schroeder allpass diffusers per side (Diffusion) -> ring L/R (ArenaStorage)
//!         -> tap set: n taps per output side over [PreDelay, PreDelay + Decay), tap k of side c reads
//!            input channel (k + c) mod 2, gain = envelope(t_k) x sign_k, normalised to unit energy
//!         -> (crossfade old -> new tap set on a parameter change) -> LO CUT (12 dB/oct)
//!         -> HI shelf (HiSvFreq / HiSvGain) -> x Level -> wet
//! ```
//!
//! Envelopes (t from the end of the pre-delay, D = Decay; the tap window itself ends [`RING_COMP`] x the
//! diffusers' -20 dB ring before D, so the *audible* effect, ring included, ends at D: measured within 1 %):
//!
//! * `GATE`: raised-cosine rise over `Attack` ms (0 = instant), then a slight droop of [`DROOP_DB`] over the
//!   hold, then a linear [`GATE_RELEASE_MS`] release ending exactly at D: the "gate" closes at Decay
//!   (models.md 9: tail length = Decay, abrupt cut).
//! * `RVRS`: a time-reversed exponential decay: rises linearly in dB by `Rise` x [`RISE_DB_PER_UNIT`] dB
//!   (Rise 0 = flat, 50 = 60 dB swell) over D, peaks at its end and is cut in [`RVRS_CUT_MS`].
//!
//! Every input event at any level produces its own envelope (no level trigger, no threshold); overlapping
//! events superimpose. The time from an event to the end of its envelope is exactly `PreDelay + Decay`.
//!
//! | type | pos | name | range | mapping \[I] |
//! |---|---|---|---|---|
//! | both | 0 | PreDelay | 0..200 ms | delay of the first tap (sample-exact) |
//! | both | 1 | Decay | 140..1000 ms | envelope length D |
//! | GATE | 2 | Attack | 0..30 | rise time in ms |
//! | GATE | 3 | Density | 1..50 | taps per side `32 + 160 (d-1)/49` (32..192) |
//! | GATE | 4 / RVRS 4 | Spread | 0..100 | L/R decorrelation: R tap times / signs move from L's (0, mono-identical) to independent (100) |
//! | RVRS | 2 | Rise | 0..50 | swell depth `1.2 x Rise` dB |
//! | GATE 9 / RVRS 3 | | Diffusion | 1..30 | diffuser gain `0.1 + 0.5 (d-1)/29` ([`DIFF_GAIN`]; never 0: a 0-gain allpass is a pure delay, a non-zero one keeps the onset sample-exact) |
//! | both | 5 | Level | -12..+12 dB | output gain |
//! | both | 6 | LoCut | 10..500 Hz | 12 dB/oct high-pass on the output |
//! | both | 7 / 8 | HiSvFreq / HiSvGain | 200..20k Hz / -30..0 dB | high shelf on the output (X004: the \[O] "Hi Cut" is a shelf) |
//!
//! `RVRS` uses [`MAX_TAPS`] taps per side. Tap times are jittered deterministically (no two settings share a
//! regular comb); any change of a tap-relevant parameter crossfades to a new tap set over [`XFADE_S`] (no
//! pitch sweep, no click); filters and level glide. RT-safety: every buffer is allocated in
//! [`Shaped::new`]; tap sets are computed in `commit` (fixed arrays), `process` only reads them.

// Per-tap / per-side loops index several parallel arrays.
#![allow(clippy::needless_range_loop)]

use x32_dsp::delay::DelayLine;
use x32_dsp::svf::{Svf, SvfMode};

use super::Ramp;
use crate::fx::{ArenaStorage, FxModel, ParamBank, SlotArena, TypeSpec};
use crate::models::reverb::{db_gain, get};

/// Largest number of taps per output side.
pub const MAX_TAPS: usize = 192;
/// Internal processing chunk (samples).
pub const CHUNK: usize = 64;
/// Longest pre-delay / envelope (ms).
pub const MAX_PRE_MS: f32 = 200.0;
pub const MAX_DECAY_MS: f32 = 1000.0;
/// Tap-set crossfade time (s).
pub const XFADE_S: f32 = 0.02;
/// Glide time constant of the output filters (s).
pub const GLIDE_S: f32 = 0.03;
/// Level ramp: a full 0..1 change takes this long (s).
pub const LEVEL_RAMP_S: f32 = 0.02;
/// `GATE` droop over the hold (dB).
pub const DROOP_DB: f32 = 4.0;
/// `GATE` release ending at Decay (ms).
pub const GATE_RELEASE_MS: f32 = 4.0;
/// `RVRS` cut at the end of the swell (ms).
pub const RVRS_CUT_MS: f32 = 3.0;
/// `RVRS` swell depth per Rise unit (dB).
pub const RISE_DB_PER_UNIT: f32 = 1.2;
/// Input diffuser delays (ms), both sides (L/R decorrelation comes from the taps, so Spread 0 is exactly
/// mono-identical). Short, so the diffusers' own ring barely blurs the cut.
pub const DIFF_MS: [f32; 4] = [0.23, 0.41, 0.67, 1.03];
/// Diffuser gain at Diffusion 1 / 30.
pub const DIFF_GAIN: (f32, f32) = (0.1, 0.6);
/// Share of the diffusers' -20 dB ring the tap window ends early (so the audible effect ends at Decay).
pub const RING_COMP: f32 = 0.75;
const FLUSH: f32 = 1e-18;

/// Which envelope a type uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gate,
    Reverse,
}

/// Engineering-unit parameters of the engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeParams {
    pub pre_ms: f32,
    pub decay_ms: f32,
    /// End of the tap window (ms): Decay minus [`RING_COMP`] x the diffusers' -20 dB ring.
    pub end_ms: f32,
    /// GATE rise time (ms).
    pub attack_ms: f32,
    /// RVRS swell depth (dB).
    pub rise_db: f32,
    /// Taps per side (1..=MAX_TAPS).
    pub taps: usize,
    /// L/R decorrelation 0..1.
    pub spread: f32,
    /// Diffuser gain.
    pub diffuser_gain: f32,
    pub level: f32,
    pub lc_hz: f32,
    pub shelf_hz: f32,
    pub shelf_db: f32,
}

/// Static description of one shaped type.
pub struct ShapedSpec {
    pub token: &'static str,
    pub kind: Kind,
    pub map: fn(&ParamBank) -> ShapeParams,
}

fn diffuser_gain(d: f32) -> f32 {
    DIFF_GAIN.0 + (DIFF_GAIN.1 - DIFF_GAIN.0) * (d.clamp(1.0, 30.0) - 1.0) / 29.0
}

/// Time (ms) the diffuser chain at gain `g` takes to ring down by 20 dB (its longest stage dominates).
pub fn diffuser_ring_ms(g: f32) -> f32 {
    DIFF_MS[3] * (0.1f32.ln() / g.clamp(0.01, 0.99).ln())
}

/// `ShapeParams::end_ms` of `decay_ms` at diffuser gain `g`.
fn window_end(decay_ms: f32, g: f32) -> f32 {
    decay_ms - RING_COMP * diffuser_ring_ms(g)
}

fn map_gate(b: &ParamBank) -> ShapeParams {
    let decay_ms = get(b, 1, 140.0, MAX_DECAY_MS);
    let g = diffuser_gain(get(b, 9, 1.0, 30.0));
    ShapeParams {
        pre_ms: get(b, 0, 0.0, MAX_PRE_MS),
        decay_ms,
        end_ms: window_end(decay_ms, g),
        attack_ms: get(b, 2, 0.0, 30.0),
        rise_db: 0.0,
        taps: 32 + (160.0 * (get(b, 3, 1.0, 50.0) - 1.0) / 49.0).round() as usize,
        spread: get(b, 4, 0.0, 100.0) / 100.0,
        diffuser_gain: g,
        level: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        shelf_hz: get(b, 7, 200.0, 20_000.0),
        shelf_db: get(b, 8, -30.0, 0.0),
    }
}

fn map_rvrs(b: &ParamBank) -> ShapeParams {
    let decay_ms = get(b, 1, 140.0, MAX_DECAY_MS);
    let g = diffuser_gain(get(b, 3, 1.0, 30.0));
    ShapeParams {
        pre_ms: get(b, 0, 0.0, MAX_PRE_MS),
        decay_ms,
        end_ms: window_end(decay_ms, g),
        attack_ms: 0.0,
        rise_db: RISE_DB_PER_UNIT * get(b, 2, 0.0, 50.0),
        taps: MAX_TAPS,
        spread: get(b, 4, 0.0, 100.0) / 100.0,
        diffuser_gain: g,
        level: db_gain(get(b, 5, -12.0, 12.0)),
        lc_hz: get(b, 6, 10.0, 500.0),
        shelf_hz: get(b, 7, 200.0, 20_000.0),
        shelf_db: get(b, 8, -30.0, 0.0),
    }
}

pub static GATE_SPEC: ShapedSpec = ShapedSpec {
    token: "GATE",
    kind: Kind::Gate,
    map: map_gate,
};

pub static RVRS_SPEC: ShapedSpec = ShapedSpec {
    token: "RVRS",
    kind: Kind::Reverse,
    map: map_rvrs,
};

/// Envelope gain at `t_ms` after the pre-delay (0 outside `[0, end_ms)`).
pub fn envelope(kind: Kind, p: &ShapeParams, t_ms: f32) -> f32 {
    let d = p.end_ms;
    if !(0.0..d).contains(&t_ms) {
        return 0.0;
    }
    match kind {
        Kind::Gate => {
            let rel = GATE_RELEASE_MS.min(0.25 * d);
            let rise = if t_ms < p.attack_ms {
                0.5 - 0.5 * (core::f32::consts::PI * t_ms / p.attack_ms).cos()
            } else {
                1.0
            };
            let droop = db_gain(-DROOP_DB * t_ms / d);
            let cut = ((d - t_ms) / rel).min(1.0);
            rise * droop * cut
        }
        Kind::Reverse => {
            let swell = db_gain(-p.rise_db * (1.0 - t_ms / d));
            let cut = ((d - t_ms) / RVRS_CUT_MS.min(0.25 * d)).min(1.0);
            swell * cut
        }
    }
}

/// Deterministic hash of `k` (and a stream `s`) to `[0, 1)`.
fn hash01(k: usize, s: u32) -> f32 {
    let mut x = (k as u32).wrapping_mul(0x9E37_79B9) ^ s.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// One tap pattern (both output sides).
#[derive(Clone, Copy, Debug)]
pub struct TapSet {
    pub n: usize,
    /// Delay from the ring write position (samples, includes the pre-delay).
    pub d: [[u32; MAX_TAPS]; 2],
    pub g: [[f32; MAX_TAPS]; 2],
}

impl TapSet {
    const EMPTY: Self = Self {
        n: 0,
        d: [[0; MAX_TAPS]; 2],
        g: [[0.0; MAX_TAPS]; 2],
    };

    /// The tap pattern of `p` at `fs`.
    pub fn build(kind: Kind, p: &ShapeParams, fs: f32) -> Self {
        let mut t = Self::EMPTY;
        let n = p.taps.clamp(1, MAX_TAPS);
        t.n = n;
        let ms = fs * 0.001;
        let pre = (p.pre_ms.clamp(0.0, MAX_PRE_MS) * ms).round();
        let s = p.spread.clamp(0.0, 1.0);
        for c in 0..2 {
            let mut e = 0.0f32;
            for k in 0..n {
                let jl = hash01(k, 1);
                let jr = hash01(k, 2);
                let j = if c == 0 { jl } else { jl + s * (jr - jl) };
                // tap 0 sits exactly on the pre-delay (sample-exact onset)
                let u = if k == 0 {
                    0.0
                } else {
                    (k as f32 + 0.15 + 0.7 * j) / n as f32
                };
                let t_ms = u * p.end_ms;
                let sl = if hash01(k, 3) < 0.5 { 1.0 } else { -1.0 };
                let sr = if hash01(k, 4) < 0.5 { 1.0 } else { -1.0 };
                let sign = if c == 0 || hash01(k, 5) >= s { sl } else { sr };
                let g = envelope(kind, p, t_ms) * sign;
                t.d[c][k] = (pre + (t_ms * ms).round()) as u32;
                t.g[c][k] = g;
                e += g * g;
            }
            let norm = if e > 0.0 { 1.0 / e.sqrt() } else { 0.0 };
            for k in 0..n {
                t.g[c][k] *= norm;
            }
        }
        t
    }
}

/// One-pole glide at block rate.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    cur: f32,
    tgt: f32,
}

impl Glide {
    fn step(&mut self, a: f32) {
        let d = self.tgt - self.cur;
        if d.abs() <= 1e-5 * self.tgt.abs().max(1e-3) {
            self.cur = self.tgt;
        } else {
            self.cur += a * d;
        }
    }
}

/// `taps` of one side accumulated into `acc` for a chunk of `len` samples whose first sample is at ring
/// index `w0`.
#[inline]
fn accumulate(
    rings: [&[f32]; 2],
    mask: usize,
    w0: usize,
    taps: &TapSet,
    side: usize,
    acc: &mut [f32; CHUNK],
    len: usize,
) {
    let (d, g) = (&taps.d[side], &taps.g[side]);
    for k in 0..taps.n {
        let gk = g[k];
        if gk == 0.0 {
            continue;
        }
        let ring = rings[(k + side) & 1];
        let s = w0.wrapping_sub(d[k] as usize) & mask;
        if s + len <= ring.len() {
            for (a, &x) in acc[..len].iter_mut().zip(&ring[s..s + len]) {
                *a += gk * x;
            }
        } else {
            for n in 0..len {
                acc[n] += gk * ring[(s + n) & mask];
            }
        }
    }
}

/// A shaped reverb (`GATE` or `RVRS`).
pub struct Shaped {
    spec: &'static ShapedSpec,
    params: ParamBank,
    p: ShapeParams,
    fs: f32,
    /// Two rings (L, R) of `ring` samples each.
    store: ArenaStorage,
    ring: usize,
    w: usize,
    diff: [[DelayLine; 4]; 2],
    diff_len: [[usize; 4]; 2],
    dg: Glide,
    /// Running, incoming (during a crossfade) and staged tap sets.
    cur: TapSet,
    next: TapSet,
    staged: TapSet,
    swap: bool,
    /// Crossfade progress 0..1 (0 = idle on `cur`).
    xf: f32,
    xf_inc: f32,
    level: Ramp,
    lc: Glide,
    sh_hz: Glide,
    sh_db: Glide,
    filt_key: [f32; 3],
    hp: [Svf; 2],
    shelf: [Svf; 2],
}

impl Shaped {
    /// The type of `spec` at `fs`, defaults applied. Allocates (control thread).
    pub fn new(spec: &'static ShapedSpec, fs: f64) -> Self {
        let ts = TypeSpec::by_token(spec.token).expect("shaped type in the schema");
        let params = ParamBank::new(ts);
        let fsf = fs as f32;
        let ms = fsf * 0.001;
        let ring = (((MAX_PRE_MS + MAX_DECAY_MS) * ms) as usize + CHUNK + 8).next_power_of_two();
        let mut diff_len = [[1; 4]; 2];
        let diff = core::array::from_fn(|c| {
            core::array::from_fn(|j| {
                let n = ((DIFF_MS[j] * ms) as usize).max(1);
                diff_len[c][j] = n;
                DelayLine::new(n)
            })
        });
        let p = (spec.map)(&params);
        let mut m = Self {
            spec,
            params,
            p,
            fs: fsf,
            store: ArenaStorage::new(2 * ring),
            ring,
            w: 0,
            diff,
            diff_len,
            dg: Glide::default(),
            cur: TapSet::EMPTY,
            next: TapSet::EMPTY,
            staged: TapSet::EMPTY,
            swap: false,
            xf: 0.0,
            xf_inc: 1.0 / (XFADE_S * fsf),
            level: Ramp::new(1.0, 1.0 / (LEVEL_RAMP_S * fsf)),
            lc: Glide::default(),
            sh_hz: Glide::default(),
            sh_db: Glide::default(),
            filt_key: [f32::NAN; 3],
            hp: [Svf::default(); 2],
            shelf: [Svf::default(); 2],
        };
        m.apply();
        m.reset();
        m
    }

    /// Engine parameters of the staged values.
    pub fn shape_params(&self) -> ShapeParams {
        (self.spec.map)(&self.params)
    }

    /// The running tap set (tests).
    pub fn taps(&self) -> &TapSet {
        &self.cur
    }

    pub fn kind(&self) -> Kind {
        self.spec.kind
    }

    fn apply(&mut self) {
        let p = (self.spec.map)(&self.params);
        let taps_changed = p.pre_ms != self.p.pre_ms
            || p.end_ms != self.p.end_ms
            || p.attack_ms != self.p.attack_ms
            || p.rise_db != self.p.rise_db
            || p.taps != self.p.taps
            || p.spread != self.p.spread
            || self.staged.n == 0;
        self.p = p;
        if taps_changed {
            self.staged = TapSet::build(self.spec.kind, &p, self.fs);
            self.swap = true;
        }
        self.dg.tgt = p.diffuser_gain;
        self.level.set(p.level);
        self.lc.tgt = p.lc_hz.clamp(10.0, 0.45 * self.fs);
        self.sh_hz.tgt = p.shelf_hz.clamp(20.0, 0.45 * self.fs);
        self.sh_db.tgt = p.shelf_db;
    }

    fn update_filters(&mut self) {
        let k = [self.lc.cur, self.sh_hz.cur, self.sh_db.cur];
        if k != self.filt_key {
            self.filt_key = k;
            let (fs, q) = (self.fs as f64, core::f64::consts::FRAC_1_SQRT_2);
            for c in 0..2 {
                self.hp[c].set(SvfMode::Highpass, fs, k[0] as f64, q, 0.0);
                self.shelf[c].set(SvfMode::HighShelf, fs, k[1] as f64, q, k[2] as f64);
            }
        }
    }

    fn chunk(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len();
        let mask = self.ring - 1;
        if self.swap && self.xf == 0.0 {
            self.swap = false;
            self.next = self.staged;
            self.xf = f32::MIN_POSITIVE;
        }
        // block-rate glides
        let a = 1.0 - (-(len as f32) / (GLIDE_S * self.fs)).exp();
        let dg0 = self.dg.cur;
        for g in [&mut self.dg, &mut self.lc, &mut self.sh_hz, &mut self.sh_db] {
            g.step(a);
        }
        self.update_filters();
        let dg_i = (self.dg.cur - dg0) / len as f32;
        // ---- diffusers -> rings
        let w0 = (self.w + 1) & mask;
        let ring = self.ring;
        let mem = self.store.slice();
        let (rl, rr) = mem.split_at_mut(ring);
        for (c, (x, r)) in [(&*left, &mut *rl), (&*right, &mut *rr)]
            .into_iter()
            .enumerate()
        {
            let mut dg = dg0;
            for n in 0..len {
                dg += dg_i;
                let mut v = x[n];
                for j in 0..4 {
                    let l = &mut self.diff[c][j];
                    let s = l.read_int(self.diff_len[c][j] - 1);
                    let u = v + dg * s;
                    l.push(if u.abs() < FLUSH { 0.0 } else { u });
                    v = s - dg * u;
                }
                r[(w0 + n) & mask] = if v.abs() < FLUSH { 0.0 } else { v };
            }
        }
        self.w = (w0 + len - 1) & mask;
        // ---- taps
        let rings = [&*rl, &*rr];
        let mut acc = [[0.0f32; CHUNK]; 2];
        for c in 0..2 {
            accumulate(rings, mask, w0, &self.cur, c, &mut acc[c], len);
        }
        if self.xf > 0.0 {
            let mut nxt = [[0.0f32; CHUNK]; 2];
            for c in 0..2 {
                accumulate(rings, mask, w0, &self.next, c, &mut nxt[c], len);
            }
            let mut x = self.xf;
            for n in 0..len {
                x = (x + self.xf_inc).min(1.0);
                for c in 0..2 {
                    acc[c][n] += x * (nxt[c][n] - acc[c][n]);
                }
            }
            if x >= 1.0 {
                self.cur = self.next;
                self.xf = 0.0;
            } else {
                self.xf = x;
            }
        }
        // ---- output filters, level
        for n in 0..len {
            let g = self.level.tick();
            left[n] = g * self.shelf[0].process(self.hp[0].process(acc[0][n]));
            right[n] = g * self.shelf[1].process(self.hp[1].process(acc[1][n]));
        }
    }
}

impl FxModel for Shaped {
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
        self.store.clear();
        self.w = 0;
        for side in &mut self.diff {
            for l in side.iter_mut() {
                l.reset();
            }
        }
        if self.swap {
            self.cur = self.staged;
            self.swap = false;
        }
        self.xf = 0.0;
        for g in [&mut self.dg, &mut self.lc, &mut self.sh_hz, &mut self.sh_db] {
            g.cur = g.tgt;
        }
        self.level.snap();
        for f in self.hp.iter_mut().chain(self.shelf.iter_mut()) {
            f.reset();
        }
        self.update_filters();
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len().min(right.len());
        if len == 0 {
            return;
        }
        if self.store.claim() {
            // the slot arena was used by another type since we last ran: start clean
            self.reset();
        }
        for (l, r) in left[..len]
            .chunks_mut(CHUNK)
            .zip(right[..len].chunks_mut(CHUNK))
        {
            self.chunk(l, r);
        }
        for f in self.hp.iter_mut().chain(self.shelf.iter_mut()) {
            f.flush_denormals();
        }
    }

    fn arena_len(&self) -> usize {
        self.store.len()
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the arena at a time).
        unsafe { self.store.attach(arena) };
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    #[test]
    fn tap_sets_are_normalised_and_inside_the_window() {
        for (spec, kind) in [(&GATE_SPEC, Kind::Gate), (&RVRS_SPEC, Kind::Reverse)] {
            let m = Shaped::new(spec, FS);
            let p = m.shape_params();
            let t = TapSet::build(kind, &p, FS as f32);
            let pre = (p.pre_ms * 48.0).round() as u32;
            let end = pre + (p.decay_ms * 48.0).round() as u32;
            for c in 0..2 {
                let e: f32 = t.g[c][..t.n].iter().map(|g| g * g).sum();
                assert!((e - 1.0).abs() < 1e-4, "{} energy {e}", spec.token);
                assert!(t.d[c][..t.n].iter().all(|&d| d >= pre && d <= end));
            }
            assert_eq!(t.d[0][0], pre, "first tap on the pre-delay");
        }
    }

    #[test]
    fn spread_zero_gives_identical_sides() {
        let mut p = map_gate(&ParamBank::new(TypeSpec::by_token("GATE").unwrap()));
        p.spread = 0.0;
        let t = TapSet::build(Kind::Gate, &p, FS as f32);
        assert_eq!(t.d[0], t.d[1]);
        assert_eq!(t.g[0], t.g[1]);
        p.spread = 1.0;
        let t = TapSet::build(Kind::Gate, &p, FS as f32);
        assert_ne!(t.d[0], t.d[1]);
    }

    #[test]
    fn envelopes_end_at_decay() {
        let mut p = map_rvrs(&ParamBank::new(TypeSpec::by_token("RVRS").unwrap()));
        p.decay_ms = 500.0;
        p.end_ms = 500.0;
        assert_eq!(envelope(Kind::Reverse, &p, 500.0), 0.0);
        assert!(envelope(Kind::Reverse, &p, 490.0) > envelope(Kind::Reverse, &p, 100.0));
        assert_eq!(envelope(Kind::Gate, &p, 500.0), 0.0);
        assert!(envelope(Kind::Gate, &p, 0.0) > 0.99, "attack 0: instant");
    }
}
