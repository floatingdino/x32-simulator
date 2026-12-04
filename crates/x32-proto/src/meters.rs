//! Meter blobs (`/meters/N`, protocol.md section 7) and the [`MeterSource`]s that fill them (X013).
//!
//! Blob layout: `<BE int32 size = 4 * (words + 1)> <LE int32 words> <words x 4 bytes LE>`; the
//! BE size is written by the OSC codec, this module builds the payload.
//!
//! Every source produces one [`MeterFrame`] (all the console's meter values, protocol-shaped) and
//! [`encode`] lays it out as each `/meters/N` bank (word order per protocol.md 7.3):
//!
//! | N | words | contents |
//! |---|---|---|
//! | 0 | 70 | ch 1-32, aux 1-8, fxrtn 1L-4R (pre-fader), bus 1-16, mtx 1-6 (post-fader) |
//! | 1 | 96 | ch 1-32 level, ch 1-32 gate gain, ch 1-32 dyn gain |
//! | 2 | 49 | bus 1-16, mtx 1-6, LR L/R, M/C (post-fader); bus, mtx, LR, M/C dyn gain |
//! | 3 | 22 | aux out 1-6, aux in 1-8 (strips), fxrtn 1L-4R |
//! | 4 | 82 | input 1-32, aux in 1-8 (sources), out 1-16, P16 1-16, aux out 1-6, AES L/R, monitor L/R |
//! | 5 | 27 | 16 strips of bank `a`, 8 strips of bank `b`, LR L/R, M/C (see [`bank5_strips`]) |
//! | 6 | 4 | strip `a` (0..72): pre-fader, gate gain, dyn gain, post-fader |
//! | 7 / 8 | 16 / 6 | bus / matrix send sums (tap IN) |
//! | 9 | 32 | per FX slot 1-8: send L/R, return L/R |
//! | 10 / 14 | 32 / 80 | FX-type-specific words ([`MeterFrame::fx10`], [`MeterFrame::fx14`]) |
//! | 11 | 5 | monitor L/R, talkback A/B, osc |
//! | 12 | 4 | recorder in L/R, playback L/R |
//! | 13 | 48 | ch 1-32, aux 1-8, fxrtn 1L-4R (pre-fader) |
//! | 15 | 50 | RTA: 100 LE int16 `dB * 256` (-128..0 dB) |
//! | 16 | 48 | 88 LE int16 gains `* 32767` (gate ch 1-32, dyn ch 1-32, bus 1-16, mtx 1-6, LR, M/C), 8 automix int16 `log2(gain) * 256` |
//!
//! Levels are linear (1.0 = 0 dBFS); gain-reduction meters carry the *gain* (1.0 = no
//! reduction, protocol.md 7.2). Choices where protocol.md is silent: input strips meter
//! pre-fader, bus/matrix/main post-fader; `/meters/13` repeats the `/meters/0` input part;
//! `/meters/5` bank `b = 0` (what X32-Edit sends) reads silence.
//!
//! Sources:
//! * [`BankMeters`]: real levels from the engine's lock-free [`LevelBank`]
//!   ([`x32_engine::meters`]), with peak-hold-and-decay ballistics, and the RTA (X039): while
//!   `/meters/15` is subscribed, the bank's RTA ring ([`LevelBank::rta`]) runs through the
//!   100-band [`RtaAnalyser`] on the meter thread; with a store ([`BankMeters::with_store`]) the
//!   source, detector and decay follow `/-stat/rtasource` and `/-prefs/rta`
//!   ([`RtaControl`]: `/-action/setrtasrc` and the prefs keep `/-stat/rtasource` current).
//! * [`SyntheticMeters`]: moving test values for every slot (`x32-sim --synthetic-meters`), for
//!   checking X32-Edit's meter views before the DSP exists.
//! * [`ZeroMeters`]: silence (correct sizes; GR meters read full reduction).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x32_engine::meters::{self as cells, LevelBank};
use x32_engine::rta::{RtaAnalyser, RtaControl, RtaReader, RtaSettings, RTA_FLOOR_DB};
use x32_model::ParamStore;

/// 32-bit words per `/meters/N` blob (protocol.md 7.3; `/meters/15` and `/16` carry packed LE
/// int16 pairs, the word count is still what goes in the header).
pub const METER_WORDS: [usize; 17] = [
    70, 96, 49, 22, 82, 27, 4, 16, 6, 32, 32, 5, 4, 48, 80, 50, 48,
];

/// Number of the meter's own int arguments in the `/meters ,s[i..]` form (`/meters/5` bank a/b,
/// `/meters/6` strip). `/batchsubscribe` always carries two.
pub fn meter_arg_count(n: usize) -> usize {
    match n {
        5 => 2,
        6 => 1,
        _ => 0,
    }
}

/// Meter number of `/meters/N` or `meters/N`.
pub fn parse_meter_path(path: &str) -> Option<usize> {
    let p = path.strip_prefix('/').unwrap_or(path);
    let n: usize = p.strip_prefix("meters/")?.parse().ok()?;
    (n < METER_WORDS.len()).then_some(n)
}

/// Supplier of meter values. Called on the server's subscription thread (never the audio
/// thread), once per due blob.
pub trait MeterSource: Send + Sync {
    /// Write the payload words of `/meters/<meter>` into `out` (`4 * METER_WORDS[meter]` bytes,
    /// zeroed, little-endian float32 or packed int16 per protocol.md 7.3). `args` are the
    /// request's own arguments (bank/strip), 0 when absent.
    fn fill(&self, meter: usize, args: [i32; 2], out: &mut [u8]);
}

/// All-zero meters (silence; gain reduction meters read "full reduction").
#[derive(Clone, Copy, Debug, Default)]
pub struct ZeroMeters;

impl MeterSource for ZeroMeters {
    fn fill(&self, _meter: usize, _args: [i32; 2], _out: &mut [u8]) {}
}

/// Build the blob payload of `/meters/<meter>` (LE word count + values).
pub fn meter_blob(src: &dyn MeterSource, meter: usize, args: [i32; 2]) -> Vec<u8> {
    let words = METER_WORDS[meter];
    let mut b = vec![0u8; 4 * (words + 1)];
    b[..4].copy_from_slice(&(words as i32).to_le_bytes());
    src.fill(meter, args, &mut b[4..]);
    b
}

/// Strips in X32 meter order (`/meters/6` argument, `/-stat/selidx`): ch 1-32, aux 1-8,
/// fxrtn 1L-4R, bus 1-16, mtx 1-6, LR, M/C.
pub const STRIPS: usize = cells::STRIPS;
pub use x32_engine::meters::strip;

/// RTA bands (`/meters/15`).
pub const RTA_BANDS: usize = 100;

/// Every meter value of the console at one instant, in protocol units: levels linear (1.0 =
/// 0 dBFS), gains linear (1.0 = no reduction), RTA in dB.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterFrame {
    /// Per strip ([`strip`] order): pre-fader level (LR: louder side).
    pub pre: [f32; STRIPS],
    /// Per strip: post-fader level (LR: louder side).
    pub post: [f32; STRIPS],
    /// Per strip: tap IN level (bus/matrix: the send sum).
    pub input: [f32; STRIPS],
    /// Main LR post-fader, left / right.
    pub lr_post: [f32; 2],
    /// Per strip: gate gain.
    pub gate_gain: [f32; STRIPS],
    /// Per strip: dynamics gain.
    pub dyn_gain: [f32; STRIPS],
    /// Input sources: in 1-32, aux in 1-8.
    pub sources: [f32; 40],
    /// Outputs 1-16.
    pub outputs: [f32; 16],
    /// P16 (Ultranet) 1-16.
    pub p16: [f32; 16],
    /// Aux out 1-6.
    pub aux_out: [f32; 6],
    /// AES/EBU out L/R.
    pub aes: [f32; 2],
    /// Monitor out L/R (`/meters/4`).
    pub monitor_out: [f32; 2],
    /// Per FX slot: send L, send R, return L, return R.
    pub fx: [[f32; 4]; 8],
    /// `/meters/10` FX-type-specific words.
    pub fx10: [f32; 32],
    /// `/meters/14` FX-type-specific words.
    pub fx14: [f32; 80],
    /// `/meters/11`: monitor L/R, talkback A/B, oscillator.
    pub monitor: [f32; 5],
    /// `/meters/12`: recorder in L/R, playback L/R.
    pub recorder: [f32; 4],
    /// RTA band levels (dB, -128..0).
    pub rta_db: [f32; RTA_BANDS],
    /// Automix channel gains (linear).
    pub automix: [f32; 8],
}

impl Default for MeterFrame {
    /// Silence: zero levels, unity gains, RTA floor.
    fn default() -> Self {
        Self {
            pre: [0.0; STRIPS],
            post: [0.0; STRIPS],
            input: [0.0; STRIPS],
            lr_post: [0.0; 2],
            gate_gain: [1.0; STRIPS],
            dyn_gain: [1.0; STRIPS],
            sources: [0.0; 40],
            outputs: [0.0; 16],
            p16: [0.0; 16],
            aux_out: [0.0; 6],
            aes: [0.0; 2],
            monitor_out: [0.0; 2],
            fx: [[0.0; 4]; 8],
            fx10: [0.0; 32],
            fx14: [0.0; 80],
            monitor: [0.0; 5],
            recorder: [0.0; 4],
            rta_db: [-128.0; RTA_BANDS],
            automix: [1.0; 8],
        }
    }
}

/// `/meters/5` strips: (16 strips of bank `a`, 8 strips of bank `b`), `None` = silent slot.
/// `a`: 0 ch 1-16, 1 ch 17-32, 2 aux 1-8 + fxrtn, 3 bus 1-16; `b`: 1 bus 1-8, 2 bus 9-16, 3 mtx
/// 1-6 (protocol.md 7.3); anything else is silent.
pub fn bank5_strips(a: i32, b: i32) -> ([Option<usize>; 16], [Option<usize>; 8]) {
    let first_a = match a {
        0 => Some(strip::CH),
        1 => Some(strip::CH + 16),
        2 => Some(strip::AUX),
        3 => Some(strip::BUS),
        _ => None,
    };
    let (first_b, nb) = match b {
        1 => (Some(strip::BUS), 8),
        2 => (Some(strip::BUS + 8), 8),
        3 => (Some(strip::MTX), 6),
        _ => (None, 0),
    };
    (
        std::array::from_fn(|k| first_a.map(|s| s + k)),
        std::array::from_fn(|k| first_b.filter(|_| k < nb).map(|s| s + k)),
    )
}

/// Strips shown pre-fader (input strips) or post-fader (bus, matrix, LR, M/C).
fn strip_level(f: &MeterFrame, s: usize) -> f32 {
    if s < strip::BUS {
        f.pre[s]
    } else {
        f.post[s]
    }
}

/// Lay `f` out as `/meters/<meter>` payload words (after the count word) into `out`
/// (`4 * METER_WORDS[meter]` bytes).
pub fn encode(f: &MeterFrame, meter: usize, args: [i32; 2], out: &mut [u8]) {
    let mut w = Words { out, pos: 0 };
    match meter {
        0 | 13 => {
            w.all(f.pre[..strip::BUS].iter().copied());
            if meter == 0 {
                w.all(f.post[strip::BUS..strip::LR].iter().copied());
            }
        }
        1 => {
            w.all(f.pre[..32].iter().copied());
            w.all(f.gate_gain[..32].iter().copied());
            w.all(f.dyn_gain[..32].iter().copied());
        }
        2 => {
            w.all(f.post[strip::BUS..strip::LR].iter().copied());
            w.all(f.lr_post);
            w.f(f.post[strip::MC]);
            w.all(f.dyn_gain[strip::BUS..].iter().copied());
        }
        3 => {
            w.all(f.aux_out);
            w.all(f.pre[strip::AUX..strip::BUS].iter().copied());
        }
        4 => {
            w.all(f.sources);
            w.all(f.outputs);
            w.all(f.p16);
            w.all(f.aux_out);
            w.all(f.aes);
            w.all(f.monitor_out);
        }
        5 => {
            let (a, b) = bank5_strips(args[0], args[1]);
            for s in a.into_iter().chain(b) {
                w.f(s.map_or(0.0, |s| strip_level(f, s)));
            }
            w.all(f.lr_post);
            w.f(f.post[strip::MC]);
        }
        6 => {
            if let Some(s) = usize::try_from(args[0]).ok().filter(|&s| s < STRIPS) {
                w.all([f.pre[s], f.gate_gain[s], f.dyn_gain[s], f.post[s]]);
            }
        }
        7 => w.all(f.input[strip::BUS..strip::MTX].iter().copied()),
        8 => w.all(f.input[strip::MTX..strip::LR].iter().copied()),
        9 => w.all(f.fx.iter().flatten().copied()),
        10 => w.all(f.fx10),
        11 => w.all(f.monitor),
        12 => w.all(f.recorder),
        14 => w.all(f.fx14),
        15 => {
            for &db in &f.rta_db {
                w.i16((db.clamp(-128.0, 0.0) * 256.0).round() as i32);
            }
        }
        16 => {
            let g = |x: f32| (x.clamp(0.0, 1.0) * 32767.0).round() as i32;
            for item in f.gate_gain.iter().take(32) {
                w.i16(g(*item));
            }
            for k in (0..32).chain(strip::BUS..STRIPS) {
                w.i16(g(f.dyn_gain[k]));
            }
            for &a in &f.automix {
                let l = if a > 0.0 { a.log2() * 256.0 } else { -32768.0 };
                w.i16(l.round() as i32);
            }
        }
        _ => {}
    }
}

/// Little-endian writer over a payload (silently stops at the end).
struct Words<'a> {
    out: &'a mut [u8],
    pos: usize,
}

impl Words<'_> {
    fn f(&mut self, v: f32) {
        if let Some(d) = self.out.get_mut(self.pos..self.pos + 4) {
            d.copy_from_slice(&v.to_le_bytes());
        }
        self.pos += 4;
    }
    fn all(&mut self, vs: impl IntoIterator<Item = f32>) {
        vs.into_iter().for_each(|v| self.f(v));
    }
    fn i16(&mut self, v: i32) {
        let v = v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        if let Some(d) = self.out.get_mut(self.pos..self.pos + 2) {
            d.copy_from_slice(&v.to_le_bytes());
        }
        self.pos += 2;
    }
}

/// A [`MeterFrame`] provider; every provider is a [`MeterSource`] through [`encode`].
pub trait FrameSource: Send + Sync {
    /// Run `f` with the current frame.
    fn with_frame(&self, f: &mut dyn FnMut(&MeterFrame));
}

/// Decay of level meters between engine peaks (dB per second).
pub const DECAY_DB_PER_S: f32 = 20.0;
/// [`BankMeters`] re-reads the bank at most this often (several blobs due in one server tick
/// share one read).
pub const REFRESH: std::time::Duration = std::time::Duration::from_millis(10);

/// Real meters: reads the engine's [`LevelBank`] (peaks since the last read, GR latest) and
/// applies peak-hold-and-decay ballistics, so a 50 ms blob shows the loudest peak of its
/// interval and levels fall at [`DECAY_DB_PER_S`]. Also runs the RTA (see the module docs).
pub struct BankMeters {
    bank: Arc<LevelBank>,
    store: Option<Arc<ParamStore>>,
    state: Mutex<BankState>,
}

struct BankState {
    held: Box<[f32]>,
    frame: MeterFrame,
    last: Option<Instant>,
    rta: RtaState,
}

/// The RTA analyser is only run while `/meters/15` was requested this recently.
pub const RTA_IDLE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct RtaState {
    control: Option<RtaControl>,
    analyser: Option<RtaAnalyser>,
    reader: Option<RtaReader>,
    epoch: u32,
    wanted: Option<Instant>,
    buf: Vec<f32>,
}

impl RtaState {
    /// Bring the frame's RTA bands up to date (meter thread; allocation-free after the first
    /// call at a sample rate).
    fn refresh(
        &mut self,
        bank: &LevelBank,
        store: Option<&ParamStore>,
        now: Instant,
        dt: f32,
        out: &mut [f32; RTA_BANDS],
    ) {
        let feed = bank.rta();
        let settings = match (store, &mut self.control) {
            (Some(st), Some(c)) => c.sync(st),
            _ => RtaSettings {
                sel: feed.requested(),
                ..RtaSettings::default()
            },
        };
        if store.is_some() {
            feed.request(settings.sel);
        }
        let wanted = self
            .wanted
            .is_some_and(|t| now.saturating_duration_since(t) < RTA_IDLE);
        let fs = feed.sample_rate() as f64;
        if !wanted || !feed.is_attached() || fs <= 0.0 {
            self.reader = None;
            *out = [RTA_FLOOR_DB; RTA_BANDS];
            return;
        }
        if self.analyser.as_ref().is_none_or(|a| a.sample_rate() != fs) {
            self.analyser = Some(RtaAnalyser::new(fs));
            self.reader = None;
        }
        let a = self.analyser.as_mut().expect("analyser");
        if self.reader.is_none() || feed.epoch() != self.epoch {
            // new source (or first read): start from the newest audio with a clean display
            self.epoch = feed.epoch();
            self.reader = Some(RtaReader::at_end(feed));
            a.reset();
        }
        a.configure(&settings);
        if self.buf.len() < 4096 {
            self.buf = vec![0.0; 4096];
        }
        let rd = self.reader.as_mut().expect("reader");
        loop {
            let n = rd.read(feed, &mut self.buf);
            if n == 0 {
                break;
            }
            a.process(&self.buf[..n]);
        }
        *out = *a.frame(dt);
    }
}

impl BankMeters {
    pub fn new(bank: Arc<LevelBank>) -> Self {
        Self {
            bank,
            store: None,
            state: Mutex::new(BankState {
                held: vec![0.0; cells::CELLS].into(),
                frame: MeterFrame::default(),
                last: None,
                rta: RtaState::default(),
            }),
        }
    }

    /// RTA source and settings from `store` (`/-stat/rtasource`, `/-prefs/rta`, kept current
    /// by [`RtaControl`]). Without a store the RTA analyses whatever the bank's feed was asked
    /// for ([`x32_engine::rta::RtaFeed::request`]).
    pub fn with_store(mut self, store: Arc<ParamStore>) -> Self {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        st.rta.control = Some(RtaControl::new(&store));
        self.store = Some(store);
        self
    }

    /// The bank read.
    pub fn bank(&self) -> &Arc<LevelBank> {
        &self.bank
    }

    /// The frame as of `now` (reads the bank if the last read is older than [`REFRESH`]).
    pub fn frame_at(&self, now: Instant) -> MeterFrame {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh(&mut st, now);
        st.frame.clone()
    }

    /// Mark the RTA as subscribed at `now` (it is analysed for [`RTA_IDLE`] after).
    pub fn want_rta(&self, now: Instant) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.rta.wanted = Some(now);
    }

    fn refresh(&self, st: &mut BankState, now: Instant) {
        let dt = match st.last {
            Some(t) if now.saturating_duration_since(t) < REFRESH => return,
            Some(t) => now.saturating_duration_since(t).as_secs_f32(),
            None => 1.0,
        };
        st.last = Some(now);
        let decay = 10f32.powf(-DECAY_DB_PER_S * dt / 20.0);
        for (c, h) in st.held.iter_mut().enumerate() {
            *h = if cells::is_latest(c) {
                self.bank.get(c)
            } else {
                let v = self.bank.take(c).max(*h * decay);
                if v < 1e-6 {
                    0.0
                } else {
                    v
                }
            };
        }
        let h = &st.held;
        let f = &mut st.frame;
        let sc = |s: usize, w: usize| h[cells::strip_cell(s, w)];
        let gain = |db: f32| 10f32.powf(-db.max(0.0) / 20.0);
        use cells::{out, word};
        for s in 0..STRIPS {
            f.pre[s] = sc(s, word::PRE_L).max(sc(s, word::PRE_R));
            f.post[s] = sc(s, word::POST_L).max(sc(s, word::POST_R));
            f.input[s] = sc(s, word::IN);
            let open = 1.0 - sc(s, word::GATE_STATE).clamp(0.0, 1.0);
            f.gate_gain[s] = gain(sc(s, word::GATE_GR)).min(open);
            f.dyn_gain[s] = gain(sc(s, word::DYN_GR));
        }
        f.lr_post = [sc(strip::LR, word::POST_L), sc(strip::LR, word::POST_R)];
        for k in 0..cells::INPUTS {
            f.sources[k] = h[cells::input_cell(k)];
        }
        let o = |k: usize| h[cells::output_cell(k)];
        for k in 0..16 {
            f.outputs[k] = o(out::LOCAL + k);
            f.p16[k] = o(out::P16 + k);
        }
        for (k, item) in f.aux_out.iter_mut().enumerate().take(6) {
            (*item) = o(out::AUX + k);
        }
        f.aes = [o(out::AES), o(out::AES + 1)];
        f.monitor_out = [o(out::MON), o(out::MON + 1)];
        let m = |k: usize| h[cells::misc_cell(k)];
        f.monitor = [
            o(out::MON),
            o(out::MON + 1),
            m(cells::misc::TALK_A),
            m(cells::misc::TALK_B),
            m(cells::misc::OSC),
        ];
        // recorder: what goes to the USB recorder, and the USB player (aux in 7/8)
        let play = x32_engine::topology::CARD_CHANNELS + 6;
        f.recorder = [
            o(out::REC),
            o(out::REC + 1),
            h[cells::input_cell(play)],
            h[cells::input_cell(play + 1)],
        ];
        for (k, fx) in f.fx.iter_mut().enumerate() {
            for (w, v) in fx.iter_mut().enumerate() {
                *v = h[cells::fx_cell(k, w)];
            }
        }
        for k in 0..cells::FX_SLOTS {
            for w in 0..cells::FX10_WORDS {
                f.fx10[k * cells::FX10_WORDS + w] = h[cells::fx10_cell(k, w)];
            }
            for w in 0..cells::FX14_WORDS {
                f.fx14[k * cells::FX14_WORDS + w] = h[cells::fx14_cell(k, w)];
            }
        }
        for (k, a) in f.automix.iter_mut().enumerate() {
            *a = gain(h[cells::automix_cell(k)]);
        }
        st.rta.refresh(
            &self.bank,
            self.store.as_deref(),
            now,
            dt.min(1.0),
            &mut st.frame.rta_db,
        );
    }
}

impl MeterSource for BankMeters {
    fn fill(&self, meter: usize, args: [i32; 2], out: &mut [u8]) {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if meter == 15 {
            st.rta.wanted = Some(now);
        }
        self.refresh(&mut st, now);
        encode(&st.frame, meter, args, out);
    }
}

/// Moving test values in every meter slot: each strip a slow sine envelope at its own rate
/// and phase (-60..+3 dBFS), compressors working, gates opening and closing, a drifting RTA
/// curve. A pure function of time ([`SyntheticMeters::frame_at`]).
pub struct SyntheticMeters {
    t0: Instant,
}

impl Default for SyntheticMeters {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticMeters {
    pub fn new() -> Self {
        Self { t0: Instant::now() }
    }

    /// The frame `t` seconds after start.
    pub fn frame_at(t: f64) -> MeterFrame {
        use std::f64::consts::TAU;
        // envelope in 0..1, slot `i` of group `g`
        let env = |g: usize, i: usize| {
            let rate = 0.15 + 0.11 * ((i * 7 + g * 3) % 9) as f64;
            0.5 + 0.5 * (TAU * rate * t + i as f64 * 0.7 + g as f64 * 1.3).sin()
        };
        let lvl = |g: usize, i: usize| {
            let db = -60.0 + 63.0 * env(g, i);
            10f64.powf(db / 20.0) as f32
        };
        let mut f = MeterFrame::default();
        for s in 0..STRIPS {
            f.input[s] = lvl(0, s);
            f.pre[s] = lvl(1, s);
            f.post[s] = f.pre[s] * 0.7;
            f.dyn_gain[s] = 10f64.powf(-12.0 * env(2, s).powi(2) / 20.0) as f32;
            f.gate_gain[s] = if env(3, s) > 0.4 { 1.0 } else { 0.05 };
        }
        f.lr_post = [lvl(4, 0), lvl(4, 1)];
        f.post[strip::LR] = f.lr_post[0].max(f.lr_post[1]);
        let fill = |g: usize, xs: &mut [f32]| {
            for (i, x) in xs.iter_mut().enumerate() {
                *x = lvl(g, i);
            }
        };
        fill(5, &mut f.sources);
        fill(6, &mut f.outputs);
        fill(7, &mut f.p16);
        fill(8, &mut f.aux_out);
        fill(9, &mut f.aes);
        fill(10, &mut f.monitor_out);
        for (k, fx) in f.fx.iter_mut().enumerate() {
            fill(11 + k, fx);
        }
        for (i, x) in f.fx10.iter_mut().enumerate() {
            *x = env(20, i) as f32;
        }
        for (i, x) in f.fx14.iter_mut().enumerate() {
            *x = env(21, i) as f32;
        }
        fill(22, &mut f.monitor);
        fill(23, &mut f.recorder);
        for (k, db) in f.rta_db.iter_mut().enumerate() {
            let tilt = -18.0 - 0.25 * k as f64;
            let wobble = 12.0 * (TAU * 0.4 * t + k as f64 * 0.15).sin();
            *db = (tilt + wobble).clamp(-128.0, 0.0) as f32;
        }
        for (i, a) in f.automix.iter_mut().enumerate() {
            *a = (0.25 + 0.75 * env(24, i)) as f32;
        }
        f
    }
}

impl FrameSource for SyntheticMeters {
    fn with_frame(&self, f: &mut dyn FnMut(&MeterFrame)) {
        f(&Self::frame_at(self.t0.elapsed().as_secs_f64()));
    }
}

impl<T: FrameSource> MeterSource for T {
    fn fill(&self, meter: usize, args: [i32; 2], out: &mut [u8]) {
        self.with_frame(&mut |f| encode(f, meter, args, out));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f32s(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    }
    fn i16s(b: &[u8]) -> Vec<i16> {
        b.as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect()
    }

    struct Fixed(MeterFrame);
    impl FrameSource for Fixed {
        fn with_frame(&self, f: &mut dyn FnMut(&MeterFrame)) {
            f(&self.0)
        }
    }

    /// A frame where every value tells where it came from.
    fn tagged() -> MeterFrame {
        let mut f = MeterFrame::default();
        for s in 0..STRIPS {
            f.pre[s] = 1000.0 + s as f32;
            f.post[s] = 2000.0 + s as f32;
            f.input[s] = 3000.0 + s as f32;
            f.gate_gain[s] = 4000.0 + s as f32;
            f.dyn_gain[s] = 5000.0 + s as f32;
        }
        f.lr_post = [6000.0, 6001.0];
        for (i, x) in f.sources.iter_mut().enumerate() {
            *x = 7000.0 + i as f32;
        }
        for (i, x) in f.outputs.iter_mut().enumerate() {
            *x = 7100.0 + i as f32;
        }
        for (i, x) in f.p16.iter_mut().enumerate() {
            *x = 7200.0 + i as f32;
        }
        for (i, x) in f.aux_out.iter_mut().enumerate() {
            *x = 7300.0 + i as f32;
        }
        f.aes = [7400.0, 7401.0];
        f.monitor_out = [7500.0, 7501.0];
        for (k, fx) in f.fx.iter_mut().enumerate() {
            for (w, x) in fx.iter_mut().enumerate() {
                *x = 8000.0 + (4 * k + w) as f32;
            }
        }
        f
    }

    #[test]
    fn sizes_and_paths() {
        assert_eq!(parse_meter_path("/meters/16"), Some(16));
        assert_eq!(parse_meter_path("meters/0"), Some(0));
        assert_eq!(parse_meter_path("/meters/17"), None);
        assert_eq!(parse_meter_path("/meter/1"), None);
        let b = meter_blob(&ZeroMeters, 6, [16, 0]);
        assert_eq!(b.len(), 20);
        assert_eq!(&b[..4], &[4, 0, 0, 0]);
        assert_eq!(meter_blob(&ZeroMeters, 0, [0; 2]).len(), 4 + 4 * 70);
    }

    /// Every bank's blob has the X32-Edit size (tools/protocol-probe x32edit_client.py:
    /// `4 + 4 * METER_WORDS[n]`), from every source, and every word was written exactly once:
    /// the encoder fills exactly `METER_WORDS[n]` words.
    #[test]
    fn every_bank_fills_exactly_its_words() {
        let srcs: [&dyn MeterSource; 3] = [
            &Fixed(tagged()),
            &SyntheticMeters::new(),
            &BankMeters::new(LevelBank::shared()),
        ];
        for (n, &words) in METER_WORDS.iter().enumerate() {
            for src in srcs {
                let b = meter_blob(src, n, [3, 1]);
                assert_eq!(b.len(), 4 + 4 * words, "meter {n}");
                assert_eq!(i32::from_le_bytes(b[..4].try_into().unwrap()), words as i32);
            }
            // the encoder writes exactly the bank's words: nothing past them, nothing left out
            let args = if n == 5 { [0, 3] } else { [0, 0] };
            let mut big = vec![0xAAu8; 4 * words + 64];
            encode(&tagged(), n, args, &mut big);
            let mut mark = vec![0x55u8; 4 * words + 64];
            encode(&tagged(), n, args, &mut mark);
            // bytes past the bank are never touched
            assert!(big[4 * words..].iter().all(|&x| x == 0xAA), "meter {n}");
            // every byte inside the bank is written (sources differ only where nothing wrote)
            let untouched = (0..4 * words).filter(|&i| big[i] != mark[i]).count();
            assert_eq!(untouched, 0, "meter {n}: unwritten bytes");
        }
    }

    #[test]
    fn float_bank_layouts() {
        let src = Fixed(tagged());
        let m = |n, a| f32s(&meter_blob(&src, n, a)[4..]);
        let v0 = m(0, [0, 0]);
        assert_eq!(&v0[..3], &[1000.0, 1001.0, 1002.0]); // ch 1-3 pre
        assert_eq!(v0[47], 1047.0); // fxrtn 4R
        assert_eq!(v0[48], 2048.0); // bus 1 post
        assert_eq!(v0[69], 2069.0); // mtx 6 post
        let v1 = m(1, [0, 0]);
        assert_eq!(
            (v1[31], v1[32], v1[64], v1[95]),
            (1031.0, 4000.0, 5000.0, 5031.0)
        );
        let v2 = m(2, [0, 0]);
        assert_eq!(v2[0], 2048.0);
        assert_eq!(v2[21], 2069.0);
        assert_eq!(&v2[22..25], &[6000.0, 6001.0, 2071.0]);
        assert_eq!(v2[25], 5048.0); // bus 1 dyn gain
        assert_eq!(&v2[46..49], &[5069.0, 5070.0, 5071.0]); // mtx 6, LR, M/C
        let v3 = m(3, [0, 0]);
        assert_eq!(
            (v3[0], v3[5], v3[6], v3[21]),
            (7300.0, 7305.0, 1032.0, 1047.0)
        );
        let v4 = m(4, [0, 0]);
        assert_eq!(
            (v4[0], v4[39], v4[40], v4[56]),
            (7000.0, 7039.0, 7100.0, 7200.0)
        );
        assert_eq!(
            &v4[72..82],
            &[7300.0, 7301.0, 7302.0, 7303.0, 7304.0, 7305.0, 7400.0, 7401.0, 7500.0, 7501.0]
        );
        // /meters/5: X32-Edit's `3 0` = bus 1-16 (post) + silent group + LR + M/C
        let v5 = m(5, [3, 0]);
        assert_eq!((v5[0], v5[15]), (2048.0, 2063.0));
        assert!(v5[16..24].iter().all(|&x| x == 0.0));
        assert_eq!(&v5[24..], &[6000.0, 6001.0, 2071.0]);
        let v5 = m(5, [1, 3]);
        assert_eq!(
            (v5[0], v5[16], v5[21], v5[22]),
            (1016.0, 2064.0, 2069.0, 0.0)
        );
        assert_eq!(m(6, [17, 0]), [1017.0, 4017.0, 5017.0, 2017.0]);
        assert_eq!(m(6, [72, 0]), [0.0; 4]);
        assert_eq!(m(6, [-1, 0]), [0.0; 4]);
        assert_eq!((m(7, [0, 0])[0], m(8, [0, 0])[5]), (3048.0, 3069.0));
        let v9 = m(9, [0, 0]);
        assert_eq!((v9[0], v9[31]), (8000.0, 8031.0));
        assert_eq!(m(13, [0, 0])[47], 1047.0);
    }

    #[test]
    fn int16_banks() {
        let mut f = MeterFrame::default();
        f.rta_db[0] = 0.0;
        f.rta_db[1] = -6.5;
        f.rta_db[99] = -200.0;
        f.gate_gain[0] = 0.5;
        f.dyn_gain[0] = 0.25;
        f.dyn_gain[strip::BUS] = 0.0;
        f.dyn_gain[strip::MC] = 1.0;
        f.automix[0] = 0.5;
        let src = Fixed(f);
        let r = i16s(&meter_blob(&src, 15, [0; 2])[4..]);
        assert_eq!(r.len(), 100);
        assert_eq!((r[0], r[1], r[2], r[99]), (0, -1664, -32768, -32768));
        let g = i16s(&meter_blob(&src, 16, [0; 2])[4..]);
        assert_eq!(g.len(), 96);
        assert_eq!((g[0], g[1], g[32], g[33]), (16384, 32767, 8192, 32767));
        assert_eq!((g[64], g[87]), (0, 32767)); // bus 1 dyn, M/C dyn
        assert_eq!((g[88], g[89]), (-256, 0)); // automix log2(gain) * 256
    }

    #[test]
    fn bank_meters_read_levels_gr_and_decay() {
        use cells::word;
        let bank = LevelBank::shared();
        let src = BankMeters::new(bank.clone());
        bank.peak(cells::strip_cell(2, word::PRE_L), 0.5);
        bank.peak(cells::strip_cell(2, word::POST_L), 0.25);
        bank.set(cells::strip_cell(2, word::DYN_GR), 6.0);
        bank.peak(cells::strip_cell(strip::LR, word::POST_R), 0.75);
        bank.peak(cells::input_cell(33), 0.125);
        bank.peak(cells::fx_cell(1, cells::fx_word::RTN_R), 0.3);
        let t0 = Instant::now();
        let f = src.frame_at(t0);
        assert_eq!((f.pre[2], f.post[2]), (0.5, 0.25));
        assert!((f.dyn_gain[2] - 0.501).abs() < 1e-3, "{}", f.dyn_gain[2]);
        assert_eq!(f.gate_gain[2], 1.0);
        assert_eq!(f.lr_post, [0.0, 0.75]);
        assert_eq!(f.post[strip::LR], 0.75);
        assert_eq!(f.sources[33], 0.125);
        assert_eq!(f.fx[1][3], 0.3);
        // within REFRESH: same read; one second later: decayed 20 dB, GR held
        assert_eq!(src.frame_at(t0 + REFRESH / 2), f);
        let f = src.frame_at(t0 + std::time::Duration::from_secs(1));
        assert!((f.pre[2] - 0.05).abs() < 1e-4, "{}", f.pre[2]);
        assert!((f.dyn_gain[2] - 0.501).abs() < 1e-3);
        // a new peak wins over the decayed one
        bank.peak(cells::strip_cell(2, word::PRE_L), 0.9);
        let f = src.frame_at(t0 + std::time::Duration::from_secs(2));
        assert_eq!(f.pre[2], 0.9);
    }

    /// X039 cells: P16 / AES / recorder / talkback outputs, gate state, FX words, automix.
    #[test]
    fn bank_meters_read_x039_cells() {
        use cells::{out, word};
        let bank = LevelBank::shared();
        let src = BankMeters::new(bank.clone());
        bank.peak(cells::output_cell(out::P16 + 15), 0.11);
        bank.peak(cells::output_cell(out::AES + 1), 0.12);
        bank.peak(cells::output_cell(out::REC), 0.13);
        bank.peak(cells::output_cell(out::MON + 1), 0.14);
        bank.peak(cells::misc_cell(cells::misc::TALK_B), 0.15);
        bank.peak(cells::input_cell(39), 0.16); // USB player R
        bank.set(cells::strip_cell(4, word::GATE_STATE), 0.9); // gate 90 % closed
        bank.set(cells::strip_cell(5, word::GATE_GR), 6.0);
        bank.set(cells::strip_cell(5, word::GATE_STATE), 0.1);
        let w = cells::FxMeterWords::new(&bank, 2);
        w.m10(1, 0.5);
        w.m14(9, 0.25);
        w.send(0.3, 0.2);
        bank.set(cells::automix_cell(3), 6.0);
        let f = src.frame_at(Instant::now());
        assert_eq!((f.p16[15], f.aes[1], f.monitor_out[1]), (0.11, 0.12, 0.14));
        assert_eq!(f.recorder, [0.13, 0.0, 0.0, 0.16]);
        assert_eq!(f.monitor, [0.0, 0.14, 0.0, 0.15, 0.0]);
        assert!((f.gate_gain[4] - 0.1).abs() < 1e-6);
        // the smaller gain wins: 6 dB GR (0.501) vs state 0.9 open
        assert!((f.gate_gain[5] - 0.501).abs() < 1e-3);
        assert_eq!(f.gate_gain[6], 1.0);
        assert_eq!((f.fx10[2 * 4 + 1], f.fx14[2 * 10 + 9]), (0.5, 0.25));
        assert_eq!((f.fx[2][0], f.fx[2][1]), (0.3, 0.2));
        assert!((f.automix[3] - 0.501).abs() < 1e-3);
        assert_eq!(f.automix[0], 1.0);
        // wire: /meters/4 P16 16, /meters/12, /meters/10 and /14 slot words, /meters/16 automix
        let m = |n| encode_vec(&f, n);
        assert_eq!(f32s(&m(4))[71], 0.11);
        assert_eq!(f32s(&m(12)), [0.13, 0.0, 0.0, 0.16]);
        assert_eq!(f32s(&m(10))[9], 0.5);
        assert_eq!(f32s(&m(14))[29], 0.25);
        assert!((i16s(&m(16))[88 + 3] + 255).abs() <= 1); // log2(0.501) * 256
    }

    fn encode_vec(f: &MeterFrame, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; 4 * METER_WORDS[n]];
        encode(f, n, [0, 0], &mut b);
        b
    }

    /// The RTA end to end on the meter side: a 1 kHz tone in the bank's RTA ring (as the RT
    /// capture writes it) shows in band 57 (1.01 kHz) of `/meters/15` once it is subscribed.
    #[test]
    fn bank_meters_rta_from_feed() {
        use x32_engine::rta::{band_freq, RtaSel};
        let bank = LevelBank::shared();
        let src = BankMeters::new(bank.clone());
        let feed = bank.rta();
        feed.request(RtaSel::new(0, false));
        feed.set_sample_rate(48_000);
        let t0 = Instant::now();
        // not subscribed: floor
        assert!(src.frame_at(t0).rta_db.iter().all(|&d| d == RTA_FLOOR_DB));
        src.want_rta(t0);
        let f0 = band_freq(57);
        let mut phase = 0u64;
        let mut last = MeterFrame::default();
        for tick in 1..=10u32 {
            // 50 ms of a 0.5-peak tone per tick
            let blk: Vec<f32> = (0..2400)
                .map(|i| {
                    let n = phase + i;
                    0.5 * (std::f64::consts::TAU * f0 * n as f64 / 48_000.0).sin() as f32
                })
                .collect();
            phase += 2400;
            feed.push_mono(&blk);
            last = src.frame_at(t0 + Duration::from_millis(50 * tick as u64));
        }
        let (best, &db) = last
            .rta_db
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert_eq!(best, 57);
        assert!((db + 6.02).abs() < 0.3, "{db}");
        let r = i16s(&encode_vec(&last, 15));
        assert!((r[57] as f32 / 256.0 + 6.02).abs() < 0.3);
        // unsubscribed for longer than RTA_IDLE: back to the floor
        let f = src.frame_at(t0 + RTA_IDLE + Duration::from_secs(1));
        assert!(f.rta_db.iter().all(|&d| d == RTA_FLOOR_DB));
    }

    #[test]
    fn synthetic_meters_move() {
        let a = SyntheticMeters::frame_at(0.0);
        let b = SyntheticMeters::frame_at(0.5);
        assert_ne!(a.pre, b.pre);
        assert_ne!(a.rta_db, b.rta_db);
        for f in [&a, &b] {
            assert!(f.pre.iter().all(|&x| x > 0.0 && x <= 1.42));
            assert!(f.dyn_gain.iter().all(|&g| (0.25..=1.0).contains(&g)));
            assert!(f.rta_db.iter().all(|&d| (-128.0..=0.0).contains(&d)));
        }
        // both gate states appear across strips
        assert!(a.gate_gain.contains(&1.0) && a.gate_gain.contains(&0.05));
    }
}
