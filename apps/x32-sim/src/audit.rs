//! X03C milestone v0.3 integration audit: every non-FX console feature, end to end through the
//! daemon's own wiring.
//!
//! Each test builds what `main.rs` builds (power-on store, [`ConsoleHost::prepare`] routing watch
//! and stereo-link mirror, [`osc::start_with`] with the OSC server on an ephemeral loopback port,
//! the engine level bank, the real X035/X037 console from [`AudioOptions::build_console`]) and
//! then plays the X32-Edit side: parameters are set **over UDP OSC** (X32-Edit's `,f` / `,i`
//! leaf sets and the `/ ,s "path value"` text form), and the effect is checked on the audio that
//! comes out of the console's card outs (the DAW's view) or on the meters. Cycles are clocked by
//! the test (deterministic, like the daemon's dummy clock without the pacing), single-threaded
//! engine.
//!
//! Base patch ([`BASE`]): `PLAY` routing, card in N -> In N -> ch N, card out 1-16 = local Out
//! 1-16, card out 17-32 = P16 1-16; Out 1/2/3 = Main L / R / M/C `POST`, Out 4/5 = Monitor L / R.
//! Tests patch Out 6-16 and P16 1-16 to the taps they look at.
//!
//! Signals are sines whose period divides the measurement window (1,920 samples: 50 Hz .. 24
//! kHz multiples of 25 Hz), so RMS readings are exact to ~0.01 dB.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use x32_engine::meters::{self, LevelBank};
use x32_engine::routing::addr::Phys;
use x32_engine::Console;
use x32_model::{ParamStore, ORIGIN_LOCAL};
use x32_proto::{Arg, Message, ServerHandle};

use crate::audio::{AudioOptions, MeterBank};
use crate::console_host::ConsoleHost;
use crate::osc::{self, OscOptions};

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;
/// Measurement window in blocks (1,920 samples = 40 ms).
const WINDOW: usize = 30;

/// The audit patch (store lines applied before the console attaches; everything audited is set
/// over OSC afterwards).
const BASE: &[&str] = &[
    "/config/routing PLAY",
    "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
    "/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16",
    "/main/st/mix ON 0 +0",
    "/main/m/mix ON 0",
    "/outputs/main/01 1 POST OFF",
    "/outputs/main/02 2 POST OFF",
    "/outputs/main/03 3 POST OFF",
    "/outputs/main/04 74 POST OFF",
    "/outputs/main/05 75 POST OFF",
];

/// Card out index (0-based) of local Out `n` (1-based) / P16 `n`.
const fn out(n: usize) -> usize {
    n - 1
}
const fn p16(n: usize) -> usize {
    16 + n - 1
}

/// Output-patch source numbers (`/outputs/*/NN src`).
mod src {
    pub const MAIN_L: i32 = 1;
    pub const MAIN_R: i32 = 2;
    pub const MC: i32 = 3;
    pub const fn bus(n: i32) -> i32 {
        3 + n
    }
    pub const fn mtx(n: i32) -> i32 {
        19 + n
    }
    pub const fn ch(n: i32) -> i32 {
        25 + n
    }
}

#[derive(Clone, Copy)]
enum Sig {
    Off,
    /// Sine (Hz, peak).
    Sine(f64, f32),
    /// One-sample impulse of height 1 every `period` samples (at multiples of `period`).
    Clicks(u64),
}

impl Sig {
    fn at(self, t: u64) -> f32 {
        match self {
            Sig::Off => 0.0,
            Sig::Sine(f, a) => a * (2.0 * std::f64::consts::PI * f * t as f64 / FS).sin() as f32,
            Sig::Clicks(p) => {
                if t % p == 0 {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }
}

struct Capture {
    t0: u64,
    out: Vec<Vec<f32>>,
}

impl Capture {
    fn rms(&self, k: usize) -> f64 {
        let x = &self.out[k];
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }
    /// Level of card out `k` relative to a sine of peak `amp` (dB; -200 for silence).
    fn db(&self, k: usize, amp: f32) -> f64 {
        let r = self.rms(k);
        if r < 1e-10 {
            -200.0
        } else {
            20.0 * (r / (amp as f64 / 2f64.sqrt())).log10()
        }
    }
    /// Normalised correlation of card out `k` with `sig`.
    fn corr(&self, k: usize, sig: Sig) -> f64 {
        let x = &self.out[k];
        let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let y = sig.at(self.t0 + i as u64) as f64;
            xy += *v as f64 * y;
            xx += (*v as f64).powi(2);
            yy += y * y;
        }
        xy / (xx * yy).sqrt().max(1e-30)
    }
    /// Absolute time of the first sample of card out `k` above `thr`.
    fn first_above(&self, k: usize, thr: f32) -> Option<u64> {
        self.out[k]
            .iter()
            .position(|v| v.abs() > thr)
            .map(|i| self.t0 + i as u64)
    }
}

struct Rig {
    host: ConsoleHost,
    store: Arc<ParamStore>,
    srv: ServerHandle,
    bank: Arc<LevelBank>,
    c: Console,
    sock: UdpSocket,
    sig: [Sig; 32],
    talk: Sig,
    t: u64,
    _dir: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.host.detach(&mut self.c);
        let _ = std::fs::remove_dir_all(&self._dir);
    }
}

impl Rig {
    fn new(extra: &[&str]) -> Rig {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let bank = LevelBank::shared();
        let opts = OscOptions {
            port: 0,
            bind: Ipv4Addr::LOCALHOST,
            ip: Some(Ipv4Addr::LOCALHOST),
            fresh: true,
            autosave: None,
            ..OscOptions::default()
        };
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = crate::persist::tests::tmp(&format!("x03c-{n}"));
        let mut st =
            osc::start_with(&opts, &dir, store, &bank, &|s| prep.shared(s), &mut |_| {}).unwrap();
        let store = st.store.clone();
        for l in BASE.iter().chain(extra) {
            store
                .apply_line(l, ORIGIN_LOCAL)
                .unwrap_or_else(|e| panic!("{l}: {e:?}"));
        }
        let host = prep.start(store.clone(), false);
        let aopts = AudioOptions {
            workers: Some(0),
            rt: false,
            meters: Some(MeterBank(bank.clone())),
            ..AudioOptions::default()
        };
        let mut c = aopts.build_console(48_000, None).unwrap();
        host.attach(&mut c).unwrap();
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut r = Rig {
            host,
            store,
            srv: st.server.take().unwrap(),
            bank,
            c,
            sock,
            sig: [Sig::Off; 32],
            talk: Sig::Off,
            t: 0,
            _dir: dir,
        };
        r.run(8);
        r
    }

    fn addr(&self) -> SocketAddr {
        self.srv.local_addr()
    }

    /// Send `m` and wait until the server has handled it (the reply to a following `/xinfo`).
    fn send(&self, m: Message) {
        self.sock.send_to(&m.to_vec(), self.addr()).unwrap();
        self.sync();
    }

    fn sync(&self) {
        self.sock
            .send_to(&Message::new("/xinfo", vec![]).to_vec(), self.addr())
            .unwrap();
        let mut buf = [0u8; 4096];
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                if Message::decode(&buf[..n]).is_ok_and(|m| m.addr == "/xinfo") {
                    return;
                }
            }
        }
        panic!("no /xinfo reply");
    }

    /// X32-Edit leaf set, normalised float.
    fn f(&self, path: &str, v: f32) {
        self.send(Message::new(path, vec![Arg::Float(v)]));
    }
    /// X32-Edit leaf set, int (enums, bitsets, ints).
    fn i(&self, path: &str, v: i32) {
        self.send(Message::new(path, vec![Arg::Int(v)]));
    }
    /// Text set `/ ,s "path value..."` (engineering values / scene tokens).
    fn t(&self, line: &str) {
        self.send(Message::new("/", vec![Arg::Str(line.to_string())]));
        // the server rejects nothing silently: check the store took it (leaf lines only)
        if let Some((path, _)) = line.split_once(' ') {
            assert!(
                self.store.schema().lookup(path).is_some(),
                "unknown path in {line}"
            );
        }
    }
    /// A routing-affecting set: wait for the routing thread to publish a new table.
    #[track_caller]
    fn routed(&self, f: impl FnOnce(&Self)) {
        let n = self.host.published();
        f(self);
        let t0 = Instant::now();
        while self.host.published() <= n {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "routing table not republished"
            );
            std::thread::yield_now();
        }
    }

    fn raw(&self, path: &str) -> i32 {
        self.store
            .get_raw(self.store.schema().lookup_param(path).unwrap())
    }

    /// Run `n` blocks with the current signals (outputs discarded).
    fn run(&mut self, n: usize) {
        self.capture_n(n);
    }

    fn capture_n(&mut self, n: usize) -> Capture {
        let t0 = self.t;
        let mut out = vec![Vec::with_capacity(n * BLOCK); 32];
        for _ in 0..n {
            let t = self.t;
            let sig = self.sig;
            if !matches!(self.talk, Sig::Off) {
                let tb = self.talk;
                for (i, v) in self.c.input_mut(Phys::Talkback(1)).iter_mut().enumerate() {
                    *v = tb.at(t + i as u64);
                }
            }
            self.c.cycle(
                |ch, b| {
                    for (i, v) in b.iter_mut().enumerate() {
                        *v = sig[ch].at(t + i as u64);
                    }
                },
                |ch, b| out[ch].extend_from_slice(b),
            );
            self.t += BLOCK as u64;
        }
        Capture { t0, out }
    }

    /// Settle `settle` blocks, then capture one window.
    fn measure(&mut self, settle: usize) -> Capture {
        self.run(settle);
        self.capture_n(WINDOW)
    }

    /// Strip meter cell (engine level bank, what `/meters/N` reads).
    fn meter(&self, strip: usize, word: usize) -> f32 {
        self.bank.get(meters::strip_cell(strip, word))
    }
}

#[track_caller]
fn near(got: f64, want: f64, tol: f64, what: &str) {
    assert!(
        (got - want).abs() <= tol,
        "{what}: got {got:.2} dB, want {want:.2} +- {tol}"
    );
}

/// The mono-to-LR centre pan law (constant power).
const CENTRE_DB: f64 = -3.0103;
/// The "0 dB" fader step (1,024-step table).
const FADER0_DB: f64 = -0.0098;

/// Tone on card 1 -> ch 1 at 0 dB; ch 1 direct out on Out 6 at `tap`.
fn ch1_rig(tap: &str, extra: &[&str]) -> Rig {
    let line = format!("/outputs/main/06 {} {tap} OFF", src::ch(1));
    let mut l = vec!["/ch/01/mix ON 0 ON +0 OFF -oo", line.as_str()];
    l.extend_from_slice(extra);
    let mut r = Rig::new(&l);
    r.sig[0] = Sig::Sine(1000.0, 0.1);
    r
}

// --------------------------------------------------------------------------------------------
// preamp / trim / polarity / delay, low cut

#[test]
fn preamp_trim_polarity_delay() {
    let mut r = ch1_rig("PRE", &[]);
    let a = 0.1;
    let m = r.measure(4);
    near(m.db(out(1), a), CENTRE_DB + 2.0 * FADER0_DB, 0.05, "main L");
    near(m.db(out(6), a), 0.0, 0.01, "direct out PRE");
    // trim +6 dB from X32-Edit (,f: -18..+18 dB in 145 steps -> 24/36)
    r.f("/ch/01/preamp/trim", 24.0 / 36.0);
    assert_eq!(r.raw("/ch/01/preamp/trim"), 96);
    let m = r.measure(40); // 5 ms gain smoothing
    near(m.db(out(6), a), 6.0, 0.05, "trim +6");
    near(m.db(out(1), a), 6.0 + CENTRE_DB, 0.1, "trim reaches main L");
    // polarity
    assert!(m.corr(out(6), r.sig[0]) > 0.999);
    r.i("/ch/01/preamp/invert", 1);
    let m = r.measure(40);
    assert!(m.corr(out(6), r.sig[0]) < -0.999, "invert");
    // channel delay 10 ms: clicks on card 2 -> ch 2 PRE on Out 7
    r.routed(|r| r.t("/outputs/main/07 27 PRE OFF"));
    r.sig[1] = Sig::Clicks(4800);
    let m = r.capture_n(100);
    assert_eq!(m.first_above(out(7), 0.5).map(|t| t % 4800), Some(0));
    r.t("/ch/02/delay/time 10.0");
    r.i("/ch/02/delay/on", 1);
    r.run(4);
    let m = r.capture_n(100);
    assert_eq!(
        m.first_above(out(7), 0.5).map(|t| t % 4800),
        Some(480),
        "10 ms channel delay"
    );
}

#[test]
fn low_cut() {
    let mut r = ch1_rig("IN/LC", &[]);
    r.sig[0] = Sig::Sine(50.0, 0.1);
    let a = 0.1;
    near(r.measure(4).db(out(6), a), 0.0, 0.05, "low cut off");
    r.t("/ch/01/preamp/hpf 200");
    r.t("/ch/01/preamp/hpslope 12");
    r.i("/ch/01/preamp/hpon", 1);
    let att12 = -r.measure(100).db(out(6), a);
    r.t("/ch/01/preamp/hpslope 24");
    let att24 = -r.measure(100).db(out(6), a);
    assert!(att12 > 15.0 && att24 > att12 + 15.0, "{att12} {att24}");
    // 1 kHz passes
    r.sig[0] = Sig::Sine(1000.0, 0.1);
    near(r.measure(100).db(out(6), a), 0.0, 0.2, "low cut passband");
}

// --------------------------------------------------------------------------------------------
// gate (modes, key, key filter, meters)

#[test]
fn gate_modes_key_and_filter() {
    // Out 6 = ch 1 <-EQ (after the gate)
    let mut r = ch1_rig("<-EQ", &["/ch/01/gate OFF GATE -30 60 0 0.02 5 0"]);
    r.sig[0] = Sig::Sine(1000.0, 0.01); // -40 dBFS peak
    let a = 0.01;
    near(r.measure(10).db(out(6), a), 0.0, 0.05, "gate off");
    r.i("/ch/01/gate/on", 1);
    let m = r.measure(100);
    assert!(m.db(out(6), a) < -50.0, "closed: {}", m.db(out(6), a));
    assert!(r.meter(0, meters::word::GATE_GR) > 50.0, "gate GR meter");
    r.t("/ch/01/gate/thr -60");
    near(
        r.measure(100).db(out(6), a),
        0.0,
        0.1,
        "open below the signal",
    );
    // expander 1:2 below threshold: attenuated, but not by the full range
    r.t("/ch/01/gate/thr -20");
    r.i("/ch/01/gate/mode", 0); // EXP2
    let e = r.measure(100).db(out(6), a);
    assert!(e < -3.0 && e > -40.0, "EXP2 {e}");
    // ducker: above threshold the signal is ducked by the range
    r.i("/ch/01/gate/mode", 4); // DUCK
    r.t("/ch/01/gate/thr -60");
    r.t("/ch/01/gate/range 20");
    near(r.measure(100).db(out(6), a), -20.0, 1.0, "DUCK by range");
    // external key: ch 2 (keysrc 2) opens ch 1's gate
    r.i("/ch/01/gate/mode", 3); // GATE
    r.t("/ch/01/gate/range 60");
    r.t("/ch/01/gate/thr -30");
    r.i("/ch/01/gate/keysrc", 2);
    assert!(r.measure(100).db(out(6), a) < -50.0, "key silent: closed");
    r.sig[1] = Sig::Sine(100.0, 0.5);
    near(r.measure(100).db(out(6), a), 0.0, 0.1, "key ch 2 opens");
    // key filter: a 2 kHz high-pass on the key removes the 100 Hz key
    r.t("/ch/01/gate/filter/f 2000");
    r.i("/ch/01/gate/filter/type", 1); // LC12
    r.i("/ch/01/gate/filter/on", 1);
    assert!(r.measure(100).db(out(6), a) < -50.0, "key filtered: closed");
}

// --------------------------------------------------------------------------------------------
// dynamics (comp / exp, key, position, mix, makeup, GR meter)

#[test]
fn dynamics_modes_key_position() {
    // Out 6 = ch 1 PRE (after dyn POST), Out 7 = ch 1 EQ-> (before dyn POST)
    let mut r = ch1_rig(
        "PRE",
        &[
            "/outputs/main/07 26 EQ-> OFF",
            "/ch/01/dyn OFF COMP RMS LOG -30 4.0 0 0.00 0 0.02 5 POST 0 100 OFF",
        ],
    );
    r.sig[0] = Sig::Sine(1000.0, 0.5); // -9 dBFS RMS: 21 dB over
    let a = 0.5;
    near(r.measure(10).db(out(6), a), 0.0, 0.05, "dyn off");
    r.i("/ch/01/dyn/on", 1);
    let gr = -r.measure(200).db(out(6), a);
    assert!((13.0..19.0).contains(&gr), "4:1 over 21 dB: GR {gr}");
    let meter = r.meter(0, meters::word::DYN_GR);
    assert!((meter - gr as f32).abs() < 1.5, "GR meter {meter} vs {gr}");
    // ratio from X32-Edit (,i enum index 9 = 10:1)
    r.i("/ch/01/dyn/ratio", 9);
    let gr10 = -r.measure(200).db(out(6), a);
    assert!(gr10 > gr + 2.0, "10:1 {gr10} > 4:1 {gr}");
    // makeup gain +6 dB
    r.t("/ch/01/dyn/mgain 6");
    near(r.measure(50).db(out(6), a), 6.0 - gr10, 0.5, "makeup");
    // mix 0 %: parallel dry only (makeup applies to the wet path [I]); level near unity
    r.t("/ch/01/dyn/mgain 0");
    r.t("/ch/01/dyn/mix 0");
    near(r.measure(50).db(out(6), a), 0.0, 0.5, "mix 0 %");
    r.t("/ch/01/dyn/mix 100");
    // expander mode: above threshold nothing, below it attenuates
    r.i("/ch/01/dyn/mode", 1);
    near(
        r.measure(100).db(out(6), a),
        0.0,
        0.3,
        "EXP above threshold",
    );
    r.t("/ch/01/dyn/thr 0");
    assert!(r.measure(200).db(out(6), a) < -5.0, "EXP below threshold");
    r.i("/ch/01/dyn/mode", 0);
    r.t("/ch/01/dyn/thr -30");
    // position: with an EQ boost of +12 dB at 1 kHz, POST (after the EQ) compresses more
    r.t("/ch/01/eq/2 PEQ 1k00 +12.00 2.0");
    r.i("/ch/01/eq/on", 1);
    let post = 12.0 - r.measure(200).db(out(6), a);
    r.i("/ch/01/dyn/pos", 0); // PRE
    let m = r.measure(200);
    let pre = 12.0 - m.db(out(6), a);
    assert!(post > pre + 5.0, "GR POST {post} > PRE {pre}");
    // dyn PRE: the EQ-> tap already carries the compression
    near(
        m.db(out(7), a),
        m.db(out(6), a),
        0.05,
        "EQ-> includes dyn PRE",
    );
    r.i("/ch/01/eq/on", 0);
    r.i("/ch/01/dyn/pos", 1);
    // external key: ch 2 (silent) keys ch 1 -> no reduction; a loud ch 2 compresses ch 1
    r.i("/ch/01/dyn/keysrc", 2);
    near(r.measure(200).db(out(6), a), 0.0, 0.3, "silent key");
    r.sig[1] = Sig::Sine(1000.0, 0.5);
    assert!(r.measure(200).db(out(6), a) < -10.0, "keyed by ch 2");
}

// --------------------------------------------------------------------------------------------
// EQ: channel 4-band, bus 6-band, main / matrix crossover

#[test]
fn eq_channel_bus_main_crossover() {
    let mut r = ch1_rig(
        "EQ->",
        &[
            // ch 1 -> bus 1 (POST, 0 dB) -> Out 7; bus 1 -> mtx 1 -> Out 8
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
            "/bus/01/mix/01 ON 0 +0 POST 0",
            "/mtx/01/mix ON 0",
            "/outputs/main/07 4 POST OFF",
            "/outputs/main/08 20 POST OFF",
        ],
    );
    let a = 0.1;
    r.t("/ch/01/eq/2 PEQ 1k00 +12.00 2.0");
    near(r.measure(10).db(out(6), a), 0.0, 0.05, "eq off");
    r.i("/ch/01/eq/on", 1);
    let m = r.measure(20);
    near(m.db(out(6), a), 12.0, 0.2, "PEQ +12 at 1 kHz");
    near(
        m.db(out(7), a),
        12.0 + FADER0_DB * 2.0,
        0.2,
        "bus 1 carries it",
    );
    r.sig[0] = Sig::Sine(100.0, 0.1);
    near(r.measure(50).db(out(6), a), 0.0, 0.3, "PEQ leaves 100 Hz");
    // channel band 4 type HCut at 1 kHz: 5 kHz is cut
    r.sig[0] = Sig::Sine(5000.0, 0.1);
    r.t("/ch/01/eq/4 HCut 1k00 +0.00 0.7");
    assert!(r.measure(20).db(out(6), a) < -20.0, "HCut");
    r.i("/ch/01/eq/on", 0);
    // bus 6-band: band 6 PEQ -12 at 5 kHz
    r.t("/bus/01/eq/6 PEQ 5k00 -12.00 2.0");
    r.i("/bus/01/eq/on", 1);
    near(r.measure(20).db(out(7), a), -12.0, 0.3, "bus band 6");
    r.i("/bus/01/eq/on", 0);
    // matrix crossover: band 1 LR24 at 1 kHz (high-pass) cuts 100 Hz, band 2 is ignored
    r.sig[0] = Sig::Sine(100.0, 0.1);
    near(r.measure(10).db(out(8), a), 0.0, 0.1, "mtx eq off");
    r.t("/mtx/01/eq/2 PEQ 100.0 +15.00 1.0");
    r.t("/mtx/01/eq/1 LR24 1k00 +0.00 0.7");
    r.i("/mtx/01/eq/on", 1);
    assert!(r.measure(100).db(out(8), a) < -30.0, "mtx LR24 xover");
    // main LR crossover on band 6 (low-pass BU24 at 1 kHz) cuts 5 kHz
    r.sig[0] = Sig::Sine(5000.0, 0.1);
    let before = r.measure(10).db(out(1), a);
    r.t("/main/st/eq/6 BU24 1k00 +0.00 0.7");
    r.i("/main/st/eq/on", 1);
    assert!(
        r.measure(100).db(out(1), a) < before - 30.0,
        "main BU24 xover"
    );
}

// --------------------------------------------------------------------------------------------
// insert slots (FX bypassed until X040)

#[test]
fn insert_slot_bypass() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
            "/outputs/main/07 4 POST OFF",
        ],
    );
    let a = 0.1;
    let m0 = r.measure(4);
    for (sel, pos) in [(1, 0), (2, 1), (17, 1)] {
        r.i("/ch/01/insert/sel", sel);
        r.i("/ch/01/insert/pos", pos);
        r.i("/ch/01/insert/on", 1);
        r.i("/bus/01/insert/sel", sel);
        r.i("/bus/01/insert/on", 1);
        let m = r.measure(4);
        near(m.db(out(6), a), m0.db(out(6), a), 0.01, "ch insert passes");
        near(m.db(out(7), a), m0.db(out(7), a), 0.01, "bus insert passes");
    }
}

// --------------------------------------------------------------------------------------------
// pan / fader / mute, main LR

#[test]
fn pan_fader_mute_main() {
    let mut r = ch1_rig("POST", &[]);
    let a = 0.1;
    let m = r.measure(4);
    near(m.db(out(2), a), m.db(out(1), a), 0.01, "centre");
    r.f("/ch/01/mix/pan", 0.0); // -100
    let m = r.measure(4);
    near(m.db(out(1), a), 2.0 * FADER0_DB, 0.05, "hard left");
    assert!(m.db(out(2), a) < -100.0, "right silent");
    r.f("/ch/01/mix/pan", 0.5);
    // fader -10 dB from X32-Edit (,f 0.5 = -10 dB)
    r.f("/ch/01/mix/fader", 0.5);
    let m = r.measure(4);
    near(m.db(out(6), a), -10.0, 0.05, "fader -10 POST");
    near(
        m.db(out(1), a),
        -10.0 + CENTRE_DB + FADER0_DB,
        0.05,
        "main L",
    );
    r.i("/ch/01/mix/on", 0);
    let m = r.measure(4);
    assert!(m.db(out(6), a) < -150.0 && m.db(out(1), a) < -150.0, "mute");
    r.i("/ch/01/mix/on", 1);
    // LR assign off
    r.i("/ch/01/mix/st", 0);
    assert!(r.measure(4).db(out(1), a) < -150.0, "st OFF");
    r.i("/ch/01/mix/st", 1);
    // main fader / mute / balance
    r.f("/main/st/mix/fader", 0.5);
    near(
        r.measure(4).db(out(1), a),
        -20.0 + CENTRE_DB,
        0.05,
        "main fader",
    );
    r.f("/main/st/mix/pan", 1.0); // balance right: L silent
    assert!(r.measure(4).db(out(1), a) < -100.0, "main balance");
    r.i("/main/st/mix/on", 0);
    assert!(r.measure(4).db(out(2), a) < -150.0, "main mute");
}

// --------------------------------------------------------------------------------------------
// 16 sends, every tap

#[test]
fn sends_16_buses_every_tap() {
    let mut l: Vec<String> = Vec::new();
    for b in 1..=16 {
        l.push(format!("/bus/{b:02}/mix ON 0 OFF +0 OFF -oo"));
        l.push(format!("/outputs/p16/{b:02} {} POST OFF", src::bus(b)));
    }
    let lr: Vec<&str> = l.iter().map(|s| s.as_str()).collect();
    let mut r = ch1_rig("PRE", &lr);
    let a = 0.1;
    // each send on its own (pairs' odd send carries the tap: POST)
    for k in 1..=16 {
        if k % 2 == 1 {
            r.i(&format!("/ch/01/mix/{k:02}/type"), 4);
        }
        r.f(&format!("/ch/01/mix/{k:02}/level"), 0.75); // 0 dB (level law: 0.75)
        let m = r.measure(4);
        for b in 1..=16 {
            let d = m.db(p16(b), a);
            if b == k {
                near(d, 2.0 * FADER0_DB, 0.1, &format!("send {k} -> bus {b}"));
            } else {
                assert!(d < -150.0, "send {k} leaks into bus {b}: {d}");
            }
        }
        r.i(&format!("/ch/01/mix/{k:02}/on"), 0);
        r.measure(1);
        assert!(r.measure(2).db(p16(k), a) < -150.0, "send {k} off");
        r.i(&format!("/ch/01/mix/{k:02}/on"), 1);
        r.f(&format!("/ch/01/mix/{k:02}/level"), 0.0);
    }
    // taps of send 1: ducker -20 dB (gate), EQ +12 dB at 1 kHz, dyn POST makeup +6 dB, fader -20
    r.f("/ch/01/mix/01/level", 0.75);
    r.t("/ch/01/gate ON DUCK -80 20 0 0.02 5 0");
    r.t("/ch/01/eq/2 PEQ 1k00 +12.00 2.0");
    r.i("/ch/01/eq/on", 1);
    r.t("/ch/01/dyn ON COMP RMS LOG 0 1.1 0 6.00 0 0.02 5 POST 0 100 OFF");
    r.t("/ch/01/mix/fader -20");
    let bus = 2.0 * FADER0_DB; // bus fader + send level "0 dB" steps
    for (ty, want) in [
        (0, 0.0),   // IN/LC
        (1, -20.0), // <-EQ (after the gate)
        (2, -8.0),  // EQ->
        (3, -2.0),  // PRE (after dyn POST)
        (4, -22.0), // POST
        (5, -22.0), // GRP (post-fader, unity; mono bus)
    ] {
        r.i("/ch/01/mix/01/type", ty);
        let m = r.measure(100);
        let fudge = if ty >= 4 { FADER0_DB } else { 0.0 };
        near(
            m.db(p16(1), a),
            want + bus + fudge - if ty == 5 { FADER0_DB } else { 0.0 },
            0.3,
            &format!("send 1 tap {ty}"),
        );
    }
}

// --------------------------------------------------------------------------------------------
// bus link (stereo bus pairs)

#[test]
fn bus_link_stereo_send() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/ch/01/mix/02 ON -oo",
            "/bus/01/mix ON 0 OFF -100 OFF -oo",
            "/bus/02/mix ON 0 OFF +100 OFF -oo",
            "/outputs/main/07 4 POST OFF",
            "/outputs/main/08 5 POST OFF",
        ],
    );
    let a = 0.1;
    let m = r.measure(4);
    near(m.db(out(7), a), 2.0 * FADER0_DB, 0.1, "unlinked bus 1");
    assert!(
        m.db(out(8), a) < -150.0,
        "unlinked bus 2 follows send 2 (-oo)"
    );
    r.i("/config/buslink/1-2", 1);
    let m = r.measure(4);
    near(
        m.db(out(7), a),
        m.db(out(8), a),
        0.05,
        "linked: centre pan to both",
    );
    near(m.db(out(7), a), CENTRE_DB + 2.0 * FADER0_DB, 0.1, "pan law");
    r.f("/ch/01/mix/01/pan", 0.0);
    let m = r.measure(4);
    assert!(m.db(out(8), a) < -100.0, "send pan hard left: bus 2 silent");
    // the link mirror keeps the pair's bus parameters equal
    r.f("/bus/01/mix/fader", 0.5);
    assert_eq!(r.raw("/bus/02/mix/fader"), r.raw("/bus/01/mix/fader"));
}

// --------------------------------------------------------------------------------------------
// LR / M-C: LR+M and LCR

#[test]
fn main_lr_mono_and_lcr() {
    let mut r = ch1_rig("POST", &[]);
    let a = 0.1;
    assert!(r.measure(4).db(out(3), a) < -150.0, "M/C unassigned");
    r.i("/ch/01/mix/mono", 1);
    r.f("/ch/01/mix/mlevel", 0.75); // 0 dB
    let m = r.measure(4);
    near(m.db(out(3), a), 3.0 * FADER0_DB, 0.1, "M/C at mlevel");
    near(
        m.db(out(1), a),
        CENTRE_DB + 2.0 * FADER0_DB,
        0.1,
        "LR unchanged",
    );
    r.i("/ch/01/mix/st", 0);
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -150.0);
    near(m.db(out(3), a), 3.0 * FADER0_DB, 0.1, "M/C without LR");
    r.f("/main/m/mix/fader", 0.5);
    near(
        r.measure(4).db(out(3), a),
        -10.0 + 2.0 * FADER0_DB,
        0.1,
        "M/C fader",
    );
    r.f("/main/m/mix/fader", 0.75);
    // LCR: pans L-C-R; centre goes to M/C only
    r.i("/ch/01/mix/st", 1);
    r.i("/config/mono/mode", 1);
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -100.0, "LCR centre: L silent");
    near(m.db(out(3), a), 3.0 * FADER0_DB, 0.1, "LCR centre on C");
    r.f("/ch/01/mix/pan", 0.0);
    let m = r.measure(4);
    near(m.db(out(1), a), 2.0 * FADER0_DB, 0.1, "LCR hard left on L");
    assert!(m.db(out(3), a) < -100.0, "LCR hard left: C silent");
}

// --------------------------------------------------------------------------------------------
// matrices

#[test]
fn matrix_sends_and_link() {
    let mut r = ch1_rig(
        "POST",
        &[
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
            "/mtx/01/mix ON 0",
            "/mtx/02/mix ON 0",
            "/mtx/03/mix ON 0",
            "/outputs/main/07 20 POST OFF",
            "/outputs/main/08 21 POST OFF",
            "/outputs/main/09 22 POST OFF",
        ],
    );
    let a = 0.1;
    assert!(r.measure(4).db(out(7), a) < -150.0);
    r.t("/bus/01/mix/01 ON 0 +0 POST 0");
    near(
        r.measure(4).db(out(7), a),
        3.0 * FADER0_DB,
        0.1,
        "bus 1 -> mtx 1",
    );
    // main LR -> mtx 3 (stereo source into a mono matrix: (L+R)/2)
    r.t("/main/st/mix/03 ON 0 +0 POST 0");
    let m = r.measure(4);
    near(
        m.db(out(9), a),
        CENTRE_DB + 3.0 * FADER0_DB,
        0.1,
        "main -> mtx 3",
    );
    // bus -> matrix taps: PRE ignores the bus fader
    r.f("/bus/01/mix/fader", 0.5);
    near(
        r.measure(4).db(out(7), a),
        -10.0 + 2.0 * FADER0_DB,
        0.1,
        "POST tap",
    );
    r.i("/bus/01/mix/01/type", 3);
    near(
        r.measure(4).db(out(7), a),
        3.0 * FADER0_DB - FADER0_DB,
        0.1,
        "PRE tap",
    );
    // matrix link: odd send's pan feeds the pair
    r.i("/config/mtxlink/1-2", 1);
    r.f("/bus/01/mix/01/pan", 1.0);
    let m = r.measure(4);
    assert!(
        m.db(out(7), a) < -100.0,
        "linked mtx: pan right, mtx 1 silent"
    );
    assert!(m.db(out(8), a) > -1.0, "linked mtx 2 carries it");
    // matrix polarity (preamp invert)
    r.i("/mtx/02/preamp/invert", 1);
    assert!(r.measure(40).corr(out(8), r.sig[0]) < -0.999, "mtx invert");
}

// --------------------------------------------------------------------------------------------
// DCA and mute groups (incl. +M output taps)

#[test]
fn dca_and_mute_groups() {
    let mut r = ch1_rig("PRE+M", &["/outputs/main/07 26 PRE OFF"]);
    let a = 0.1;
    let base = r.measure(4).db(out(1), a);
    r.i("/ch/01/grp/dca", 0b1);
    r.f("/dca/1/fader", 0.5);
    near(
        r.measure(4).db(out(1), a),
        base - 10.0 - FADER0_DB,
        0.05,
        "DCA 1 -10",
    );
    // DCA 2 too: the faders multiply
    r.i("/ch/01/grp/dca", 0b11);
    r.f("/dca/2/fader", 0.5);
    near(
        r.measure(4).db(out(1), a),
        base - 20.0 - 2.0 * FADER0_DB,
        0.05,
        "DCA 1+2",
    );
    // a muted DCA mutes the strip, POST and the +M direct out (routing refresh)
    r.routed(|r| r.i("/dca/2/on", 0));
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -150.0, "DCA mute");
    assert!(m.db(out(6), a) < -150.0, "PRE+M follows the DCA mute");
    near(m.db(out(7), a), 0.0, 0.01, "PRE ignores mutes");
    r.routed(|r| r.i("/dca/2/on", 1));
    r.i("/ch/01/grp/dca", 0);
    near(r.measure(4).db(out(6), a), 0.0, 0.01, "PRE+M back");
    // mute group 3
    r.i("/ch/01/grp/mute", 0b100);
    r.routed(|r| r.i("/config/mute/3", 1));
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -150.0, "mute group");
    assert!(m.db(out(6), a) < -150.0, "PRE+M follows the mute group");
    r.routed(|r| r.i("/config/mute/3", 0));
    near(r.measure(4).db(out(1), a), base, 0.05, "mute group off");
    // channel mute switches +M too
    r.routed(|r| r.i("/ch/01/mix/on", 0));
    assert!(r.measure(4).db(out(6), a) < -150.0, "PRE+M follows mix/on");
}

// --------------------------------------------------------------------------------------------
// solo PFL / AFL, monitor source / level / dim / mono

#[test]
fn solo_and_monitor() {
    let mut r = ch1_rig(
        "PRE",
        &["/config/solo 0.0 LR 0.0 PFL PFL PFL OFF OFF OFF -20 OFF OFF OFF 0.3 OFF OFF OFF"],
    );
    let a = 0.1;
    r.f("/ch/01/mix/fader", 0.5); // -10 dB
    let m = r.measure(4);
    // no solo: monitor = source LR (main POST), one block late
    near(m.db(out(4), a), m.db(out(1), a), 0.05, "monitor = LR");
    r.i("/config/solo/source", 0);
    assert!(r.measure(4).db(out(4), a) < -150.0, "source OFF");
    // PFL solo: ch 1 PRE on both sides at unity
    r.i("/-stat/solosw/01", 1);
    assert_eq!(r.raw("/-stat/solo"), 1, "solo LED");
    let m = r.measure(4);
    near(m.db(out(4), a), 0.0, 0.05, "PFL L");
    near(m.db(out(5), a), 0.0, 0.05, "PFL R");
    // AFL: post-fader post-pan
    r.i("/config/solo/chmode", 1);
    near(
        r.measure(4).db(out(4), a),
        -10.0 + CENTRE_DB + FADER0_DB,
        0.1,
        "AFL",
    );
    r.i("/config/solo/chmode", 0);
    // monitor level -10, dim -20
    r.f("/config/solo/level", 0.5);
    near(r.measure(4).db(out(4), a), -10.0, 0.1, "monitor level");
    r.i("/config/solo/dim", 1);
    near(r.measure(4).db(out(4), a), -30.0, 0.1, "dim");
    r.i("/config/solo/dim", 0);
    r.f("/config/solo/level", 0.75);
    // pan hard left + AFL + mono: both sides carry (L+R)/2
    r.i("/config/solo/chmode", 1);
    r.f("/ch/01/mix/pan", 0.0);
    assert!(
        r.measure(4).db(out(5), a) < -100.0,
        "AFL hard left: R silent"
    );
    r.i("/config/solo/mono", 1);
    let m = r.measure(4);
    near(m.db(out(5), a), m.db(out(4), a), 0.05, "mono");
    // bus solo (switch 49) and DCA solo (switch 73)
    r.i("/config/solo/mono", 0);
    r.i("/-stat/solosw/01", 0);
    r.t("/ch/01/mix/01 ON 0 +0 PRE 0");
    r.i("/-stat/solosw/49", 1);
    near(r.measure(4).db(out(4), a), FADER0_DB, 0.1, "bus 1 PFL");
    r.i("/-stat/solosw/49", 0);
    r.i("/ch/01/grp/dca", 0b1);
    r.i("/-stat/solosw/73", 1);
    near(
        r.measure(4).db(out(4), a),
        0.0,
        0.1,
        "DCA 1 solo (PFL member)",
    );
    // monitor delay 10 ms
    r.i("/-stat/solosw/73", 0);
    r.sig[0] = Sig::Clicks(4800);
    r.i("/-stat/solosw/01", 1);
    r.i("/config/solo/chmode", 0);
    r.t("/config/solo/delaytime 10.0");
    r.i("/config/solo/delay", 1);
    r.run(100);
    let m = r.capture_n(100);
    // + one block: the output patch reads the monitor one block late
    assert_eq!(
        m.first_above(out(4), 0.5).map(|t| t % 4800),
        Some(480 + BLOCK as u64),
        "monitor delay"
    );
}

// --------------------------------------------------------------------------------------------
// talkback, oscillator

#[test]
fn talkback_and_oscillator() {
    let mut r = Rig::new(&[
        "/bus/01/mix ON 0 OFF +0 OFF -oo",
        "/outputs/main/06 4 POST OFF",
        "/config/talk ON EXT",
        "/config/talk/A 0.0 ON OFF %000000000000000000",
        "/config/solo 0.0 LR 0.0 PFL PFL PFL OFF OFF OFF -20 OFF OFF OFF 0.3 OFF OFF OFF",
        "/ch/02/mix ON 0 ON +0 OFF -oo",
    ]);
    r.talk = Sig::Sine(1000.0, 0.1);
    r.sig[1] = Sig::Sine(500.0, 0.1);
    let a = 0.1;
    let mon0 = r.measure(4).db(out(4), a);
    r.i("/config/talk/A/destmap", 1); // bus 1
    assert!(r.measure(4).db(out(6), a) < -150.0, "talk A off");
    r.i("/-stat/talk/A", 1);
    let m = r.measure(4);
    near(m.db(out(6), a), FADER0_DB, 0.1, "talk A -> bus 1");
    near(m.db(out(4), a), mon0 - 20.0, 0.1, "talk dims the monitor");
    r.i("/config/talk/A/destmap", 1 << 16); // LR
    let m = r.measure(4);
    assert!(m.db(out(6), a) < -150.0, "bus 1 no longer");
    assert!(m.corr(out(1), Sig::Sine(1000.0, 1.0)) > 0.3, "talk on LR");
    r.i("/-stat/talk/A", 0);
    // oscillator: sine 1 kHz at -20 dBFS peak to bus 1, then L+R
    r.sig[1] = Sig::Off;
    r.t("/config/osc/level -20");
    r.t("/config/osc/f1 1k00");
    r.i("/config/osc/type", 0);
    r.i("/config/osc/dest", 0);
    assert!(r.measure(4).db(out(6), a) < -150.0, "osc off");
    r.i("/-stat/osc/on", 1);
    let m = r.measure(4);
    near(m.db(out(6), 1.0), -20.0 + FADER0_DB, 0.1, "osc -> bus 1");
    let osc_meter = r.bank.get(meters::misc_cell(meters::misc::OSC));
    assert!(osc_meter > 0.05, "osc meter {osc_meter}");
    r.i("/config/osc/dest", 18); // L+R
    let m = r.measure(4);
    near(m.db(out(1), 1.0), -20.0 + FADER0_DB, 0.1, "osc -> L");
    near(m.db(out(2), 1.0), -20.0 + FADER0_DB, 0.1, "osc -> R");
    r.i("/config/osc/type", 1); // pink: same RMS as the sine
    r.run(40);
    near(
        r.capture_n(2000).db(out(1), 1.0),
        -20.0,
        0.5,
        "pink (2.7 s)",
    );
    r.i("/config/osc/type", 2); // white
    r.run(40);
    near(
        r.capture_n(2000).db(out(1), 1.0),
        -20.0,
        0.5,
        "white (2.7 s)",
    );
}

// --------------------------------------------------------------------------------------------
// automix

#[test]
fn automix_gain_sharing() {
    let mut r = Rig::new(&[
        "/ch/01/mix ON 0 ON +0 OFF -oo",
        "/ch/02/mix ON 0 ON +0 OFF -oo",
        "/outputs/main/06 26 POST OFF",
        "/outputs/main/07 27 POST OFF",
        "/config/amixenable OFF OFF",
    ]);
    r.sig[0] = Sig::Sine(1000.0, 0.3);
    r.sig[1] = Sig::Sine(500.0, 0.003); // 40 dB lower
    let m = r.measure(10);
    near(m.db(out(6), 0.3), FADER0_DB, 0.05, "no automix ch 1");
    near(m.db(out(7), 0.003), FADER0_DB, 0.05, "no automix ch 2");
    r.i("/ch/01/automix/group", 1);
    r.i("/ch/02/automix/group", 1);
    r.i("/config/amixenable/X", 1);
    let m = r.measure(400);
    near(m.db(out(6), 0.3), FADER0_DB, 0.2, "talker stays up");
    assert!(
        m.db(out(7), 0.003) < -30.0,
        "quiet mic shares down: {}",
        m.db(out(7), 0.003)
    );
    // the automix meter (/meters/16) shows ch 2's reduction
    let gr = r.bank.get(meters::automix_cell(1));
    assert!(gr > 30.0, "automix GR meter {gr}");
    // weight +12 dB on ch 2 lifts it
    let before = m.db(out(7), 0.003);
    r.t("/ch/02/automix/weight 12");
    assert!(r.measure(400).db(out(7), 0.003) > before + 4.0, "weight");
    r.i("/config/amixenable/X", 0);
    near(
        r.measure(100).db(out(7), 0.003),
        FADER0_DB,
        0.2,
        "disabled: unity",
    );
}

// --------------------------------------------------------------------------------------------
// output patch, tap, polarity, delay; card routing blocks

#[test]
fn output_patch_tap_polarity_delay() {
    let mut r = ch1_rig("PRE", &["/ch/02/mix ON 0 ON +0 OFF -oo"]);
    r.sig[1] = Sig::Sine(500.0, 0.2);
    let m = r.measure(4);
    assert!(m.corr(out(6), r.sig[0]) > 0.999);
    // re-patch Out 6 to ch 2 from X32-Edit
    r.routed(|r| r.i("/outputs/main/06/src", src::ch(2)));
    let m = r.measure(2);
    assert!(m.corr(out(6), r.sig[1]) > 0.999, "Out 6 <- ch 2");
    r.routed(|r| r.i("/outputs/main/06/invert", 1));
    assert!(
        r.measure(2).corr(out(6), r.sig[1]) < -0.999,
        "output invert"
    );
    // tap POST follows the fader
    r.routed(|r| r.i("/outputs/main/06/pos", 8));
    r.f("/ch/02/mix/fader", 0.5);
    near(r.measure(4).db(out(6), 0.2), -10.0, 0.05, "POST tap");
    // P16 and aux outs are patched the same way
    r.routed(|r| r.i("/outputs/p16/01/src", src::ch(2)));
    assert!(r.measure(2).corr(p16(1), r.sig[1]) > 0.999, "P16 1 <- ch 2");
    // output delay 10 ms on Out 6 (clicks on ch 2)
    r.sig[1] = Sig::Clicks(4800);
    r.f("/ch/02/mix/fader", 0.75);
    r.routed(|r| r.i("/outputs/main/06/invert", 0));
    let m = r.capture_n(100);
    assert_eq!(m.first_above(out(6), 0.5).map(|t| t % 4800), Some(0));
    r.t("/outputs/main/06/delay/time 10.0");
    r.i("/outputs/main/06/delay/on", 1);
    r.run(4);
    let m = r.capture_n(100);
    assert_eq!(
        m.first_above(out(6), 0.5).map(|t| t % 4800),
        Some(480),
        "output delay 10 ms"
    );
    // card routing block: card out 1-8 <- P16 1-8 instead of Out 1-8
    r.routed(|r| r.t("/config/routing/CARD P161-8 OUT9-16 P161-8 P169-16"));
    r.sig[1] = Sig::Sine(500.0, 0.2);
    let m = r.measure(2);
    assert!(
        m.corr(out(1), r.sig[1]) > 0.999,
        "card out 1 <- P16 1 (ch 2)"
    );
    assert!(
        m.corr(p16(1), r.sig[1]) > 0.999,
        "card out 17 <- P16 1 (ch 2)"
    );
}

// --------------------------------------------------------------------------------------------
// meters over OSC: levels, gate / dyn gain, RTA

#[test]
fn meters_and_rta_over_osc() {
    let mut r = ch1_rig(
        "PRE",
        &["/ch/01/dyn ON COMP RMS LOG -30 4.0 0 0.00 0 0.02 5 POST 0 100 OFF"],
    );
    r.sig[0] = Sig::Sine(1000.0, 0.5);
    // RTA on ch 1 POST-EQ (X32-Edit: /-stat/rtasource then /-action/setrtasrc)
    r.i("/-stat/rtasource", 98);
    r.i("/-action/setrtasrc", 98);
    let sub = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    sub.set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    for n in [1usize, 15] {
        let m = Message::new(
            "/batchsubscribe",
            vec![
                Arg::Str(format!("meters/{n}")),
                Arg::Str(format!("/meters/{n}")),
                Arg::Int(0),
                Arg::Int(0),
                Arg::Int(1),
            ],
        );
        sub.send_to(&m.to_vec(), r.addr()).unwrap();
    }
    // real-time paced cycles while the meter thread reads the bank / RTA ring
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
    let t0 = Instant::now();
    let mut buf = [0u8; 8192];
    let mut k = 0u32;
    while t0.elapsed() < Duration::from_millis(1500) {
        r.run(1);
        k += 1;
        let due = Duration::from_secs_f64(k as f64 * BLOCK as f64 / FS);
        while t0.elapsed() < due {
            if let Ok((n, _)) = sub.recv_from(&mut buf) {
                if let Ok(m) = Message::decode(&buf[..n]) {
                    if let Some(Arg::Blob(b)) = m.args.first() {
                        blobs.retain(|(a, _)| *a != m.addr);
                        blobs.push((m.addr.clone(), b.clone()));
                    }
                }
            }
        }
    }
    let get = |a: &str| -> Vec<u8> {
        blobs
            .iter()
            .find(|(x, _)| x == a)
            .unwrap_or_else(|| panic!("no {a}"))
            .1[4..]
            .to_vec()
    };
    let m1: Vec<f32> = get("meters/1")
        .chunks(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    // ch 1 meters after its dynamics (4:1 at -30 dB on a -9 dBFS RMS sine, ~16 dB GR)
    assert!((0.05..0.15).contains(&m1[0]), "ch 1 level {}", m1[0]);
    assert!(m1[32] > 0.99, "ch 1 gate gain (gate off) {}", m1[32]);
    assert_eq!(m1[1], 0.0, "ch 2 level");
    assert!(m1[64] < 0.3, "ch 1 dyn gain (compressing) {}", m1[64]);
    assert!(m1[65] > 0.99, "ch 2 dyn gain {}", m1[65]);
    let rta: Vec<f32> = get("meters/15")
        .chunks(2)
        .map(|c| i16::from_le_bytes(c.try_into().unwrap()) as f32 / 256.0)
        .collect();
    let peak = (0..rta.len())
        .max_by(|&a, &b| rta[a].total_cmp(&rta[b]))
        .unwrap();
    let f = x32_engine::rta::band_freq(peak);
    assert!(
        (900.0..1120.0).contains(&f),
        "RTA peak band {peak} = {f} Hz"
    );
    assert!(rta[peak] > -30.0, "RTA peak level {}", rta[peak]);
    assert!(rta[20] < rta[peak] - 40.0, "RTA far band {}", rta[20]);
}
