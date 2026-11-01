//! Engineer loudness metering (X056): a lock-free stereo capture ring of one selectable tap (main
//! LR by default, or a bus / matrix / M/C / the monitor) and the off-RT analyser that turns it
//! into LUFS momentary / short-term / integrated, LRA, true peak (current and max), PLR and
//! phase correlation.
//!
//! Same pattern as the RTA ([`crate::rta`], X039):
//!
//! ```text
//! control: LoudnessFeed::request(tap)
//! RT driver thread, after each cycle (meters::PortMeters::capture):
//!   LoudnessFeed::latch ─▶ the tap's port(s) (LoudnessPorts table) ─push─▶ L / R rings
//! non-RT (the daemon's `x32-loudness` thread): LoudnessReader ─▶ LoudnessAnalyser ─▶ reading
//! ```
//!
//! * **Taps** ([`LoudnessTap`]) are post-fader (`POST`), i.e. what the strip sends on:
//!   `main` (main LR, stereo), `mc` (mono / centre), `bus N` / `mtx N` (mono), `bus N-N+1` /
//!   `mtx N-N+1` (a pair measured as L / R: a stereo-linked bus or matrix), `mon` (the monitor
//!   node's L / R: solo bus or monitor source after level / dim, X038).
//! * **Mono taps** are measured as one channel (BS.1770: a mono programme is one channel, not dual
//!   mono, so a 0 dBFS sine reads -3.01 LUFS); correlation is not reported for them.
//! * **RT cost**: one relaxed load + compare per cycle and one block copy per side. No locks, no
//!   allocation (`tests/alloc_console.rs` runs the metered console, capture included, under a
//!   counting allocator; `benches/console.rs` includes the capture in the cycle cost).
//! * **Ring**: 65536 frames per side (1.4 s at 48 kHz, 0.68 s at 96 kHz), overwrite-on-full;
//!   [`LoudnessReader`] detects being lapped and resynchronises (the analyser then misses audio,
//!   counted in [`LoudnessReading::lapped`]).
//! * **Analysis** ([`LoudnessAnalyser`]): x32-dsp `loudness` meters (EBU Tech 3341 / 3342 tested):
//!   momentary (400 ms), short-term (3 s), integrated (gated, since reset), LRA, true peak (4x
//!   oversampled, BS.1770-4 Annex 2) as the max since reset and the max of the last second,
//!   PLR = true-peak max - integrated, correlation (one-pole averaged, 0.3 s). A tap change or a
//!   sample-rate change resets it; [`LoudnessAnalyser::reset`] restarts the integration.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

use x32_dsp::loudness::{CorrelationMeter, LoudnessMeter, TruePeakMeter};

use crate::graph::Port;
use crate::strip::tap;
use crate::topology::{Topology, BUSES, MATRICES};

/// Ring capacity per side (frames).
pub const LOUDNESS_RING: usize = 1 << 16;
/// Correlation meter time constant (s).
pub const CORRELATION_TAU_S: f64 = 0.3;
/// Window of the "current" true peak (s), in 100 ms bins.
pub const TP_WINDOW_BINS: usize = 10;

const CODE_MAIN: u32 = 0;
const CODE_MC: u32 = 1;
const CODE_MON: u32 = 2;
const CODE_BUS: u32 = 16;
const CODE_BUS_PAIR: u32 = 32;
const CODE_MTX: u32 = 48;
const CODE_MTX_PAIR: u32 = 56;
/// Size of the tap code space.
const CODES: usize = 64;
const NO_TAP: u32 = u32::MAX;

/// A loudness tap (see the module docs). Bus / matrix numbers are 0-based here, 1-based in text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LoudnessTap {
    /// Main LR, post fader (stereo).
    #[default]
    Main,
    /// Mono / centre, post fader.
    Mc,
    /// Monitor L / R (what cr / phones play, before the reference A/B).
    Monitor,
    /// Bus `n` (0..16), post fader (mono).
    Bus(u8),
    /// Buses `n` and `n + 1` as L / R.
    BusPair(u8),
    /// Matrix `n` (0..6), post fader (mono).
    Mtx(u8),
    /// Matrices `n` and `n + 1` as L / R.
    MtxPair(u8),
}

impl LoudnessTap {
    /// The atomic code.
    pub fn code(self) -> u32 {
        match self {
            LoudnessTap::Main => CODE_MAIN,
            LoudnessTap::Mc => CODE_MC,
            LoudnessTap::Monitor => CODE_MON,
            LoudnessTap::Bus(n) => CODE_BUS + n as u32,
            LoudnessTap::BusPair(n) => CODE_BUS_PAIR + n as u32,
            LoudnessTap::Mtx(n) => CODE_MTX + n as u32,
            LoudnessTap::MtxPair(n) => CODE_MTX_PAIR + n as u32,
        }
    }

    /// From a code (`None`: out of range).
    pub fn from_code(c: u32) -> Option<Self> {
        let t = match c {
            CODE_MAIN => LoudnessTap::Main,
            CODE_MC => LoudnessTap::Mc,
            CODE_MON => LoudnessTap::Monitor,
            c if (CODE_BUS..CODE_BUS + BUSES as u32).contains(&c) => {
                LoudnessTap::Bus((c - CODE_BUS) as u8)
            }
            c if (CODE_BUS_PAIR..CODE_BUS_PAIR + BUSES as u32 - 1).contains(&c) => {
                LoudnessTap::BusPair((c - CODE_BUS_PAIR) as u8)
            }
            c if (CODE_MTX..CODE_MTX + MATRICES as u32).contains(&c) => {
                LoudnessTap::Mtx((c - CODE_MTX) as u8)
            }
            c if (CODE_MTX_PAIR..CODE_MTX_PAIR + MATRICES as u32 - 1).contains(&c) => {
                LoudnessTap::MtxPair((c - CODE_MTX_PAIR) as u8)
            }
            _ => return None,
        };
        Some(t)
    }

    /// Stereo (two different signals) or mono.
    pub fn is_stereo(self) -> bool {
        !matches!(
            self,
            LoudnessTap::Mc | LoudnessTap::Bus(_) | LoudnessTap::Mtx(_)
        )
    }

    /// Every tap.
    pub fn all() -> impl Iterator<Item = LoudnessTap> {
        (0..CODES as u32).filter_map(LoudnessTap::from_code)
    }

    /// Parse `main` (`lr`), `mc` (`mono`), `mon` (`monitor`, `cr`), `bus N`, `bus N-M`, `mtx N`,
    /// `mtx N-M` (`M = N + 1`; also `busN`, `matrix N`). Case-insensitive.
    pub fn parse(s: &str) -> Result<Self, String> {
        let t = s.trim().to_ascii_lowercase();
        let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
        match compact.as_str() {
            "main" | "lr" | "mainlr" | "st" => return Ok(LoudnessTap::Main),
            "mc" | "mono" | "m/c" => return Ok(LoudnessTap::Mc),
            "mon" | "monitor" | "cr" => return Ok(LoudnessTap::Monitor),
            _ => {}
        }
        let bad = || {
            format!(
                "unknown loudness tap {s:?} (main, mc, mon, bus 1-16, bus 1-2, mtx 1-6, mtx 1-2)"
            )
        };
        let (kind, rest, count) = if let Some(r) = compact.strip_prefix("bus") {
            ("bus", r, BUSES)
        } else if let Some(r) = compact
            .strip_prefix("matrix")
            .or_else(|| compact.strip_prefix("mtx"))
        {
            ("mtx", r, MATRICES)
        } else {
            return Err(bad());
        };
        let num = |x: &str| -> Result<u8, String> {
            match x.parse::<usize>() {
                Ok(n) if (1..=count).contains(&n) => Ok((n - 1) as u8),
                _ => Err(format!("{kind} number {x:?} out of range 1-{count}")),
            }
        };
        let tap = match rest.split_once('-') {
            None => {
                let n = num(rest)?;
                if kind == "bus" {
                    LoudnessTap::Bus(n)
                } else {
                    LoudnessTap::Mtx(n)
                }
            }
            Some((a, b)) => {
                let (a, b) = (num(a)?, num(b)?);
                if b != a + 1 {
                    return Err(format!("{kind} pair must be N-N+1, not {rest}"));
                }
                if kind == "bus" {
                    LoudnessTap::BusPair(a)
                } else {
                    LoudnessTap::MtxPair(a)
                }
            }
        };
        Ok(tap)
    }
}

impl std::fmt::Display for LoudnessTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            LoudnessTap::Main => f.write_str("main"),
            LoudnessTap::Mc => f.write_str("mc"),
            LoudnessTap::Monitor => f.write_str("mon"),
            LoudnessTap::Bus(n) => write!(f, "bus {}", n + 1),
            LoudnessTap::BusPair(n) => write!(f, "bus {}-{}", n + 1, n + 2),
            LoudnessTap::Mtx(n) => write!(f, "mtx {}", n + 1),
            LoudnessTap::MtxPair(n) => write!(f, "mtx {}-{}", n + 1, n + 2),
        }
    }
}

/// Shared loudness capture state between control, RT and analyser (see the module docs).
pub struct LoudnessFeed {
    request: AtomicU32,
    active: AtomicU32,
    /// Bumped by [`LoudnessFeed::latch`] whenever the active tap changes.
    epoch: AtomicU32,
    l: Box<[AtomicU32]>,
    r: Box<[AtomicU32]>,
    write: AtomicU64,
    sample_rate: AtomicU32,
}

impl std::fmt::Debug for LoudnessFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoudnessFeed")
            .field("active", &self.active())
            .field("written", &self.written())
            .field("sample_rate", &self.sample_rate())
            .finish()
    }
}

impl Default for LoudnessFeed {
    fn default() -> Self {
        Self::new(LOUDNESS_RING)
    }
}

impl LoudnessFeed {
    /// A feed with rings of `capacity` frames (power of two, >= 64), requesting main LR.
    /// Allocates.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(64).next_power_of_two();
        let ring = || (0..cap).map(|_| AtomicU32::new(0)).collect();
        Self {
            request: AtomicU32::new(CODE_MAIN),
            active: AtomicU32::new(NO_TAP),
            epoch: AtomicU32::new(0),
            l: ring(),
            r: ring(),
            write: AtomicU64::new(0),
            sample_rate: AtomicU32::new(0),
        }
    }

    /// Ring capacity (frames).
    pub fn capacity(&self) -> usize {
        self.l.len()
    }

    /// Request a tap (`None`: capture off); takes effect at the next [`LoudnessFeed::latch`].
    pub fn request(&self, tap: Option<LoudnessTap>) {
        self.request
            .store(tap.map_or(NO_TAP, |t| t.code()), Relaxed);
    }

    /// The requested tap.
    pub fn requested(&self) -> Option<LoudnessTap> {
        LoudnessTap::from_code(self.request.load(Relaxed))
    }

    /// Latch the requested tap for this cycle (driver thread, once per cycle). RT-safe.
    #[inline]
    pub fn latch(&self) -> Option<LoudnessTap> {
        let r = self.request.load(Relaxed);
        if self.active.load(Relaxed) != r {
            self.active.store(r, Relaxed);
            self.epoch.fetch_add(1, Release);
        }
        LoudnessTap::from_code(r)
    }

    /// The tap of the current cycle.
    pub fn active(&self) -> Option<LoudnessTap> {
        LoudnessTap::from_code(self.active.load(Relaxed))
    }

    /// Tap changes latched so far.
    pub fn epoch(&self) -> u32 {
        self.epoch.load(Acquire)
    }

    /// Append a stereo block (equal lengths; the shorter one wins). RT-safe.
    #[inline]
    pub fn push(&self, l: &[f32], r: &[f32]) {
        let n = l.len().min(r.len());
        let w = self.write.load(Relaxed);
        let mask = self.l.len() - 1;
        for i in 0..n {
            let k = (w as usize + i) & mask;
            self.l[k].store(l[i].to_bits(), Relaxed);
            self.r[k].store(r[i].to_bits(), Relaxed);
        }
        self.write.store(w + n as u64, Release);
    }

    /// Frames written so far.
    pub fn written(&self) -> u64 {
        self.write.load(Acquire)
    }

    /// An audio session feeds the ring at `fs` (0 = detached).
    pub fn set_sample_rate(&self, fs: u32) {
        self.sample_rate.store(fs, Release);
    }

    /// Sample rate of the feeding session (0 = none).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Acquire)
    }
}

/// Port pair of every tap. Built on the control thread from a [`Topology`]; capture is RT-safe.
#[derive(Clone, Debug)]
pub struct LoudnessPorts {
    table: Box<[Option<[Port; 2]>]>,
}

impl LoudnessPorts {
    /// The table for `t` (post-fader taps, see the module docs). Allocates.
    pub fn for_console(t: &Topology) -> Self {
        let mut table = vec![None; CODES];
        let mono = |n| Port::node(n, tap::POST);
        for tap_ in LoudnessTap::all() {
            let p = match tap_ {
                LoudnessTap::Main => [
                    Port::node(t.main, tap::stereo(tap::POST, 0)),
                    Port::node(t.main, tap::stereo(tap::POST, 1)),
                ],
                LoudnessTap::Mc => [mono(t.mc), mono(t.mc)],
                LoudnessTap::Monitor => [Port::node(t.monitor, 0), Port::node(t.monitor, 1)],
                LoudnessTap::Bus(n) => [mono(t.buses[n as usize]), mono(t.buses[n as usize])],
                LoudnessTap::BusPair(n) => {
                    [mono(t.buses[n as usize]), mono(t.buses[n as usize + 1])]
                }
                LoudnessTap::Mtx(n) => [mono(t.matrices[n as usize]), mono(t.matrices[n as usize])],
                LoudnessTap::MtxPair(n) => [
                    mono(t.matrices[n as usize]),
                    mono(t.matrices[n as usize + 1]),
                ],
            };
            table[tap_.code() as usize] = Some(p);
        }
        Self {
            table: table.into_boxed_slice(),
        }
    }

    /// The ports of `tap`.
    pub fn ports(&self, tap: LoudnessTap) -> Option<[Port; 2]> {
        self.table.get(tap.code() as usize).copied().flatten()
    }

    /// Latch the feed's tap and push its block of the last cycle. RT-safe.
    #[inline]
    pub fn capture(&self, feed: &LoudnessFeed, engine: &crate::sched::Engine) {
        let Some(t) = feed.latch() else { return };
        if let Some(Some([l, r])) = self.table.get(t.code() as usize) {
            feed.push(engine.port(*l), engine.port(*r));
        }
    }
}

/// Consumer position in a [`LoudnessFeed`] (one reader).
#[derive(Debug, Default)]
pub struct LoudnessReader {
    pos: u64,
    lapped: u64,
}

impl LoudnessReader {
    /// Start at the newest frame.
    pub fn at_end(feed: &LoudnessFeed) -> Self {
        Self {
            pos: feed.written(),
            lapped: 0,
        }
    }

    /// Times the reader fell behind by more than half a ring and skipped ahead.
    pub fn lapped(&self) -> u64 {
        self.lapped
    }

    /// Copy up to `min(l.len(), r.len())` new frames (oldest first); returns the count. Never
    /// allocates.
    pub fn read(&mut self, feed: &LoudnessFeed, l: &mut [f32], r: &mut [f32]) -> usize {
        let cap = feed.capacity() as u64;
        let w = feed.written();
        if w < self.pos {
            self.pos = w; // feed restarted
        }
        if w - self.pos > cap / 2 {
            self.pos = w - cap / 2;
            self.lapped += 1;
        }
        let n = ((w - self.pos) as usize).min(l.len()).min(r.len());
        let mask = feed.capacity() - 1;
        for i in 0..n {
            let k = (self.pos as usize + i) & mask;
            l[i] = f32::from_bits(feed.l[k].load(Relaxed));
            r[i] = f32::from_bits(feed.r[k].load(Relaxed));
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

/// One analyser reading (levels in LUFS / LU / dBTP; `None`: not measurable yet, or silence).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoudnessReading {
    /// The analysed tap (`None`: capture off).
    pub tap: Option<LoudnessTap>,
    /// Sample rate (0: no audio session).
    pub rate: u32,
    /// Audio analysed since the last reset (s).
    pub seconds: f64,
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    pub integrated: Option<f64>,
    /// Loudness range (LU).
    pub lra: Option<f64>,
    pub momentary_max: Option<f64>,
    pub short_term_max: Option<f64>,
    /// True peak of the last second (dBTP).
    pub true_peak: Option<f64>,
    /// True peak since the reset (dBTP).
    pub true_peak_max: Option<f64>,
    /// Peak-to-loudness ratio: true-peak max - integrated (LU).
    pub plr: Option<f64>,
    /// Phase correlation -1..+1 (stereo taps only).
    pub correlation: Option<f64>,
    /// Times the analyser fell behind the ring and lost audio.
    pub lapped: u64,
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

fn dbtp(lin: f32) -> Option<f64> {
    (lin > 0.0).then(|| 20.0 * (lin as f64).log10())
}

/// The off-RT analyser of a [`LoudnessFeed`] (see the module docs). Allocates only when the
/// tap or the sample rate changes.
pub struct LoudnessAnalyser {
    fs: u32,
    tap: Option<LoudnessTap>,
    epoch: u32,
    reader: LoudnessReader,
    lapped_base: u64,
    meter: LoudnessMeter,
    tp: TruePeakMeter,
    corr: CorrelationMeter,
    frames: u64,
    bin_len: usize,
    bin_fill: usize,
    bin_max: f32,
    bins: [f32; TP_WINDOW_BINS],
    bin_pos: usize,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
}

impl std::fmt::Debug for LoudnessAnalyser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoudnessAnalyser")
            .field("fs", &self.fs)
            .field("tap", &self.tap)
            .field("frames", &self.frames)
            .finish()
    }
}

impl LoudnessAnalyser {
    /// An analyser reading `feed` from now on.
    pub fn new(feed: &LoudnessFeed) -> Self {
        let fs = feed.sample_rate();
        let tap = feed.active().or(feed.requested());
        let mut a = Self {
            fs,
            tap,
            epoch: feed.epoch(),
            reader: LoudnessReader::at_end(feed),
            lapped_base: 0,
            meter: LoudnessMeter::new(1, 48_000.0),
            tp: TruePeakMeter::new(1),
            corr: CorrelationMeter::new(CORRELATION_TAU_S, 48_000.0),
            frames: 0,
            bin_len: 4800,
            bin_fill: 0,
            bin_max: 0.0,
            bins: [0.0; TP_WINDOW_BINS],
            bin_pos: 0,
            buf_l: vec![0.0; 4096],
            buf_r: vec![0.0; 4096],
        };
        a.rebuild();
        a
    }

    fn rebuild(&mut self) {
        let fs = if self.fs > 0 {
            self.fs as f64
        } else {
            48_000.0
        };
        let ch = if self.tap.is_none_or(|t| t.is_stereo()) {
            2
        } else {
            1
        };
        self.meter = LoudnessMeter::new(ch, fs);
        self.tp = TruePeakMeter::new(ch);
        self.corr = CorrelationMeter::new(CORRELATION_TAU_S, fs);
        self.bin_len = ((fs / 10.0).round() as usize).max(1);
        self.clear();
    }

    fn clear(&mut self) {
        self.meter.reset();
        self.tp.reset();
        self.corr.reset();
        self.frames = 0;
        self.bin_fill = 0;
        self.bin_max = 0.0;
        self.bins = [0.0; TP_WINDOW_BINS];
        self.bin_pos = 0;
        self.lapped_base = self.reader.lapped();
    }

    /// Restart every measurement (integrated, LRA, maxima, true-peak max).
    pub fn reset(&mut self) {
        self.clear();
    }

    /// The tap being analysed.
    pub fn tap(&self) -> Option<LoudnessTap> {
        self.tap
    }

    /// Analyse everything new in `feed`. Returns the frames analysed. A tap or sample-rate
    /// change resets the analyser first.
    pub fn poll(&mut self, feed: &LoudnessFeed) -> usize {
        let fs = feed.sample_rate();
        let epoch = feed.epoch();
        if fs != self.fs || epoch != self.epoch {
            self.fs = fs;
            self.epoch = epoch;
            self.tap = feed.active();
            self.reader = LoudnessReader::at_end(feed);
            self.rebuild();
        }
        if fs == 0 {
            return 0;
        }
        let mut total = 0;
        loop {
            let (mut bl, mut br) = (
                std::mem::take(&mut self.buf_l),
                std::mem::take(&mut self.buf_r),
            );
            let n = self.reader.read(feed, &mut bl, &mut br);
            if n > 0 {
                self.process(&bl[..n], &br[..n]);
            }
            self.buf_l = bl;
            self.buf_r = br;
            total += n;
            if n < self.buf_l.len() {
                break;
            }
        }
        total
    }

    /// Feed one stereo block directly (mono taps use `l`).
    pub fn process(&mut self, l: &[f32], r: &[f32]) {
        let stereo = self.meter.channels() == 2;
        let n = l.len().min(r.len());
        if stereo {
            self.meter.push_planar(&[&l[..n], &r[..n]]);
            self.corr.push_block(&l[..n], &r[..n]);
        } else {
            self.meter.push_planar(&[&l[..n]]);
        }
        let mut off = 0;
        while off < n {
            let take = (n - off).min(self.bin_len - self.bin_fill);
            let p = if stereo {
                self.tp
                    .push_planar(&[&l[off..off + take], &r[off..off + take]])
            } else {
                self.tp.push_planar(&[&l[off..off + take]])
            };
            self.bin_max = self.bin_max.max(p);
            self.bin_fill += take;
            off += take;
            if self.bin_fill == self.bin_len {
                self.bins[self.bin_pos] = self.bin_max;
                self.bin_pos = (self.bin_pos + 1) % TP_WINDOW_BINS;
                self.bin_fill = 0;
                self.bin_max = 0.0;
            }
        }
        self.frames += n as u64;
    }

    /// The current reading.
    pub fn reading(&self) -> LoudnessReading {
        let integrated = self.meter.integrated_lufs();
        let tp_max = dbtp(self.tp.peak());
        let tp_now = self.bins.iter().fold(self.bin_max, |m, &v| m.max(v));
        let stereo = self.meter.channels() == 2;
        LoudnessReading {
            tap: self.tap,
            rate: self.fs,
            seconds: if self.fs > 0 {
                self.frames as f64 / self.fs as f64
            } else {
                0.0
            },
            momentary: finite(self.meter.momentary()),
            short_term: finite(self.meter.short_term()),
            integrated,
            lra: self.meter.loudness_range(),
            momentary_max: finite(self.meter.momentary_max()),
            short_term_max: finite(self.meter.short_term_max()),
            true_peak: dbtp(tp_now),
            true_peak_max: tp_max,
            plr: match (tp_max, integrated) {
                (Some(p), Some(i)) => Some(p - i),
                _ => None,
            },
            correlation: (stereo && self.frames > 0).then(|| self.corr.value()),
            lapped: self.reader.lapped() - self.lapped_base,
        }
    }
}

/// Loudness of a whole programme (the reference track, X056).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProgrammeLoudness {
    pub integrated: Option<f64>,
    pub lra: Option<f64>,
    pub true_peak_max: Option<f64>,
}

/// Integrated loudness, LRA and true-peak max of planar stereo audio at `fs` (off-RT).
pub fn programme_loudness(l: &[f32], r: &[f32], fs: f64) -> ProgrammeLoudness {
    let mut m = LoudnessMeter::new(2, fs);
    let mut tp = TruePeakMeter::new(2);
    for (cl, cr) in l.chunks(8192).zip(r.chunks(8192)) {
        m.push_planar(&[cl, cr]);
        tp.push_planar(&[cl, cr]);
    }
    ProgrammeLoudness {
        integrated: m.integrated_lufs(),
        lra: m.loudness_range(),
        true_peak_max: dbtp(tp.peak()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    pub(crate) fn sine(fs: f64, secs: f64, f: f64, dbfs: f64) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (0..(fs * secs) as usize)
            .map(|i| (a * (2.0 * PI * f * i as f64 / fs).sin()) as f32)
            .collect()
    }

    #[test]
    fn tap_codes_and_text_round_trip() {
        let all: Vec<_> = LoudnessTap::all().collect();
        assert_eq!(all.len(), 3 + 16 + 15 + 6 + 5);
        for t in all {
            assert_eq!(LoudnessTap::from_code(t.code()), Some(t));
            assert_eq!(LoudnessTap::parse(&t.to_string()), Ok(t), "{t}");
        }
        assert_eq!(LoudnessTap::parse("LR"), Ok(LoudnessTap::Main));
        assert_eq!(LoudnessTap::parse("bus16"), Ok(LoudnessTap::Bus(15)));
        assert_eq!(
            LoudnessTap::parse("Matrix 2-3"),
            Ok(LoudnessTap::MtxPair(1))
        );
        assert_eq!(LoudnessTap::parse(" cr "), Ok(LoudnessTap::Monitor));
        for bad in ["bus 0", "bus 17", "bus 2-4", "mtx 6-7", "aux 1", "", "bus"] {
            assert!(LoudnessTap::parse(bad).is_err(), "{bad}");
        }
        assert!(!LoudnessTap::Bus(3).is_stereo() && LoudnessTap::BusPair(0).is_stereo());
        assert_eq!(LoudnessTap::from_code(CODE_BUS_PAIR + 15), None);
        assert_eq!(LoudnessTap::default(), LoudnessTap::Main);
    }

    #[test]
    fn ring_reader_and_lapping() {
        let feed = LoudnessFeed::new(256);
        let mut rd = LoudnessReader::at_end(&feed);
        let (mut l, mut r) = ([0.0f32; 512], [0.0f32; 512]);
        assert_eq!(rd.read(&feed, &mut l, &mut r), 0);
        feed.push(&[1.0, 2.0], &[3.0, 4.0]);
        assert_eq!(rd.read(&feed, &mut l, &mut r), 2);
        assert_eq!((&l[..2], &r[..2]), (&[1.0, 2.0][..], &[3.0, 4.0][..]));
        for i in 0..10 {
            feed.push(&[i as f32; 64], &[-(i as f32); 64]);
        }
        assert_eq!(rd.read(&feed, &mut l, &mut r), 128);
        assert_eq!(rd.lapped(), 1);
        assert_eq!((l[0], r[127]), (8.0, -9.0));
    }

    #[test]
    fn latch_epoch_and_default_tap() {
        let feed = LoudnessFeed::default();
        assert_eq!(feed.requested(), Some(LoudnessTap::Main));
        assert_eq!(feed.active(), None);
        let e = feed.epoch();
        assert_eq!(feed.latch(), Some(LoudnessTap::Main));
        assert_eq!(feed.epoch(), e + 1);
        feed.latch();
        assert_eq!(feed.epoch(), e + 1);
        feed.request(None);
        assert_eq!(feed.latch(), None);
        assert_eq!(feed.epoch(), e + 2);
    }

    /// EBU Tech 3341 case 1 (stereo, -23 dBFS 1 kHz): M = S = I = -23.0 LUFS through the ring;
    /// PLR = true peak (-20 dBTP) - I; correlation +1; reset restarts the integration.
    #[test]
    fn analyser_reads_ebu_case_1_through_the_ring() {
        let fs = 48_000.0;
        let feed = LoudnessFeed::default();
        feed.set_sample_rate(48_000);
        feed.latch();
        let mut a = LoudnessAnalyser::new(&feed);
        let x = sine(fs, 20.0, 1000.0, -23.0);
        for b in x.chunks(64) {
            feed.push(b, b);
            if feed.written() % 16_384 == 0 {
                a.poll(&feed);
            }
        }
        a.poll(&feed);
        let r = a.reading();
        assert_eq!(r.tap, Some(LoudnessTap::Main));
        assert!((r.seconds - 20.0).abs() < 1e-6, "{}", r.seconds);
        for v in [r.momentary, r.short_term, r.integrated] {
            assert!((v.unwrap() + 23.0).abs() < 0.1, "{r:?}");
        }
        assert!((r.true_peak_max.unwrap() + 23.0).abs() < 0.2, "{r:?}");
        assert!((r.true_peak.unwrap() + 23.0).abs() < 0.2, "{r:?}");
        assert!((r.plr.unwrap() - (r.true_peak_max.unwrap() - r.integrated.unwrap())).abs() < 1e-9);
        assert!((r.correlation.unwrap() - 1.0).abs() < 1e-3);
        assert_eq!(r.lapped, 0);
        a.reset();
        let r = a.reading();
        assert_eq!(
            (r.integrated, r.true_peak_max, r.seconds),
            (None, None, 0.0)
        );
    }

    /// A tap change resets the analyser and switches to one-channel measurement for mono taps
    /// (a 0 dBFS mono sine is -3.01 LUFS).
    #[test]
    fn mono_tap_and_reset_on_change() {
        let feed = LoudnessFeed::default();
        feed.set_sample_rate(48_000);
        feed.latch();
        let mut a = LoudnessAnalyser::new(&feed);
        feed.push(&[0.5; 4800], &[0.5; 4800]);
        a.poll(&feed);
        assert!(a.reading().seconds > 0.0);
        feed.request(Some(LoudnessTap::Bus(2)));
        feed.latch();
        // the change is seen at the next poll, which starts at the ring's end
        a.poll(&feed);
        let x = sine(48_000.0, 5.0, 1000.0, 0.0);
        for b in x.chunks(512) {
            feed.push(b, b);
            a.poll(&feed);
        }
        let r = a.reading();
        assert_eq!(r.tap, Some(LoudnessTap::Bus(2)));
        assert!((r.seconds - 5.0).abs() < 1e-6);
        assert!((r.integrated.unwrap() + 3.01).abs() < 0.1, "{r:?}");
        assert_eq!(r.correlation, None);
    }

    #[test]
    fn current_true_peak_falls_after_a_second() {
        let feed = LoudnessFeed::default();
        feed.set_sample_rate(48_000);
        feed.latch();
        let mut a = LoudnessAnalyser::new(&feed);
        let loud = sine(48_000.0, 0.5, 997.0, -1.0);
        a.process(&loud, &loud);
        assert!((a.reading().true_peak.unwrap() + 1.0).abs() < 0.3);
        let quiet = sine(48_000.0, 1.2, 997.0, -30.0);
        a.process(&quiet, &quiet);
        let r = a.reading();
        assert!((r.true_peak.unwrap() + 30.0).abs() < 0.3, "{r:?}");
        assert!((r.true_peak_max.unwrap() + 1.0).abs() < 0.3, "{r:?}");
        // anti-phase: correlation -1 (energy-weighted average: restart it after the loud part)
        a.reset();
        let neg: Vec<f32> = quiet.iter().map(|v| -v).collect();
        a.process(&quiet, &neg);
        assert!((a.reading().correlation.unwrap() + 1.0).abs() < 0.05);
    }

    #[test]
    fn programme_loudness_of_case_3() {
        // EBU Tech 3341 case 3 (-36 / -23 / -36 dBFS, 10 / 60 / 10 s) at 44.1 kHz -> I = -23.0
        let fs = 44_100.0;
        let mut x = sine(fs, 10.0, 1000.0, -36.0);
        x.extend(sine(fs, 60.0, 1000.0, -23.0));
        x.extend(sine(fs, 10.0, 1000.0, -36.0));
        let p = programme_loudness(&x, &x, fs);
        assert!((p.integrated.unwrap() + 23.0).abs() < 0.1, "{p:?}");
        assert!((p.true_peak_max.unwrap() + 23.0).abs() < 0.2, "{p:?}");
        let s = programme_loudness(&[0.0; 4800], &[0.0; 4800], 48_000.0);
        assert_eq!((s.integrated, s.true_peak_max), (None, None));
    }

    #[test]
    fn port_table_is_post_fader() {
        use crate::topology::Placeholders;
        let mut routing =
            crate::routing::RoutingSender::new(crate::routing::RoutingTable::silent());
        let (_, t) =
            crate::topology::build_routed(64, 48_000.0, &mut Placeholders, &mut routing).unwrap();
        let p = LoudnessPorts::for_console(&t);
        assert_eq!(
            p.ports(LoudnessTap::Main),
            Some([
                Port::node(t.main, tap::stereo(tap::POST, 0)),
                Port::node(t.main, tap::stereo(tap::POST, 1))
            ])
        );
        let b = Port::node(t.buses[4], tap::POST);
        assert_eq!(p.ports(LoudnessTap::Bus(4)), Some([b, b]));
        assert_eq!(
            p.ports(LoudnessTap::MtxPair(4)),
            Some([
                Port::node(t.matrices[4], tap::POST),
                Port::node(t.matrices[5], tap::POST)
            ])
        );
        assert_eq!(
            p.ports(LoudnessTap::Monitor),
            Some([Port::node(t.monitor, 0), Port::node(t.monitor, 1)])
        );
        for tap_ in LoudnessTap::all() {
            assert!(p.ports(tap_).is_some());
        }
    }
}
