//! Real-time analyser (X039): the X32 RTA behind `/meters/15` (X32-Edit's RTA window, the
//! channel EQ overlay and the GEQ FX pages).
//!
//! Forked from wing-simulator wing-engine `rta.rs` @ 957b406 (`RtaFeed` ring, `RtaReader`,
//! the cascaded band-pass analyser); the selection encoding, band layout, detector/decay
//! settings and the store glue ([`RtaControl`]) are X32-specific.
//!
//! ```text
//! control: /-action/setrtasrc, /-prefs/rta/{source,pos,options}, /-stat/selidx
//!   ─RtaControl::sync─▶ /-stat/rtasource ─▶ RtaFeed::request
//! RT driver thread, after each cycle (meters::PortMeters::capture):
//!   RtaFeed::latch ─▶ the selection's port(s) (RtaPorts table) ─push─▶ lock-free ring (mono sum)
//! non-RT (OSC meter thread, x32_proto BankMeters): RtaReader ─▶ RtaAnalyser (100 bands) ─▶ dB
//! ```
//!
//! * **Selection** ([`RtaSel`]) is the console's `/-stat/rtasource` value, `0..196`: source
//!   `s = v % 98`, position PRE (`v < 98`) or POST. Encoding read from X32-Edit 4.4.1
//!   (`RtaModule::setrtasource` 0x100383054, `ChannelEq::setrtasource` 0x1004581e8,
//!   `Cfxgeq::setRtaSource` 0x1003a52b8; arm64 slice, static analysis only): X32-Edit computes
//!   the value itself, stores it in `/-stat/rtasource` and sends `/-action/setrtasrc <v>`.
//!   Sources ([`src`]): `0..72` strips in `/-stat/selidx` order, `72` the monitor bus,
//!   `74 + 2k + side` GEQ in FX slot `k` (A/B half), `90 + k` stereo GEQ in FX slot `k`. The `/-prefs/rta`
//!   form is [`rtasource_from_prefs`] (`source` 0 = selected strip, 1 = monitor, `2..74` = strip
//!   `source - 2`, -1 = keep). [H] for the encoding (code), [M] for what 73 and the GEQ
//!   variants mean.
//! * **Taps** ([`RtaPorts`]): a strip's PRE / POST is its `<-EQ` / `EQ->` tap ([`tap::PRE_EQ`],
//!   [`tap::POST_EQ`]; X32-Edit's channel EQ overlay uses the same flag as "pre EQ"). The
//!   monitor bus is not modelled yet (X038): source 72 reads main LR POST (what the monitor
//!   carries with no solo active) [L]. GEQ sources POST read the FX slot's output; PRE (the GEQ
//!   input) has no port: an FX rack that owns the GEQ (X040) pushes it itself
//!   ([`RtaFeed::active`] + [`RtaFeed::push_mono`]). Source 73 is silent.
//! * **RT cost**: one relaxed load + compare per cycle ([`RtaFeed::latch`]) and a copy of one
//!   block (mono `(L+R)/2` for stereo sources) into the ring. No locks, no allocation.
//! * **Ring**: overwrite-on-full; [`RtaReader`] detects being lapped and resynchronises.
//! * **Bands** ([`band_freq`]): 100 bands of 1/10 octave, `10 kHz * 2^((k - 90) / 10)`: 19.5 Hz
//!   .. 18.66 kHz, matching the 100 frequencies 20 Hz .. 18.66 kHz of the X32 meter list (DOC
//!   p.19, protocol.md 7.3: "20, 21, 22, 24, ... 1.01k ... 10.00k ... 17.41k, 18.66k" is exactly
//!   this series rounded). Each band is a 4th-order band-pass (two identical RBJ sections, 0 dB at
//!   the centre, bandwidth-in-octaves form so the high bands keep their width) with a -3 dB
//!   width of 1/10 octave [choice: X32's filter shape is not documented]. Bands at or above
//!   0.45 fs read as silence.
//! * **Detector** (`/-prefs/rta/det`): PEAK = largest |y| of the interval, RMS = sqrt(mean y²).
//!   A full-scale sine at a band centre reads 0 dBFS PEAK, -3.01 dB RMS.
//! * **Decay** (`/-prefs/rta/decay`, 0.25..16 s): instant rise, linear-in-dB fall of 20 dB per
//!   `decay` seconds [L: the X32's ballistics are undocumented; 1 s = 20 dB/s like the level
//!   meters]. Peak hold, gain, auto gain, range and visibility are drawn by the client.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;

use x32_model::{ParamId, ParamStore, Value, ORIGIN_LOCAL};

use crate::graph::Port;
use crate::strip::tap;
use crate::topology::{Topology, FX_SLOTS};

/// Number of RTA bands (`/meters/15`).
pub const RTA_BANDS: usize = 100;
/// Band of 10 kHz.
pub const RTA_10K_BAND: usize = 90;
/// Silence (dB; the `/meters/15` floor).
pub const RTA_FLOOR_DB: f32 = -128.0;
/// Ring capacity (samples): 0.34 s at 96 kHz, enough for a 50 ms meter tick with slack.
pub const RTA_RING: usize = 1 << 15;
/// Sources per position.
pub const RTA_SOURCES: usize = 98;
/// `/-stat/rtasource` values (`RTA_SOURCES` PRE, then `RTA_SOURCES` POST).
pub const RTA_SELECTIONS: usize = 2 * RTA_SOURCES;

/// Centre frequency of band `k`: `10 kHz * 2^((k - 90) / 10)` Hz.
pub fn band_freq(k: usize) -> f64 {
    10_000.0 * 2f64.powf((k as f64 - RTA_10K_BAND as f64) / 10.0)
}

/// RTA source numbers (`/-stat/rtasource % 98`).
pub mod src {
    /// Strips `0..72` in `/-stat/selidx` order (ch 1-32, aux 1-8, fxrtn 1L-4R, bus 1-16,
    /// mtx 1-6, LR, M/C).
    pub const STRIPS: u16 = 72;
    /// The monitor (solo) bus.
    pub const MONITOR: u16 = 72;
    /// Unknown (never produced by X32-Edit's `/-prefs/rta` mapping); silent.
    pub const UNKNOWN: u16 = 73;
    /// GEQ in FX slot `k`, half `side` (0 = A / left, 1 = B / right): `GEQ + 2k + side`.
    pub const GEQ: u16 = 74;
    /// Stereo GEQ in FX slot `k` (both sides): `GEQ_STEREO + k`.
    pub const GEQ_STEREO: u16 = 90;
}

/// A selection: the console's `/-stat/rtasource` value (`0..196`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RtaSel(u16);

impl RtaSel {
    /// From a `/-stat/rtasource` value (`None` when out of range).
    pub fn from_index(v: i32) -> Option<Self> {
        (0..RTA_SELECTIONS as i32)
            .contains(&v)
            .then_some(Self(v as u16))
    }

    /// Source `s` ([`src`]) at PRE or POST.
    pub fn new(source: u16, post: bool) -> Option<Self> {
        ((source as usize) < RTA_SOURCES)
            .then_some(Self(source + if post { RTA_SOURCES as u16 } else { 0 }))
    }

    /// The `/-stat/rtasource` value.
    pub fn index(self) -> usize {
        self.0 as usize
    }

    /// The source ([`src`]).
    pub fn source(self) -> u16 {
        self.0 % RTA_SOURCES as u16
    }

    /// POST position (post EQ / post GEQ).
    pub fn post(self) -> bool {
        self.0 as usize >= RTA_SOURCES
    }

    /// The strip (`/-stat/selidx` order) this selection reads, if it is a strip source.
    pub fn strip(self) -> Option<usize> {
        (self.source() < src::STRIPS).then_some(self.source() as usize)
    }

    /// The GEQ FX slot and side (`None` = both sides), if this is a GEQ source.
    pub fn geq(self) -> Option<(usize, Option<usize>)> {
        let s = self.source();
        match s {
            src::GEQ..src::GEQ_STEREO => {
                let k = (s - src::GEQ) as usize;
                Some((k / 2, Some(k % 2)))
            }
            _ if s >= src::GEQ_STEREO && ((s - src::GEQ_STEREO) as usize) < FX_SLOTS => {
                Some(((s - src::GEQ_STEREO) as usize, None))
            }
            _ => None,
        }
    }
}

/// X32-Edit's `RtaModule::setrtasource`: the `/-stat/rtasource` value for the `/-prefs/rta`
/// settings. `source`: `/-prefs/rta/source` (-1..73); `post`: `/-prefs/rta/pos` POST;
/// `selidx`: `/-stat/selidx`; `solo_priority`: options bit 5 ("Solo Priority") with a solo
/// active; `current`: the current `/-stat/rtasource` (kept, as its source, for `source` -1).
pub fn rtasource_from_prefs(
    source: i32,
    post: bool,
    selidx: i32,
    solo_priority: bool,
    current: i32,
) -> i32 {
    let s = if solo_priority && source >= 0 {
        src::MONITOR as i32
    } else {
        match source {
            0 => selidx,
            1 => src::MONITOR as i32,
            s if s > 1 => s - 2,
            _ => current.rem_euclid(RTA_SOURCES as i32),
        }
    };
    s + if post { RTA_SOURCES as i32 } else { 0 }
}

const NO_SEL: u32 = u32::MAX;

fn pack(s: Option<RtaSel>) -> u32 {
    s.map_or(NO_SEL, |s| s.0 as u32)
}

fn unpack(v: u32) -> Option<RtaSel> {
    (v != NO_SEL).then_some(RtaSel(v as u16))
}

/// Shared RTA state between control, RT and analyser (see the module docs).
pub struct RtaFeed {
    request: AtomicU32,
    active: AtomicU32,
    /// Bumped by [`RtaFeed::latch`] whenever the active selection changes.
    epoch: AtomicU32,
    ring: Box<[AtomicU32]>,
    write: AtomicU64,
    sample_rate: AtomicU32,
    attached: AtomicBool,
}

impl std::fmt::Debug for RtaFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtaFeed")
            .field("active", &self.active())
            .field("written", &self.written())
            .field("sample_rate", &self.sample_rate())
            .finish()
    }
}

impl Default for RtaFeed {
    fn default() -> Self {
        Self::new(RTA_RING)
    }
}

impl RtaFeed {
    /// A feed with a ring of `capacity` samples (rounded up to a power of two). Allocates.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(64).next_power_of_two();
        Self {
            request: AtomicU32::new(NO_SEL),
            active: AtomicU32::new(NO_SEL),
            epoch: AtomicU32::new(0),
            ring: (0..cap).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicU64::new(0),
            sample_rate: AtomicU32::new(0),
            attached: AtomicBool::new(false),
        }
    }

    /// `Arc::new(RtaFeed::default())`.
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Ring capacity (samples).
    pub fn capacity(&self) -> usize {
        self.ring.len()
    }

    /// Request a selection (control side; takes effect at the next [`RtaFeed::latch`]).
    pub fn request(&self, sel: Option<RtaSel>) {
        self.request.store(pack(sel), Relaxed);
    }

    /// The requested selection.
    pub fn requested(&self) -> Option<RtaSel> {
        unpack(self.request.load(Relaxed))
    }

    /// Latch the requested selection for this cycle (driver thread, once per cycle). RT-safe.
    #[inline]
    pub fn latch(&self) -> Option<RtaSel> {
        let r = self.request.load(Relaxed);
        if self.active.load(Relaxed) != r {
            self.active.store(r, Relaxed);
            self.epoch.fetch_add(1, Release);
        }
        unpack(r)
    }

    /// The selection of the current cycle. RT-safe.
    #[inline]
    pub fn active(&self) -> Option<RtaSel> {
        unpack(self.active.load(Relaxed))
    }

    /// Selection changes latched so far (the analyser resets on a change).
    pub fn epoch(&self) -> u32 {
        self.epoch.load(Acquire)
    }

    /// Append a stereo block as its mono sum `(L+R)/2` (one producer per cycle). RT-safe.
    #[inline]
    pub fn push_stereo(&self, l: &[f32], r: &[f32]) {
        let n = l.len().min(r.len());
        let w = self.write.load(Relaxed);
        let mask = self.ring.len() - 1;
        for i in 0..n {
            let v = 0.5 * (l[i] + r[i]);
            self.ring[(w as usize + i) & mask].store(v.to_bits(), Relaxed);
        }
        self.write.store(w + n as u64, Release);
    }

    /// Append a mono block. RT-safe.
    #[inline]
    pub fn push_mono(&self, x: &[f32]) {
        let w = self.write.load(Relaxed);
        let mask = self.ring.len() - 1;
        for (i, v) in x.iter().enumerate() {
            self.ring[(w as usize + i) & mask].store(v.to_bits(), Relaxed);
        }
        self.write.store(w + x.len() as u64, Release);
    }

    /// Samples written so far.
    pub fn written(&self) -> u64 {
        self.write.load(Acquire)
    }

    /// An audio session feeds the ring at `fs` (0 = detached).
    pub fn set_sample_rate(&self, fs: u32) {
        self.sample_rate.store(fs, Relaxed);
        self.attached.store(fs > 0, Release);
    }

    /// Sample rate of the feeding session (0 = none).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Relaxed)
    }

    /// An audio session feeds the ring.
    pub fn is_attached(&self) -> bool {
        self.attached.load(Acquire)
    }
}

/// Port(s) of every selection (`None` = silent / pushed by its owner). Built on the control
/// thread from a [`Topology`]; [`RtaPorts::capture`] is RT-safe.
#[derive(Clone, Debug)]
pub struct RtaPorts {
    table: Box<[[Option<Port>; 2]]>,
}

impl RtaPorts {
    /// The table for `t` (see the module docs' tap choices). Allocates.
    pub fn for_console(t: &Topology) -> Self {
        let mut table = vec![[None, None]; RTA_SELECTIONS];
        let strip_node = |s: usize| {
            use crate::meters::strip as ms;
            match s {
                s if s < ms::BUS => Some(t.inputs[s]),
                s if s < ms::MTX => Some(t.buses[s - ms::BUS]),
                s if s < ms::LR => Some(t.matrices[s - ms::MTX]),
                s if s == ms::MC => Some(t.mc),
                _ => None,
            }
        };
        for (v, e) in table.iter_mut().enumerate() {
            let sel = RtaSel(v as u16);
            let t_ = if sel.post() {
                tap::POST_EQ
            } else {
                tap::PRE_EQ
            };
            let s = sel.source();
            *e = if let Some(k) = sel.strip() {
                match strip_node(k) {
                    Some(n) => [Some(Port::node(n, t_)), None],
                    // main LR (stereo taps)
                    None => [
                        Some(Port::node(t.main, tap::stereo(t_, 0))),
                        Some(Port::node(t.main, tap::stereo(t_, 1))),
                    ],
                }
            } else if s == src::MONITOR {
                [
                    Some(Port::node(t.main, tap::stereo(tap::POST, 0))),
                    Some(Port::node(t.main, tap::stereo(tap::POST, 1))),
                ]
            } else if let Some((k, side)) = sel.geq() {
                match (sel.post(), side, t.fx.get(k)) {
                    (true, Some(sd), Some(&n)) => [Some(Port::node(n, sd as u32)), None],
                    (true, None, Some(&n)) => [Some(Port::node(n, 0)), Some(Port::node(n, 1))],
                    _ => [None, None],
                }
            } else {
                [None, None]
            };
        }
        Self {
            table: table.into_boxed_slice(),
        }
    }

    /// The port(s) of `sel`.
    pub fn ports(&self, sel: RtaSel) -> [Option<Port>; 2] {
        self.table.get(sel.index()).copied().unwrap_or([None, None])
    }

    /// Latch the feed's selection and push its block of the last cycle. RT-safe.
    #[inline]
    pub fn capture(&self, feed: &RtaFeed, engine: &crate::sched::Engine) {
        let Some(sel) = feed.latch() else { return };
        match self.table.get(sel.index()) {
            Some(&[Some(l), Some(r)]) => feed.push_stereo(engine.port(l), engine.port(r)),
            Some(&[Some(m), None]) => feed.push_mono(engine.port(m)),
            _ => {}
        }
    }
}

/// Consumer position in an [`RtaFeed`] ring (one reader).
#[derive(Debug, Default)]
pub struct RtaReader {
    pos: u64,
    lapped: u64,
}

impl RtaReader {
    /// Start at the newest sample.
    pub fn at_end(feed: &RtaFeed) -> Self {
        Self {
            pos: feed.written(),
            lapped: 0,
        }
    }

    /// Times the reader fell more than half a ring behind (or was overwritten) and skipped ahead.
    pub fn lapped(&self) -> u64 {
        self.lapped
    }

    /// Copy up to `out.len()` new samples (oldest first); returns the count. Never allocates.
    pub fn read(&mut self, feed: &RtaFeed, out: &mut [f32]) -> usize {
        let cap = feed.ring.len() as u64;
        let w = feed.written();
        if w < self.pos {
            self.pos = w; // feed restarted
        }
        if w - self.pos > cap / 2 {
            self.pos = w - cap / 2;
            self.lapped += 1;
        }
        let n = ((w - self.pos) as usize).min(out.len());
        let mask = feed.ring.len() - 1;
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = f32::from_bits(feed.ring[(self.pos as usize + i) & mask].load(Relaxed));
        }
        // a producer that wrapped onto the copied range invalidates it
        if feed.written() - self.pos > cap {
            self.pos = feed.written();
            self.lapped += 1;
            return 0;
        }
        self.pos += n as u64;
        n
    }
}

/// `/-prefs/rta/det`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RtaDetector {
    #[default]
    Peak,
    Rms,
}

impl RtaDetector {
    /// From the enum index (PEAK, RMS).
    pub fn from_index(i: u32) -> Self {
        if i == 1 {
            RtaDetector::Rms
        } else {
            RtaDetector::Peak
        }
    }
}

/// Analyser settings from the console state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RtaSettings {
    /// `/-stat/rtasource` (None: no valid source).
    pub sel: Option<RtaSel>,
    pub detector: RtaDetector,
    /// `/-prefs/rta/decay` (s).
    pub decay_s: f32,
}

impl Default for RtaSettings {
    fn default() -> Self {
        Self {
            sel: None,
            detector: RtaDetector::Peak,
            decay_s: 1.0,
        }
    }
}

/// Fall rate (dB/s) for a `/-prefs/rta/decay` time (s): 20 dB per `decay` [L].
pub fn decay_db_per_s(decay_s: f32) -> f32 {
    20.0 / decay_s.clamp(0.05, 60.0)
}

/// -3 dB half-width parameter of one of two identical cascaded band-pass sections: the pair's
/// response `1/(1+u²)` is -3 dB at `u = sqrt(sqrt(2) - 1)`.
const CASCADE_U: f64 = 0.643_594_252_905_582_6;

/// The band filter bank, detector and decay (non-RT; see the module docs). Never allocates
/// after construction.
pub struct RtaAnalyser {
    fs: f64,
    /// Per band: b0 (= -b2), a1, a2 of each (identical) section; `active` = below 0.45 fs.
    b0: [f64; RTA_BANDS],
    a1: [f64; RTA_BANDS],
    a2: [f64; RTA_BANDS],
    active: usize,
    s1: [f64; RTA_BANDS],
    s2: [f64; RTA_BANDS],
    s3: [f64; RTA_BANDS],
    s4: [f64; RTA_BANDS],
    peak: [f64; RTA_BANDS],
    sum_sq: [f64; RTA_BANDS],
    n: u64,
    disp: [f32; RTA_BANDS],
    detector: RtaDetector,
    decay_s: f32,
}

impl std::fmt::Debug for RtaAnalyser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtaAnalyser")
            .field("fs", &self.fs)
            .field("bands", &self.active)
            .field("detector", &self.detector)
            .field("decay_s", &self.decay_s)
            .finish()
    }
}

impl RtaAnalyser {
    /// Analyser for sample rate `fs`.
    pub fn new(fs: f64) -> Self {
        let mut a = Self {
            fs: 0.0,
            b0: [0.0; RTA_BANDS],
            a1: [0.0; RTA_BANDS],
            a2: [0.0; RTA_BANDS],
            active: 0,
            s1: [0.0; RTA_BANDS],
            s2: [0.0; RTA_BANDS],
            s3: [0.0; RTA_BANDS],
            s4: [0.0; RTA_BANDS],
            peak: [0.0; RTA_BANDS],
            sum_sq: [0.0; RTA_BANDS],
            n: 0,
            disp: [RTA_FLOOR_DB; RTA_BANDS],
            detector: RtaDetector::Peak,
            decay_s: 1.0,
        };
        a.set_sample_rate(fs);
        a
    }

    /// Sample rate the filters are designed for.
    pub fn sample_rate(&self) -> f64 {
        self.fs
    }

    /// Bands analysed at this rate (the rest read as silence).
    pub fn active_bands(&self) -> usize {
        self.active
    }

    /// Redesign the filters for `fs` and reset.
    pub fn set_sample_rate(&mut self, fs: f64) {
        self.fs = fs;
        let bw = 2f64.powf(1.0 / 10.0);
        let q_band = bw.sqrt() / (bw - 1.0);
        // per-section Q, as a bandwidth in octaves (RBJ: 1/Q = 2 sinh(ln2/2 * BW))
        let q = CASCADE_U * q_band;
        let bw_oct = 2.0 / std::f64::consts::LN_2 * (1.0 / (2.0 * q)).asinh();
        self.active = 0;
        for k in 0..RTA_BANDS {
            let f0 = band_freq(k);
            if fs <= 0.0 || f0 >= 0.45 * fs {
                self.b0[k] = 0.0;
                self.a1[k] = 0.0;
                self.a2[k] = 0.0;
                continue;
            }
            self.active = k + 1;
            let w0 = std::f64::consts::TAU * f0 / fs;
            // bandwidth form: keeps the octave width near Nyquist (bilinear warping)
            let alpha = w0.sin() * (std::f64::consts::LN_2 / 2.0 * bw_oct * w0 / w0.sin()).sinh();
            let a0 = 1.0 + alpha;
            self.b0[k] = alpha / a0;
            self.a1[k] = -2.0 * w0.cos() / a0;
            self.a2[k] = (1.0 - alpha) / a0;
        }
        self.reset();
    }

    /// Peak or RMS.
    pub fn set_detector(&mut self, d: RtaDetector) {
        self.detector = d;
    }

    /// Decay time (s), see [`decay_db_per_s`].
    pub fn set_decay(&mut self, decay_s: f32) {
        self.decay_s = decay_s;
    }

    /// Apply detector and decay.
    pub fn configure(&mut self, s: &RtaSettings) {
        self.detector = s.detector;
        self.decay_s = s.decay_s;
    }

    /// Clear the filter states, the open interval and the display.
    pub fn reset(&mut self) {
        self.s1 = [0.0; RTA_BANDS];
        self.s2 = [0.0; RTA_BANDS];
        self.s3 = [0.0; RTA_BANDS];
        self.s4 = [0.0; RTA_BANDS];
        self.clear_interval();
        self.disp = [RTA_FLOOR_DB; RTA_BANDS];
    }

    fn clear_interval(&mut self) {
        self.peak = [0.0; RTA_BANDS];
        self.sum_sq = [0.0; RTA_BANDS];
        self.n = 0;
    }

    /// Run `x` through the bank, accumulating the open interval. Never allocates.
    pub fn process(&mut self, x: &[f32]) {
        let m = self.active;
        let (b0, a1, a2) = (&self.b0[..m], &self.a1[..m], &self.a2[..m]);
        let (s1, s2) = (&mut self.s1[..m], &mut self.s2[..m]);
        let (s3, s4) = (&mut self.s3[..m], &mut self.s4[..m]);
        let (pk, sq) = (&mut self.peak[..m], &mut self.sum_sq[..m]);
        for &v in x {
            let v = v as f64;
            // band-independent inner loop over struct-of-arrays: vectorises across bands
            for k in 0..m {
                // section 1 (TDF-II, b1 = 0, b2 = -b0)
                let y = b0[k] * v + s1[k];
                s1[k] = s2[k] - a1[k] * y;
                s2[k] = -b0[k] * v - a2[k] * y;
                // section 2
                let z = b0[k] * y + s3[k];
                s3[k] = s4[k] - a1[k] * z;
                s4[k] = -b0[k] * y - a2[k] * z;
                pk[k] = pk[k].max(z.abs());
                sq[k] += z * z;
            }
        }
        self.n += x.len() as u64;
        // keep denormals out of the long decays
        for k in 0..m {
            for s in [&mut s1[k], &mut s2[k], &mut s3[k], &mut s4[k]] {
                if s.abs() < 1e-30 {
                    *s = 0.0;
                }
            }
        }
    }

    /// Close the interval: detector level per band (dBFS), then decay over `dt` seconds.
    /// Returns the displayed levels. An interval without samples only decays.
    pub fn frame(&mut self, dt: f32) -> &[f32; RTA_BANDS] {
        let fall = decay_db_per_s(self.decay_s) * dt.max(0.0);
        let n = self.n as f64;
        for k in 0..RTA_BANDS {
            let lvl = if self.n == 0 || k >= self.active {
                RTA_FLOOR_DB
            } else {
                let db = match self.detector {
                    RtaDetector::Peak => 20.0 * self.peak[k].log10(),
                    RtaDetector::Rms => 10.0 * (self.sum_sq[k] / n).log10(),
                };
                if db.is_finite() {
                    (db as f32).max(RTA_FLOOR_DB)
                } else {
                    RTA_FLOOR_DB
                }
            };
            let d = &mut self.disp[k];
            *d = if lvl >= *d { lvl } else { lvl.max(*d - fall) };
        }
        self.clear_interval();
        &self.disp
    }

    /// Displayed levels of the last frame (dBFS).
    pub fn levels(&self) -> &[f32; RTA_BANDS] {
        &self.disp
    }
}

/// Store glue (control side): keeps `/-stat/rtasource` as the console does and reads the
/// analyser settings. See the module docs for the encoding.
///
/// * a client set of `/-action/setrtasrc v` (`v >= 0`) sets `/-stat/rtasource = v` (X32-Edit
///   sends this whenever its RTA window, channel EQ or GEQ page changes source);
/// * a change of `/-prefs/rta/source`, `pos`, `options`, `/-stat/selidx` or `/-stat/solo` (and
///   [`RtaControl::new`]) recomputes `/-stat/rtasource` with [`rtasource_from_prefs`] (the console's own RTA
///   source logic, mirrored from X32-Edit);
/// * the selection is whatever `/-stat/rtasource` holds.
#[derive(Debug)]
pub struct RtaControl {
    ids: Option<Ids>,
    last_action: Option<i32>,
    last_prefs: Option<[i32; 5]>,
}

#[derive(Debug, Clone, Copy)]
struct Ids {
    action: ParamId,
    stat: ParamId,
    source: ParamId,
    pos: ParamId,
    options: ParamId,
    det: ParamId,
    decay: ParamId,
    selidx: ParamId,
    solo: Option<ParamId>,
}

fn int_of(v: Option<Value>) -> i32 {
    match v {
        Some(Value::Int(i)) => i,
        Some(Value::Enum(e)) | Some(Value::Bitset(e)) => e as i32,
        Some(Value::Float(f)) => f as i32,
        _ => 0,
    }
}

impl RtaControl {
    /// For the store's schema (inert if the schema lacks the RTA parameters).
    pub fn new(store: &ParamStore) -> Self {
        let s = store.schema();
        let p = |path: &str| s.lookup_param(path);
        let ids = (|| {
            Some(Ids {
                action: p("/-action/setrtasrc")?,
                stat: p("/-stat/rtasource")?,
                source: p("/-prefs/rta/source")?,
                pos: p("/-prefs/rta/pos")?,
                options: p("/-prefs/rta/options")?,
                det: p("/-prefs/rta/det")?,
                decay: p("/-prefs/rta/decay")?,
                selidx: p("/-stat/selidx")?,
                solo: p("/-stat/solo"),
            })
        })();
        let mut c = Self {
            ids,
            last_action: ids.map(|i| int_of(store.get(i.action))),
            last_prefs: None,
        };
        // the console derives its RTA source from the prefs at start
        c.sync(store);
        c
    }

    /// Bring `/-stat/rtasource` up to date and return the settings. Control thread; cheap
    /// (a handful of atomic loads unless something changed).
    pub fn sync(&mut self, store: &ParamStore) -> RtaSettings {
        let Some(i) = self.ids else {
            return RtaSettings::default();
        };
        let get = |id| int_of(store.get(id));
        let mut stat = get(i.stat);
        let solo = i.solo.map_or(0, get);
        let prefs = [
            get(i.source),
            get(i.pos),
            get(i.options),
            get(i.selidx),
            solo,
        ];
        if self.last_prefs != Some(prefs) {
            self.last_prefs = Some(prefs);
            let [source, pos, options, selidx, solo] = prefs;
            let v = rtasource_from_prefs(
                source,
                pos == 1,
                selidx,
                options & 0x20 != 0 && solo != 0,
                stat,
            );
            if v != stat {
                stat = v;
                let _ = store.set(i.stat, Value::Int(stat), ORIGIN_LOCAL);
            }
        }
        // after the prefs: a client's explicit choice in the same tick wins
        let action = get(i.action);
        if self.last_action != Some(action) {
            self.last_action = Some(action);
            if action >= 0 && action != stat {
                stat = action;
                let _ = store.set(i.stat, Value::Int(stat), ORIGIN_LOCAL);
            }
        }
        let decay_s = match store.get(i.decay) {
            Some(Value::Float(f)) => f,
            _ => 1.0,
        };
        RtaSettings {
            sel: RtaSel::from_index(stat),
            detector: RtaDetector::from_index(get(i.det) as u32),
            decay_s,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(f: f64, fs: f64, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (std::f64::consts::TAU * f * i as f64 / fs).sin() as f32)
            .collect()
    }

    /// Settle on a sine for `settle` s, then measure `meas` s with no decay carry-over.
    fn measure(fs: f64, f: f64, amp: f32, det: RtaDetector) -> [f32; RTA_BANDS] {
        let mut a = RtaAnalyser::new(fs);
        a.set_detector(det);
        // the 20 Hz band (1.4 Hz wide) rings for ~0.5 s: settle 1 s on low bands
        let settle = if f < 200.0 { 1.0 } else { 0.15 };
        let n0 = (fs * settle) as usize;
        let x = sine(f, fs, amp, n0 + (fs * 0.1) as usize);
        a.process(&x[..n0]);
        a.frame(0.0);
        a.disp = [RTA_FLOOR_DB; RTA_BANDS];
        a.process(&x[n0..]);
        *a.frame(0.0)
    }

    #[test]
    fn band_layout_matches_x32_list() {
        // DOC p.19 list (rounded): first, 1.01k, 10.00k, last
        let r = |k: usize| band_freq(k);
        assert!((r(0) - 19.53).abs() < 0.01, "{}", r(0));
        assert!((r(1) - 20.93).abs() < 0.01);
        assert_eq!(r(57).round(), 1015.0);
        assert_eq!(r(RTA_10K_BAND), 10_000.0);
        assert!((r(99) - 18_660.7).abs() < 0.5, "{}", r(99));
        // spot checks of the printed list (Hz, rounded as printed)
        for (k, want) in [
            (10, 39.0),
            (20, 78.0),
            (40, 313.0),
            (50, 625.0),
            (80, 5000.0),
        ] {
            assert!((r(k) - want).abs() / want < 0.005, "band {k}: {}", r(k));
        }
        assert_eq!(RtaAnalyser::new(48_000.0).active_bands(), RTA_BANDS);
        assert_eq!(RtaAnalyser::new(44_100.0).active_bands(), RTA_BANDS);
        let a = RtaAnalyser::new(32_000.0);
        assert!(a.active_bands() < RTA_BANDS);
        assert!(band_freq(a.active_bands() - 1) < 0.45 * 32_000.0);
    }

    /// A sine at a band centre reads 0 dB in that band and falls off in the neighbours (fast,
    /// sampled bands; every band in `band_accuracy_all_centres`).
    #[test]
    fn band_accuracy_at_centres() {
        for k in [3usize, 33, 57, 90, 99] {
            check_band(48_000.0, k);
        }
        check_band(44_100.0, 70);
    }

    fn check_band(fs: f64, k: usize) {
        let l = measure(fs, band_freq(k), 1.0, RtaDetector::Peak);
        let (best, _) = l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert_eq!(best, k, "band {k} at {fs}");
        assert!(l[k].abs() < 0.3, "band {k} at {fs} reads {} dB", l[k]);
        for (j, &v) in l.iter().enumerate() {
            let d = j.abs_diff(k);
            if d == 1 {
                assert!(v < l[k] - 4.0, "band {k}: neighbour {j} {v}");
            } else if d >= 3 {
                assert!(v < l[k] - 15.0, "band {k}: band {j} {v}");
            }
        }
    }

    #[test]
    #[ignore = "slow: run with make check-full"]
    fn band_accuracy_all_centres() {
        for k in 0..RTA_BANDS {
            check_band(48_000.0, k);
        }
    }

    #[test]
    fn detectors_and_level_tracking() {
        let fs = 48_000.0;
        let k = 57;
        let p = measure(fs, band_freq(k), 0.1, RtaDetector::Peak)[k];
        assert!((p + 20.0).abs() < 0.3, "peak {p}");
        let r = measure(fs, band_freq(k), 1.0, RtaDetector::Rms)[k];
        assert!((r + 3.01).abs() < 0.3, "rms {r}");
        let p = measure(44_100.0, band_freq(85), 0.5, RtaDetector::Peak)[85];
        assert!((p + 6.02).abs() < 0.3, "44.1k {p}");
    }

    /// Paul Kellet's pink filter on a xorshift white source (±0.05 dB of 1/f above 10 Hz).
    pub(crate) fn pink(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed.max(1);
        let mut b = [0.0f64; 7];
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                let w = (s as f64 / u32::MAX as f64) * 2.0 - 1.0;
                b[0] = 0.99886 * b[0] + w * 0.0555179;
                b[1] = 0.99332 * b[1] + w * 0.0750759;
                b[2] = 0.96900 * b[2] + w * 0.1538520;
                b[3] = 0.86650 * b[3] + w * 0.3104856;
                b[4] = 0.55000 * b[4] + w * 0.5329522;
                b[5] = -0.7616 * b[5] - w * 0.0168980;
                let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
                b[6] = w * 0.115926;
                (p * 0.11) as f32
            })
            .collect()
    }

    /// Pink noise (equal power per octave) reads flat across the constant-Q bands (RMS over a
    /// long interval). Bands below ~150 Hz are too narrow for a short noise test (variance).
    fn pink_flatness(secs: f64, from: usize, tol: f32) {
        let fs = 48_000.0;
        let mut a = RtaAnalyser::new(fs);
        a.set_detector(RtaDetector::Rms);
        let x = pink((fs * (secs + 0.5)) as usize, 0x1234_5678);
        a.process(&x[..(fs * 0.5) as usize]);
        a.frame(0.0);
        a.disp = [RTA_FLOOR_DB; RTA_BANDS];
        a.process(&x[(fs * 0.5) as usize..]);
        let l = *a.frame(0.0);
        let band = &l[from..96];
        let mean = band.iter().sum::<f32>() / band.len() as f32;
        for (j, &v) in band.iter().enumerate() {
            assert!(
                (v - mean).abs() < tol,
                "band {} reads {v:.2} dB, mean {mean:.2}",
                from + j
            );
        }
    }

    #[test]
    fn pink_noise_is_flat() {
        pink_flatness(3.0, 45, 1.5);
    }

    #[test]
    #[ignore = "slow: run with make check-full"]
    fn pink_noise_is_flat_long() {
        pink_flatness(30.0, 25, 1.0);
    }

    #[test]
    fn decay_is_linear_in_db() {
        let fs = 48_000.0;
        let mut a = RtaAnalyser::new(fs);
        a.set_decay(0.5); // 40 dB/s
        a.process(&sine(band_freq(57), fs, 1.0, 24_000));
        let k = 57;
        a.frame(0.05);
        // the first silent interval still holds the filter's ring-down peak
        a.process(&vec![0.0; 2400]);
        let start = a.frame(0.05)[k];
        a.process(&vec![0.0; 2400]);
        let next = a.frame(0.05)[k];
        assert!(
            (start - next - 40.0 * 0.05).abs() < 1e-3,
            "{start} -> {next}"
        );
        for _ in 0..200 {
            a.frame(0.05);
        }
        assert_eq!(a.levels()[k], RTA_FLOOR_DB);
    }

    #[test]
    fn ring_single_producer_reader() {
        let feed = RtaFeed::new(256);
        assert_eq!(feed.capacity(), 256);
        let mut rd = RtaReader::at_end(&feed);
        let mut out = [0.0f32; 512];
        assert_eq!(rd.read(&feed, &mut out), 0);
        feed.push_stereo(&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]);
        assert_eq!(rd.read(&feed, &mut out), 3);
        assert_eq!(&out[..3], &[2.0, 2.0, 2.0]);
        // lapped: keeps the newest half ring
        for i in 0..10 {
            feed.push_mono(&[i as f32; 64]);
        }
        let n = rd.read(&feed, &mut out);
        assert_eq!(n, 128);
        assert_eq!(rd.lapped(), 1);
        assert_eq!(out[0], 8.0);
        assert_eq!(out[127], 9.0);
    }

    #[test]
    fn selection_encoding() {
        // X32-Edit RtaModule::setrtasource
        assert_eq!(rtasource_from_prefs(0, false, 17, false, 0), 17);
        assert_eq!(rtasource_from_prefs(0, true, 17, false, 0), 17 + 98);
        assert_eq!(rtasource_from_prefs(1, true, 17, false, 0), 72 + 98);
        assert_eq!(rtasource_from_prefs(2, false, 17, false, 0), 0);
        assert_eq!(rtasource_from_prefs(73, false, 17, false, 0), 71);
        assert_eq!(rtasource_from_prefs(-1, true, 17, false, 80), 80 + 98);
        assert_eq!(rtasource_from_prefs(-1, false, 17, false, 80 + 98), 80);
        assert_eq!(rtasource_from_prefs(5, false, 17, true, 0), 72);
        let s = RtaSel::from_index(98 + 70).unwrap();
        assert_eq!((s.source(), s.post(), s.strip()), (70, true, Some(70)));
        assert_eq!(RtaSel::from_index(196), None);
        assert_eq!(RtaSel::from_index(-1), None);
        assert_eq!(
            RtaSel::new(src::GEQ + 5, false).unwrap().geq(),
            Some((2, Some(1)))
        );
        assert_eq!(
            RtaSel::new(src::GEQ_STEREO + 7, true).unwrap().geq(),
            Some((7, None))
        );
        assert_eq!(RtaSel::new(src::MONITOR, true).unwrap().strip(), None);
        assert_eq!(RtaSel::new(98, false), None);
    }

    #[test]
    fn latch_and_epoch() {
        let feed = RtaFeed::shared();
        assert_eq!(feed.latch(), None);
        let e0 = feed.epoch();
        feed.request(RtaSel::new(3, false));
        assert_eq!(feed.active(), None, "not before the latch");
        assert_eq!(feed.latch(), RtaSel::new(3, false));
        assert_eq!(feed.epoch(), e0 + 1);
        feed.latch();
        assert_eq!(feed.epoch(), e0 + 1, "unchanged selection keeps the epoch");
    }

    #[test]
    fn port_table_covers_strips_monitor_and_geq() {
        use crate::topology::Placeholders;
        let mut routing =
            crate::routing::RoutingSender::new(crate::routing::RoutingTable::silent());
        let (_, t) =
            crate::topology::build_routed(64, 48_000.0, &mut Placeholders, &mut routing).unwrap();
        let p = RtaPorts::for_console(&t);
        let sel = |v| p.ports(RtaSel::from_index(v).unwrap());
        assert_eq!(sel(0), [Some(Port::node(t.inputs[0], tap::PRE_EQ)), None]);
        assert_eq!(
            sel(98 + 48),
            [Some(Port::node(t.buses[0], tap::POST_EQ)), None]
        );
        assert_eq!(
            sel(64),
            [Some(Port::node(t.matrices[0], tap::PRE_EQ)), None]
        );
        assert_eq!(sel(71), [Some(Port::node(t.mc, tap::PRE_EQ)), None]);
        assert_eq!(
            sel(70),
            [
                Some(Port::node(t.main, tap::stereo(tap::PRE_EQ, 0))),
                Some(Port::node(t.main, tap::stereo(tap::PRE_EQ, 1)))
            ]
        );
        assert_eq!(
            sel(72)[0],
            Some(Port::node(t.main, tap::stereo(tap::POST, 0)))
        );
        assert_eq!(sel(73), [None, None]);
        assert_eq!(sel(74 + 3), [None, None], "GEQ input: pushed by its rack");
        assert_eq!(sel(98 + 74 + 3), [Some(Port::node(t.fx[1], 1)), None]);
        assert_eq!(
            sel(98 + 90 + 2),
            [Some(Port::node(t.fx[2], 0)), Some(Port::node(t.fx[2], 1))]
        );
    }

    #[test]
    fn control_follows_action_and_prefs() {
        let store = x32_model::power_on();
        let s = store.schema();
        let id = |p: &str| s.lookup_param(p).unwrap();
        let mut c = RtaControl::new(&store);
        // power-on: source 1 (monitor), POST
        let st = c.sync(&store);
        assert_eq!(st.sel, RtaSel::new(src::MONITOR, true));
        assert_eq!(int_of(store.get(id("/-stat/rtasource"))), 72 + 98);
        // X32-Edit: /-action/setrtasrc 17 (ch 18 pre EQ)
        store
            .set(id("/-action/setrtasrc"), Value::Int(17), 1)
            .unwrap();
        assert_eq!(c.sync(&store).sel, RtaSel::new(17, false));
        assert_eq!(int_of(store.get(id("/-stat/rtasource"))), 17);
        // prefs: source "selected", POST; selection ch 5
        store.set(id("/-stat/selidx"), Value::Enum(4), 1).unwrap();
        store
            .set(id("/-prefs/rta/source"), Value::Int(0), 1)
            .unwrap();
        assert_eq!(c.sync(&store).sel, RtaSel::new(4, true));
        store.set(id("/-stat/selidx"), Value::Enum(50), 1).unwrap();
        assert_eq!(c.sync(&store).sel, RtaSel::new(50, true));
        store.set(id("/-prefs/rta/det"), Value::Enum(1), 1).unwrap();
        store
            .set(id("/-prefs/rta/decay"), Value::Float(4.0), 1)
            .unwrap();
        let st = c.sync(&store);
        assert_eq!(st.detector, RtaDetector::Rms);
        assert!((st.decay_s - 4.0).abs() < 0.1, "{}", st.decay_s);
    }

    /// Analyser cost (printed): one second of 48 kHz audio through all 100 bands.
    #[test]
    fn analyser_cost() {
        let fs = 48_000.0;
        let mut a = RtaAnalyser::new(fs);
        let x = sine(997.0, fs, 0.5, 48_000);
        let t = std::time::Instant::now();
        a.process(&x);
        a.frame(1.0);
        eprintln!("rta analyser: 1 s of 48 kHz audio in {:?}", t.elapsed());
    }
}
