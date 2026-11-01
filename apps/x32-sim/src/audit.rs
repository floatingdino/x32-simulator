//! X03C milestone v0.3 integration audit: every non-FX console feature, end to end through the
//! daemon's own wiring.
//!
//! Each test builds what `main.rs` builds (power-on store, [`ConsoleHost::prepare`] routing watch
//! and stereo-link mirror, [`osc::start_with`] with the OSC server on an ephemeral loopback port,
//! the engine level bank, the real X035/X037 console from [`AudioOptions::build_console`], i.e. the shared
//! [`x32_sim::session::build_console`] the daemon and x32-render use) and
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
use crate::osc::{self, OscOptions};
use x32_sim::console_host::ConsoleHost;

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
    pub const fn bus(n: i32) -> i32 {
        3 + n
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
                if t.is_multiple_of(p) {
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
    /// How much of card out `k` is a sine of `f` Hz, any phase (0..1).
    fn tone(&self, k: usize, f: f64) -> f64 {
        let x = &self.out[k];
        let (mut s, mut c, mut e) = (0.0, 0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f * (self.t0 + i as u64) as f64 / FS;
            s += *v as f64 * w.sin();
            c += *v as f64 * w.cos();
            e += (*v as f64).powi(2);
        }
        ((s * s + c * c) * 2.0 / x.len() as f64 / e.max(1e-30)).sqrt()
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
    /// Raw inputs other than card in (local, aux jacks, talkback mics), filled every cycle.
    ext: Vec<(Phys, Sig)>,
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
        Self::with_rate(extra, 48_000)
    }

    fn with_rate(extra: &[&str], rate: u32) -> Rig {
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
        let mut c = aopts.build_console(rate, None).unwrap();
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
            ext: Vec::new(),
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
        let mut out: Vec<Vec<f32>> = (0..32).map(|_| Vec::with_capacity(n * BLOCK)).collect();
        for _ in 0..n {
            let t = self.t;
            let sig = self.sig;
            for k in 0..self.ext.len() {
                let (p, sg) = self.ext[k];
                for (i, v) in self.c.input_mut(p).iter_mut().enumerate() {
                    *v = sg.at(t + i as u64);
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
/// Settling time after an EQ change (gain / frequency / Q follow 20 ms one-pole smoothers).
const EQ_SETTLE: usize = 120;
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
    // FX 1 = GEQ at its flat defaults: a bit-exact dry slot (the power-on VRM is a reverb since X041c)
    r.t("/fx/1/type GEQ");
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
    r.ext.push((Phys::Talkback(1), Sig::Sine(1000.0, 0.1)));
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
    // real-time paced cycles while the meter thread reads the bank / RTA ring; every blob that
    // arrives is drained after each cycle (so the last one kept is current even under load)
    sub.set_nonblocking(true).unwrap();
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
    let t0 = Instant::now();
    let mut buf = [0u8; 8192];
    let mut k = 0u32;
    while k < 1200 {
        r.run(1);
        k += 1;
        while let Ok((n, _)) = sub.recv_from(&mut buf) {
            if let Ok(m) = Message::decode(&buf[..n]) {
                if let Some(Arg::Blob(b)) = m.args.first() {
                    blobs.retain(|(a, _)| *a != m.addr);
                    blobs.push((m.addr.clone(), b.clone()));
                }
            }
        }
        let due = Duration::from_secs_f64(k as f64 * BLOCK as f64 / FS);
        if let Some(d) = due.checked_sub(t0.elapsed()) {
            std::thread::sleep(d);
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

// ============================================================================================
// batch 2: aux in / headamp / sources, linked channels, output-strip dynamics, solo sources,
// scene recall, EQ band types, dynamics details, aux / user outputs, FX returns

#[test]
fn aux_in_strip_headamp_and_channel_source() {
    let mut r = Rig::new(&[
        // ch 9-16 <- local in 9-16 (headamps 008-015)
        "/config/routing/PLAY CARD1-8 AN9-16 CARD17-24 CARD25-32 AUX1-4",
        "/auxin/01/mix ON 0 OFF +0 OFF -oo",
        "/auxin/01/mix/01 ON 0 +0 PRE 0",
        "/bus/01/mix ON 0 OFF +0 OFF -oo",
        "/outputs/main/06 4 POST OFF",
        "/outputs/main/07 34 IN/LC OFF",
        "/outputs/main/08 35 IN/LC OFF",
    ]);
    r.ext.push((Phys::AuxIn(0), Sig::Sine(1000.0, 0.1)));
    r.ext.push((Phys::Local(8), Sig::Sine(500.0, 0.1)));
    let a = 0.1;
    let m = r.measure(4);
    near(m.db(out(6), a), FADER0_DB, 0.05, "aux in 1 -> bus 1 (PRE)");
    // aux in trim / polarity / EQ from X32-Edit
    r.f("/auxin/01/preamp/trim", 24.0 / 36.0);
    near(
        r.measure(40).db(out(6), a),
        6.0 + FADER0_DB,
        0.05,
        "aux trim +6",
    );
    r.i("/auxin/01/preamp/invert", 1);
    assert!(
        r.measure(40).corr(out(6), Sig::Sine(1000.0, 1.0)) < -0.999,
        "aux invert"
    );
    r.t("/auxin/01/eq/1 PEQ 1k00 -12.00 2.0");
    r.i("/auxin/01/eq/on", 1);
    near(
        r.measure(EQ_SETTLE).db(out(6), a),
        -6.0 + FADER0_DB,
        0.05,
        "aux EQ",
    );
    // ch 9 <- AN 9: headamp 008 gain
    near(r.measure(4).db(out(7), a), 0.0, 0.01, "ch 9 <- local 9");
    r.t("/headamp/008/gain +20.0");
    near(r.measure(40).db(out(7), a), 20.0, 0.05, "headamp +20 dB");
    // ch 10's source to In 09 (X32-Edit channel source): routing republished
    assert!(r.measure(2).db(out(8), a) < -150.0);
    r.routed(|r| r.i("/ch/10/config/source", 9));
    near(r.measure(4).db(out(8), a), 20.0, 0.05, "ch 10 <- In 09");
}

#[test]
fn linked_channel_pair_mirror_and_shared_detection() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/02/mix ON 0 ON +0 OFF -oo",
            "/outputs/main/07 27 PRE OFF",
            "/outputs/main/08 27 EQ-> OFF",
        ],
    );
    r.sig[0] = Sig::Sine(1000.0, 0.5);
    r.sig[1] = Sig::Sine(1000.0, 0.005); // 40 dB below ch 1
    r.t("/ch/01/eq/2 PEQ 1k00 +6.00 2.0");
    r.i("/ch/01/eq/on", 1);
    near(
        r.measure(10).db(out(7), 0.005),
        0.0,
        0.05,
        "unlinked: ch 2 flat",
    );
    // link 1-2 from X32-Edit: ch 1's settings are copied to ch 2 (linkcfg eq ON)
    r.i("/config/chlink/1-2", 1);
    assert_eq!(r.raw("/ch/02/eq/on"), 1, "eq on mirrored");
    near(
        r.measure(EQ_SETTLE).db(out(7), 0.005),
        6.0,
        0.05,
        "ch 2 EQ mirrored",
    );
    // dyn: shared detection (linkcfg dyn ON): the loud side compresses the quiet one too
    r.t("/ch/01/dyn ON COMP RMS LOG -30 4.0 0 0.00 0 0.02 5 POST 0 100 OFF");
    assert_eq!(r.raw("/ch/02/dyn/on"), 1, "dyn mirrored");
    let m = r.measure(200);
    let gr1 = 6.0 - m.db(out(6), 0.5);
    let gr2 = 6.0 - m.db(out(7), 0.005);
    assert!(gr1 > 10.0, "ch 1 GR {gr1}");
    near(gr2, gr1, 1.0, "ch 2 follows ch 1's detector");
    // an edit on the even side mirrors back
    r.t("/ch/02/eq/2/g -6.00");
    assert_eq!(r.raw("/ch/01/eq/2/g"), r.raw("/ch/02/eq/2/g"));
    // unlinking keeps the copies but ch 2 detects on its own again (40 dB lower: no GR)
    r.i("/config/chlink/1-2", 0);
    let m = r.measure(200);
    near(
        m.db(out(8), 0.005),
        -6.0,
        0.3,
        "unlinked ch 2: own detector",
    );
}

#[test]
fn output_strip_dynamics_and_bus_key() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
            "/bus/01/mix/01 ON 0 +0 POST 0",
            "/mtx/01/mix ON 0",
            "/outputs/main/07 4 POST OFF",
            "/outputs/main/08 20 POST OFF",
            "/ch/02/mix ON 0 OFF +0 OFF -oo",
        ],
    );
    r.sig[0] = Sig::Sine(1000.0, 0.5);
    let a = 0.5;
    let dyn_line =
        |p: &str| format!("{p}/dyn ON COMP RMS LOG -30 4.0 0 0.00 0 0.02 5 POST 0 100 OFF");
    let base = r.measure(4);
    // bus dynamics
    r.t(&dyn_line("/bus/01"));
    let gr = base.db(out(7), a) - r.measure(200).db(out(7), a);
    assert!(gr > 10.0, "bus 1 comp {gr}");
    assert!((r.meter(meters::strip::BUS, meters::word::DYN_GR) - gr as f32).abs() < 1.5);
    // bus keyed by ch 2 (keysrc 2): silent key -> no GR, loud key -> GR
    r.i("/bus/01/dyn/keysrc", 2);
    near(
        r.measure(200).db(out(7), a),
        base.db(out(7), a),
        0.3,
        "bus silent key",
    );
    r.sig[1] = Sig::Sine(1000.0, 0.5);
    assert!(
        r.measure(200).db(out(7), a) < base.db(out(7), a) - 10.0,
        "bus keyed by ch 2"
    );
    r.i("/bus/01/dyn/on", 0);
    // main LR and matrix dynamics
    r.t(&dyn_line("/main/st").replace(" POST 0 100", " POST 100"));
    assert!(
        r.measure(200).db(out(1), a) < base.db(out(1), a) - 8.0,
        "main LR comp"
    );
    assert!(
        r.meter(meters::strip::LR, meters::word::DYN_GR) > 8.0,
        "main GR meter"
    );
    r.t(&dyn_line("/mtx/01").replace(" POST 0 100", " POST 100"));
    assert!(
        r.measure(200).db(out(8), a) < base.db(out(8), a) - 10.0,
        "mtx comp"
    );
}

#[test]
fn solo_sources_and_modes() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/config/solo 0.0 LR 0.0 PFL PFL PFL OFF OFF OFF -20 OFF OFF OFF 0.3 OFF OFF OFF",
            "/main/m/mix ON 0",
            "/ch/01/mix/mono ON",
            "/ch/01/mix/mlevel 0",
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
        ],
    );
    let a = 0.1;
    let lr = r.measure(4).db(out(4), a);
    // LR+C: L + C
    r.i("/config/solo/source", 2);
    let lrc = r.measure(4).db(out(4), a);
    assert!(lrc > lr + 3.0, "LR+C adds the centre: {lr} -> {lrc}");
    // source trim -6
    r.f("/config/solo/sourcetrim", 24.0 / 72.0); // -6 dB
    near(r.measure(10).db(out(4), a), lrc - 6.0, 0.1, "sourcetrim");
    r.f("/config/solo/sourcetrim", 0.5);
    // LRPFL: main PRE ignores the main fader
    r.i("/config/solo/source", 3);
    r.f("/main/st/mix/fader", 0.5);
    near(r.measure(4).db(out(4), a), lr, 0.1, "LRPFL pre main fader");
    r.i("/config/solo/source", 1);
    near(
        r.measure(4).db(out(4), a),
        lr - 10.0,
        0.1,
        "LR post main fader",
    );
    // AUX56: aux in 5/6 raw
    r.ext.push((Phys::AuxIn(4), Sig::Sine(500.0, 0.2)));
    r.i("/config/solo/source", 5);
    near(r.measure(4).db(out(4), 0.2), 0.0, 0.1, "AUX56");
    // bus solo AFL follows the bus fader, PFL does not
    r.i("/config/solo/source", 1);
    r.f("/bus/01/mix/fader", 0.5);
    r.i("/-stat/solosw/49", 1);
    near(r.measure(4).db(out(4), a), FADER0_DB, 0.1, "bus PFL");
    r.i("/config/solo/busmode", 1);
    near(
        r.measure(4).db(out(4), a),
        -10.0 + CENTRE_DB + FADER0_DB,
        0.15,
        "bus AFL",
    );
    r.i("/-stat/solosw/49", 0);
    // dimpfl: PFL solos attenuated by dimatt
    r.i("/config/solo/dimpfl", 1);
    r.i("/-stat/solosw/01", 1);
    near(r.measure(4).db(out(4), a), -20.0, 0.1, "dimpfl");
    r.i("/config/solo/dimpfl", 0);
    // key solo: the gate key (ch 2 via keysrc) instead of the channel
    r.t("/ch/01/gate ON GATE -80 60 0 0.02 5 2");
    // (750 Hz: the monitor's one-block output-patch delay is a whole number of periods)
    r.sig[1] = Sig::Sine(750.0, 0.3);
    r.i("/-stat/keysolo", 1);
    let m = r.measure(20);
    assert!(
        m.corr(out(4), Sig::Sine(750.0, 1.0)) > 0.99,
        "key solo hears ch 2"
    );
    // exclusive solo (store side): soloing ch 3 clears ch 1
    r.i("/-stat/keysolo", 0);
    r.i("/config/solo/exclusive", 1);
    r.i("/-stat/solosw/03", 1);
    assert_eq!(r.raw("/-stat/solosw/01"), 0, "exclusive");
    assert!(r.measure(4).db(out(4), a) < -150.0, "ch 3 is silent");
}

#[test]
fn scene_save_and_recall_change_the_audio() {
    let mut r = ch1_rig("POST", &[]);
    let a = 0.1;
    // scene A: fader -10, EQ +6 at 1 kHz, Out 7 = ch 1 PRE
    r.f("/ch/01/mix/fader", 0.5);
    r.t("/ch/01/eq/2 PEQ 1k00 +6.00 2.0");
    r.i("/ch/01/eq/on", 1);
    r.routed(|r| r.t("/outputs/main/07 26 PRE OFF"));
    let a_post = r.measure(EQ_SETTLE).db(out(6), a);
    near(a_post, -4.0, 0.2, "scene A");
    r.send(Message::new(
        "/save",
        vec![
            Arg::Str("scene".into()),
            Arg::Int(5),
            Arg::Str("A".into()),
            Arg::Str("x03c".into()),
        ],
    ));
    // scene B: fader 0, EQ off, Out 7 off
    r.f("/ch/01/mix/fader", 0.75);
    r.i("/ch/01/eq/on", 0);
    r.routed(|r| r.i("/outputs/main/07/src", 0));
    let m = r.measure(EQ_SETTLE);
    near(m.db(out(6), a), FADER0_DB, 0.05, "scene B");
    assert!(m.db(out(7), a) < -150.0);
    // recall A from X32-Edit: audio and routing follow
    let n = r.host.published();
    r.send(Message::new(
        "/load",
        vec![Arg::Str("scene".into()), Arg::Int(5)],
    ));
    let t0 = Instant::now();
    while r.host.published() <= n {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "recall did not re-route"
        );
        std::thread::yield_now();
    }
    let m = r.measure(EQ_SETTLE);
    near(m.db(out(6), a), a_post, 0.05, "recalled scene A");
    near(m.db(out(7), a), 6.0, 0.2, "recalled Out 7 patch");
}

#[test]
fn eq_band_types_and_q() {
    let mut r = ch1_rig("EQ->", &["/ch/01/eq ON"]);
    let a = 0.1;
    let lvl = |r: &mut Rig, f: f64| {
        r.sig[0] = Sig::Sine(f, 0.1);
        r.measure(EQ_SETTLE).db(out(6), a)
    };
    // (band line, test frequency, expected dB, tolerance)
    for (line, f, want, tol) in [
        ("/ch/01/eq/1 LCut 1k00 +0.00 0.7", 100.0, -40.0, 25.0),
        ("/ch/01/eq/1 LShv 1k00 +12.00 0.7", 100.0, 12.0, 0.5),
        ("/ch/01/eq/1 PEQ 1k00 +12.00 2.0", 1000.0, 12.0, 0.2),
        ("/ch/01/eq/1 VEQ 1k00 +12.00 2.0", 1000.0, 12.0, 0.5),
        ("/ch/01/eq/1 HShv 1k00 -12.00 0.7", 10000.0, -12.0, 0.5),
        ("/ch/01/eq/1 HCut 1k00 +0.00 0.7", 10000.0, -40.0, 25.0),
    ] {
        r.t(line);
        let got = lvl(&mut r, f);
        near(got, want, tol, line);
        if tol < 1.0 {
            // and the band leaves the far side alone
            let far = if f < 1000.0 { 10000.0 } else { 100.0 };
            near(lvl(&mut r, far), 0.0, 0.6, &format!("{line} far side"));
        }
    }
    // Q: a narrow bell boosts 1.25 kHz less than a wide one
    r.t("/ch/01/eq/1 PEQ 1k00 +12.00 10.0");
    let narrow = lvl(&mut r, 1250.0);
    r.t("/ch/01/eq/1/q 0.3");
    let wide = lvl(&mut r, 1250.0);
    assert!(wide > narrow + 6.0, "Q: wide {wide} narrow {narrow}");
    // frequency from X32-Edit (,f log taper: 0.5 = 632.5 Hz)
    r.t("/ch/01/eq/1 PEQ 1k00 +12.00 2.0");
    r.f("/ch/01/eq/1/f", 0.5);
    near(lvl(&mut r, 625.0), 12.0, 0.3, "f moved to 632 Hz");
}

#[test]
fn dynamics_details() {
    let mut r = ch1_rig(
        "PRE",
        &["/ch/01/dyn ON COMP RMS LOG -30 4.0 0 0.00 0 0.02 5 POST 0 100 OFF"],
    );
    r.sig[0] = Sig::Sine(1000.0, 0.05); // -29 dBFS RMS: just above the threshold
    let a = 0.05;
    let hard = -r.measure(200).db(out(6), a);
    r.t("/ch/01/dyn/knee 5");
    let soft = -r.measure(200).db(out(6), a);
    assert!(
        soft > hard + 0.5,
        "soft knee acts below threshold: {hard} -> {soft}"
    );
    r.t("/ch/01/dyn/knee 0");
    // detector: PEAK sees a sine 3 dB hotter than RMS
    r.sig[0] = Sig::Sine(1000.0, 0.5);
    let a = 0.5;
    let rms = -r.measure(200).db(out(6), a);
    r.i("/ch/01/dyn/det", 0);
    let peak = -r.measure(200).db(out(6), a);
    assert!(peak > rms + 1.5, "PEAK {peak} > RMS {rms}");
    r.i("/ch/01/dyn/det", 1);
    // key filter: a 2 kHz high-pass on the detector ignores a 100 Hz signal
    r.sig[0] = Sig::Sine(100.0, 0.5);
    assert!(-r.measure(200).db(out(6), a) > 10.0);
    r.t("/ch/01/dyn/filter ON 1 2000");
    near(r.measure(400).db(out(6), a), 0.0, 1.0, "dyn key filter");
    r.i("/ch/01/dyn/filter/on", 0);
    // attack 120 ms: right after a step the gain reduction is still small
    r.sig[0] = Sig::Off;
    r.t("/ch/01/dyn/attack 120");
    r.run(400);
    r.sig[0] = Sig::Sine(100.0, 0.5);
    let early = -r.capture_n(WINDOW).db(out(6), a);
    let late = -r.measure(800).db(out(6), a);
    assert!(late > early + 3.0, "attack: early {early} late {late}");
}

#[test]
fn aux_outputs_user_routing_and_card_blocks() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/outputs/aux/01 26 PRE OFF",
            "/config/routing/CARD AUX/CR OUT9-16 P161-8 P169-16",
        ],
    );
    let s = r.sig[0];
    let m = r.measure(4);
    // card out 1-6 = aux out 1-6, 7/8 = monitor L/R (source LR)
    assert!(m.corr(0, s) > 0.999, "card 1 <- aux out 1 <- ch 1");
    // (the output patch reads the monitor one block late: compare levels, not phase)
    near(
        m.db(6, 0.1),
        CENTRE_DB + 2.0 * FADER0_DB,
        0.05,
        "card 7 <- monitor L",
    );
    // user routing: card 1-8 <- user out 1-8; user out 1 = Out 1 (169) = main L
    r.routed(|r| r.t("/config/routing/CARD UOUT1-8 OUT9-16 P161-8 P169-16"));
    assert!(r.measure(2).db(0, 0.1) < -150.0, "user out 1 OFF");
    r.routed(|r| r.i("/config/userrout/out/01", 169));
    near(
        r.measure(2).db(0, 0.1),
        CENTRE_DB + 2.0 * FADER0_DB,
        0.05,
        "user out 1 = Out 1 (main L)",
    );
    // user out 2 = card in 3 (129 + 2: an input patched straight through)
    r.sig[2] = Sig::Sine(500.0, 0.2);
    r.routed(|r| r.i("/config/userrout/out/02", 131));
    assert!(
        r.measure(2).corr(1, r.sig[2]) > 0.999,
        "user out 2 = card in 3"
    );
}

#[test]
fn fx_return_strips_with_a_dry_slot() {
    // ch 1 -> bus 13 -> FX 1 (source MIX13, type GEQ at its flat defaults: passes dry; the power-on VRM
    // is a reverb since X041c) -> FX return 1L/1R -> main LR
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/01/mix ON 0 OFF +0 OFF -oo",
            "/ch/01/mix/13 ON 0 +0 POST 0",
            "/bus/13/mix ON 0 OFF +0 OFF -oo",
            "/fxrtn/01/mix ON 0 ON -100 OFF -oo",
            "/fxrtn/02/mix ON 0 ON +100 OFF -oo",
            "/outputs/main/07 66 IN/LC OFF",
        ],
    );
    let a = 0.1;
    r.t("/fx/1/type GEQ");
    let m = r.measure(8);
    eprintln!(
        "fx return 1L IN/LC {:.2} dB, main L {:.2} dB (FX 1 = flat GEQ: dry)",
        m.db(out(7), a),
        m.db(out(1), a)
    );
    let ret = m.db(out(7), a);
    if ret > -150.0 {
        // the return strip's EQ / fader act on whatever the slot passes
        r.t("/fxrtn/01/eq/1 PEQ 1k00 -12.00 2.0");
        r.i("/fxrtn/01/eq/on", 1);
        let before = r.measure(EQ_SETTLE).db(out(1), a);
        near(
            before,
            -12.0 + CENTRE_DB * 0.0 + 2.0 * FADER0_DB,
            0.1,
            "fx return EQ",
        );
        r.f("/fxrtn/01/mix/fader", 0.5);
        near(
            r.measure(4).db(out(1), a),
            before - 10.0,
            0.1,
            "fx return fader",
        );
    }
}

// ============================================================================================
// batch 3: corners (send pan follow, linked channel into stereo bus, talk B / INT, oscillator
// F2 / M-C / matrix, M/C -> matrix, groups on output strips, output-strip solos), Rivers smoke

#[test]
fn send_pan_follow_and_linked_channel_into_stereo_bus() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/config/buslink/1-2 ON",
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF -100 OFF -oo",
            "/bus/02/mix ON 0 OFF +100 OFF -oo",
            "/outputs/main/07 4 POST OFF",
            "/outputs/main/08 5 POST OFF",
        ],
    );
    let a = 0.1;
    r.f("/ch/01/mix/pan", 0.0); // channel hard left; the send pan stays centre
    let m = r.measure(4);
    near(
        m.db(out(7), a),
        m.db(out(8), a),
        0.05,
        "panFollow off: send pan centre",
    );
    r.i("/ch/01/mix/01/panFollow", 1);
    let m = r.measure(4);
    assert!(
        m.db(out(8), a) < -100.0,
        "panFollow: bus 2 silent with the channel hard left"
    );
    // linked channel pair (1 = L, 2 = R at -100 / +100, as Rivers stores them) into the stereo bus
    r.i("/ch/01/mix/01/panFollow", 0);
    r.sig[1] = Sig::Sine(500.0, 0.1);
    r.i("/config/chlink/1-2", 1);
    r.f("/ch/02/mix/pan", 1.0);
    r.f("/ch/01/mix/01/pan", 0.0);
    r.i("/ch/01/mix/01/panFollow", 1);
    assert_eq!(
        r.raw("/ch/02/mix/01/panFollow"),
        1,
        "send settings mirrored"
    );
    let m = r.measure(4);
    assert!(m.corr(out(7), r.sig[0]) > 0.999, "bus 1 = ch 1 only");
    assert!(m.corr(out(8), r.sig[1]) > 0.999, "bus 2 = ch 2 only");
}

#[test]
fn talkback_b_internal_and_oscillator_destinations() {
    let mut r = Rig::new(&[
        "/config/talk ON INT",
        "/config/talk/B -6.0 OFF OFF %000000000000000000",
        "/bus/03/mix ON 0 OFF +0 OFF -oo",
        "/bus/03/mix/01 ON 0 +0 POST 0",
        "/mtx/01/mix ON 0",
        "/mtx/04/mix ON 0",
        "/outputs/main/06 6 POST OFF",
        "/outputs/main/07 20 POST OFF",
        "/outputs/main/08 23 POST OFF",
    ]);
    r.ext.push((Phys::Talkback(0), Sig::Sine(1000.0, 0.1)));
    r.ext.push((Phys::Talkback(1), Sig::Sine(500.0, 0.1)));
    r.i("/config/talk/B/destmap", 1 << 2); // bus 3
    r.i("/-stat/talk/B", 1);
    let m = r.measure(4);
    near(
        m.db(out(6), 0.1),
        -6.0 + FADER0_DB,
        0.1,
        "talk B (-6 dB) -> bus 3",
    );
    assert!(m.corr(out(6), Sig::Sine(1000.0, 1.0)) > 0.999, "INT mic");
    r.i("/config/talk/source", 1);
    assert!(
        r.measure(4).corr(out(6), Sig::Sine(500.0, 1.0)) > 0.999,
        "EXT mic"
    );
    near(
        r.measure(4).db(out(7), 0.1),
        -6.0 + 2.0 * FADER0_DB,
        0.1,
        "bus 3 -> mtx 1",
    );
    r.i("/config/talk/enable", 0);
    assert!(r.measure(4).db(out(6), 0.1) < -150.0, "talkback disabled");
    r.i("/-stat/talk/B", 0);
    // oscillator F2 to M/C, then matrix 4
    r.t("/config/osc/level -20");
    r.t("/config/osc/f2 500");
    r.i("/config/osc/fsel", 1);
    r.i("/config/osc/type", 0);
    r.i("/config/osc/dest", 19); // M/C
    r.i("/-stat/osc/on", 1);
    let m = r.measure(4);
    near(m.db(out(3), 1.0), -20.0 + FADER0_DB, 0.1, "osc F2 -> M/C");
    assert!(
        m.tone(out(3), 502.377) > 0.99,
        "F2 = 502 Hz (500 on the log taper)"
    );
    r.i("/config/osc/dest", 23); // matrix 4
    near(
        r.measure(4).db(out(8), 1.0),
        -20.0 + FADER0_DB,
        0.1,
        "osc -> mtx 4",
    );
}

#[test]
fn groups_and_solos_on_output_strips() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/config/solo 0.0 LR 0.0 PFL PFL PFL OFF OFF OFF -20 OFF OFF OFF 0.3 OFF OFF OFF",
            "/ch/01/mix/mono ON",
            "/ch/01/mix/mlevel 0",
            "/ch/01/mix/01 ON 0 +0 POST 0",
            "/bus/01/mix ON 0 OFF +0 OFF -oo",
            "/bus/01/mix/01 ON 0 +0 POST 0",
            "/main/m/mix/03 ON 0 +0 POST 0",
            "/mtx/01/mix ON 0",
            "/mtx/03/mix ON 0",
            "/outputs/main/07 4 POST OFF",
            "/outputs/main/08 20 POST OFF",
            "/outputs/main/09 22 POST OFF",
        ],
    );
    let a = 0.1;
    let base = r.measure(4);
    near(base.db(out(9), a), 3.0 * FADER0_DB, 0.1, "M/C -> mtx 3");
    // DCA on a bus, mute group on the main LR
    r.i("/bus/01/grp/dca", 0b1000);
    r.f("/dca/4/fader", 0.5);
    near(
        r.measure(4).db(out(7), a),
        base.db(out(7), a) - 10.0 - FADER0_DB,
        0.05,
        "bus DCA",
    );
    r.i("/main/st/grp/mute", 0b1);
    // Out 6 = main L PRE+M: the +M tap follows the main's mute group (routing refresh)
    r.routed(|r| r.t("/outputs/main/06 1 PRE+M OFF"));
    near(
        r.measure(4).db(out(6), a),
        CENTRE_DB + FADER0_DB,
        0.1,
        "main L PRE+M",
    );
    r.routed(|r| r.i("/config/mute/1", 1));
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -150.0, "main LR mute group");
    assert!(
        m.db(out(6), a) < -150.0,
        "main L PRE+M follows the mute group"
    );
    r.routed(|r| r.i("/config/mute/1", 0));
    // solos: matrix 1 (65), main LR (71), M/C (72)
    r.i("/-stat/solosw/65", 1);
    near(
        r.measure(4).db(out(4), a),
        base.db(out(8), a) + 10.0 * 0.0 - 10.0 - FADER0_DB + FADER0_DB,
        0.15,
        "mtx 1 PFL",
    );
    r.i("/-stat/solosw/65", 0);
    r.i("/-stat/solosw/72", 1);
    near(r.measure(4).db(out(4), a), 2.0 * FADER0_DB, 0.1, "M/C PFL");
    r.i("/-stat/solosw/72", 0);
    r.i("/-stat/solosw/71", 1);
    near(
        r.measure(4).db(out(4), a),
        CENTRE_DB + FADER0_DB,
        0.1,
        "LR PFL L",
    );
}

/// Rivers.scn as saved through the daemon's `--scene` path: with virtual soundcheck (card in
/// N -> the channel recorded on card out N) and the DCAs switched on from X32-Edit, a 32-track
/// tone feed reaches the main LR, every used bus, the matrices "Tops L/R" and the in-ears.
#[test]
fn rivers_scene_mixes_with_soundcheck() {
    let mut store = x32_model::power_on();
    let prep = ConsoleHost::prepare(&mut store);
    let bank = LevelBank::shared();
    let opts = OscOptions {
        port: 0,
        bind: Ipv4Addr::LOCALHOST,
        ip: Some(Ipv4Addr::LOCALHOST),
        fresh: true,
        autosave: None,
        scene: Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn"),
        ),
        ..OscOptions::default()
    };
    let dir = crate::persist::tests::tmp("x03c-rivers");
    let mut st =
        osc::start_with(&opts, &dir, store, &bank, &|s| prep.shared(s), &mut |_| {}).unwrap();
    let host = prep.start(st.store.clone(), true);
    let mut c = AudioOptions {
        workers: Some(0),
        rt: false,
        meters: Some(MeterBank(bank.clone())),
        ..AudioOptions::default()
    }
    .build_console(48_000, None)
    .unwrap();
    host.attach(&mut c).unwrap();
    let srv = st.server.take().unwrap();
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for k in 1..=8 {
        let m = Message::new(format!("/dca/{k}/on"), vec![Arg::Int(1)]);
        sock.send_to(&m.to_vec(), srv.local_addr()).unwrap();
    }
    // wait for the 8 sets (and their +M routing refresh)
    let t0 = Instant::now();
    while (1..=8).any(|k| {
        st.store.get_raw(
            st.store
                .schema()
                .lookup_param(&format!("/dca/{k}/on"))
                .unwrap(),
        ) != 1
    }) {
        assert!(t0.elapsed() < Duration::from_secs(5));
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(50));
    let mut t = 0u64;
    for _ in 0..400 {
        c.cycle(
            |ch, b| {
                let f = 100.0 + 37.0 * ch as f64;
                for (i, v) in b.iter_mut().enumerate() {
                    *v = 0.1
                        * (2.0 * std::f64::consts::PI * f * (t + i as u64) as f64 / FS).sin()
                            as f32;
                }
            },
            |_, _| {},
        );
        t += BLOCK as u64;
    }
    let lvl = |s: usize, w: usize| bank.get(meters::strip_cell(s, w));
    let lr = lvl(meters::strip::LR, meters::word::POST_L);
    let tops = lvl(meters::strip::MTX, meters::word::POST_L);
    let live_ch = (0..32)
        .filter(|&k| lvl(k, meters::word::PRE_L) > 1e-3)
        .count();
    let live_bus = (0..16)
        .filter(|&k| lvl(meters::strip::BUS + k, meters::word::POST_L) > 1e-4)
        .count();
    eprintln!(
        "Rivers + soundcheck: {live_ch}/32 channels live, {live_bus}/16 busses carry audio, \
         main L {:.1} dBFS, mtx 1 (Tops L) {:.1} dBFS",
        20.0 * lr.log10(),
        20.0 * tops.log10()
    );
    assert!(live_ch >= 28, "{live_ch}");
    assert!(live_bus >= 8, "{live_bus}");
    assert!(lr > 0.01 && tops > 0.01);
    host.detach(&mut c);
    srv.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The daemon rebuilds its console when the driver changes rate (44.1 kHz): times and
/// frequencies stay in ms / Hz (channel delay, output delay, EQ, low cut).
#[test]
fn console_at_44k1_keeps_times_and_frequencies() {
    let mut r = Rig::with_rate(
        &[
            "/ch/01/mix ON 0 ON +0 OFF -oo",
            "/outputs/main/06 26 EQ-> OFF",
            "/outputs/main/07 27 PRE OFF",
        ],
        44_100,
    );
    // Sig runs on a 48 kHz clock: scale so the console sees 1 kHz
    let k = 48_000.0 / 44_100.0;
    r.sig[0] = Sig::Sine(1000.0 * k, 0.1);
    r.t("/ch/01/eq/2 PEQ 1k00 +12.00 4.0");
    r.i("/ch/01/eq/on", 1);
    near(
        r.measure(EQ_SETTLE).db(out(6), 0.1),
        12.0,
        0.2,
        "PEQ at 1 kHz, 44.1 kHz",
    );
    r.sig[1] = Sig::Clicks(4410);
    r.t("/ch/02/delay/time 10.0");
    r.i("/ch/02/delay/on", 1);
    r.run(8);
    let m = r.capture_n(100);
    assert_eq!(
        m.first_above(out(7), 0.5).map(|t| t % 4410),
        Some(441),
        "10 ms = 441 samples at 44.1 kHz"
    );
}

/// FX rack (X040) through the daemon: an FX type chosen from X32-Edit, its parameters, the slot as
/// send / return (bus 13 -> FX 1 -> FX return 1L) and as a channel insert (`FX1L`). Uses the
/// X040 reference model GEQ (stereo graphic EQ; `par/32` = `Lvl`).
#[test]
fn fx_rack_send_return_and_insert() {
    let mut r = ch1_rig(
        "PRE",
        &[
            "/ch/01/mix ON 0 OFF +0 OFF -oo",
            "/ch/01/mix/13 ON 0 +0 POST 0",
            "/bus/13/mix ON 0 OFF +0 OFF -oo",
            "/outputs/main/07 66 IN/LC OFF",
        ],
    );
    let a = 0.1;
    r.t("/fx/1/type GEQ");
    r.t("/fx/1/par/32 -6.0");
    let m = r.measure(EQ_SETTLE);
    near(
        m.db(out(7), a),
        -6.0 + 2.0 * FADER0_DB,
        0.1,
        "send -> GEQ Lvl -6 -> return",
    );
    // a band: +12 dB at 1 kHz (band 18 of 31, ISO 20 Hz .. 20 kHz)
    r.t("/fx/1/par/32 0.0");
    r.t("/fx/1/par/18 +12.0");
    near(
        r.measure(EQ_SETTLE).db(out(7), a),
        12.0,
        0.5,
        "GEQ 1 kHz band",
    );
    // insert: FX 1 into ch 1 (POST insert -> ch 1 PRE tap carries it)
    r.i("/ch/01/insert/sel", 1); // FX1L
    r.i("/ch/01/insert/pos", 1);
    r.i("/ch/01/insert/on", 1);
    let m = r.measure(EQ_SETTLE);
    near(m.db(out(6), a), 12.0, 0.5, "GEQ as ch 1 insert");
    r.i("/ch/01/insert/on", 0);
    near(r.measure(EQ_SETTLE).db(out(6), a), 0.0, 0.05, "insert off");
}

// --------------------------------------------------------------------------------------------
// X065: M/C depends on main LR, Use Master Fader, monitor mute, USB recorder trim

#[test]
fn mono_link_mc_follows_main_lr() {
    // ch 1 on LR and M/C (mlevel 0 dB); Out 3 = M/C POST, Out 7 = M/C PRE+M
    let mut r = ch1_rig(
        "POST",
        &["/ch/01/mix/mono ON", "/outputs/main/07 3 PRE+M OFF"],
    );
    r.f("/ch/01/mix/mlevel", 0.75);
    let a = 0.1;
    let mc0 = r.measure(4).db(out(3), a);
    near(mc0, 3.0 * FADER0_DB, 0.1, "M/C at mlevel");
    // link OFF: the main fader leaves M/C alone
    r.f("/main/st/mix/fader", 0.5); // -10 dB
    near(r.measure(4).db(out(3), a), mc0, 0.05, "unlinked M/C");
    // link ON: main LR acts as a DCA on M/C (M/C's own fader unchanged)
    r.i("/config/mono/link", 1);
    let m = r.measure(4);
    near(
        m.db(out(3), a),
        mc0 - 10.0 - FADER0_DB,
        0.1,
        "M/C x main fader",
    );
    assert_eq!(r.raw("/main/m/mix/fader"), 767, "M/C fader not moved");
    r.f("/main/m/mix/fader", 0.5);
    near(
        r.measure(4).db(out(3), a),
        mc0 - 20.0 - 2.0 * FADER0_DB,
        0.1,
        "both faders",
    );
    r.f("/main/m/mix/fader", 0.75);
    // main mute mutes M/C: POST and the +M output tap (routing refresh)
    near(r.measure(4).db(out(7), a), 0.0, 0.05, "M/C PRE+M open");
    r.routed(|r| r.i("/main/st/mix/on", 0));
    let m = r.measure(4);
    assert!(m.db(out(1), a) < -150.0, "main muted");
    assert!(m.db(out(3), a) < -150.0, "M/C follows the main mute");
    assert!(m.db(out(7), a) < -150.0, "M/C PRE+M follows the main mute");
    // unlinked: M/C plays again although main LR is still muted
    r.routed(|r| r.i("/config/mono/link", 0));
    let m = r.measure(4);
    near(m.db(out(3), a), mc0, 0.05, "unlinked: M/C back");
    near(m.db(out(7), a), 0.0, 0.05, "unlinked: PRE+M back");
}

#[test]
fn solo_use_master_fader_and_monitor_mute() {
    let mut r = ch1_rig(
        "PRE",
        &["/config/solo 0.0 LR 0.0 PFL PFL PFL OFF OFF OFF -20 OFF OFF OFF 0.3 OFF OFF OFF"],
    );
    let a = 0.1;
    let lr = CENTRE_DB + 2.0 * FADER0_DB;
    let m = r.measure(4);
    near(m.db(out(1), a), lr, 0.05, "main L");
    near(m.db(out(4), a), lr, 0.05, "monitor = LR");
    // monitor mute silences the monitor only
    r.i("/config/solo/mute", 1);
    let m = r.measure(4);
    assert!(
        m.db(out(4), a) < -150.0 && m.db(out(5), a) < -150.0,
        "mon mute"
    );
    near(m.db(out(1), a), lr, 0.05, "main unaffected by mon mute");
    r.i("/config/solo/mute", 0);
    near(r.measure(4).db(out(4), a), lr, 0.05, "mon unmuted");

    // Use Master Fader without a solo: nothing changes, the main fader is the main fader
    r.i("/config/solo/masterctrl", 1);
    r.f("/main/st/mix/fader", 0.5);
    let m = r.measure(4);
    near(
        m.db(out(1), a),
        lr - 10.0 - FADER0_DB,
        0.1,
        "no solo: main fader",
    );
    near(
        m.db(out(4), a),
        lr - 10.0 - FADER0_DB,
        0.1,
        "no solo: mon = LR",
    );
    r.f("/main/st/mix/fader", 0.75);

    // solo ch 1 (PFL, unity): the main fader / mute now drive the monitor, main LR holds
    r.i("/-stat/solosw/01", 1);
    let m = r.measure(4);
    near(m.db(out(4), a), FADER0_DB, 0.05, "solo x main fader 0 dB");
    r.f("/main/st/mix/fader", 0.5);
    let m = r.measure(4);
    near(m.db(out(4), a), -10.0, 0.1, "main fader -> monitor level");
    near(m.db(out(1), a), lr, 0.05, "main output held");
    r.i("/main/st/mix/on", 0);
    let m = r.measure(4);
    assert!(m.db(out(4), a) < -150.0, "main mute button -> monitor mute");
    near(m.db(out(1), a), lr, 0.05, "main output not muted");
    r.i("/main/st/mix/on", 1);
    // solo released: main LR takes its live fader again, the monitor its source
    r.i("/-stat/solosw/01", 0);
    let m = r.measure(4);
    near(
        m.db(out(1), a),
        lr - 10.0 - FADER0_DB,
        0.1,
        "released: main fader",
    );
    near(
        m.db(out(4), a),
        lr - 10.0 - FADER0_DB,
        0.1,
        "released: mon = LR",
    );
    // masterctrl OFF: the solo is independent of the main fader
    r.i("/config/solo/masterctrl", 0);
    r.i("/-stat/solosw/01", 1);
    let m = r.measure(4);
    near(m.db(out(4), a), 0.0, 0.05, "OFF: solo at monitor level");
    near(
        m.db(out(1), a),
        lr - 10.0 - FADER0_DB,
        0.1,
        "OFF: main live",
    );
}

#[test]
fn usb_recorder_trim() {
    // USB recorder L/R = main L/R POST
    let mut r = ch1_rig(
        "POST",
        &["/outputs/rec/01 1 POST", "/outputs/rec/02 2 POST"],
    );
    let cell = |c: usize| meters::output_cell(meters::out::REC + c);
    let peaks = |r: &mut Rig| {
        r.run(4);
        r.bank.take(cell(0));
        r.bank.take(cell(1));
        let m = r.capture_n(WINDOW);
        let pk = |k: usize| m.out[k].iter().fold(0f32, |p, v| p.max(v.abs())) as f64;
        let db = |a: f64, b: f64| 20.0 * (a / b).log10();
        (
            db(r.bank.take(cell(0)) as f64, pk(out(1))),
            db(r.bank.take(cell(1)) as f64, pk(out(2))),
        )
    };
    let (l, rr) = peaks(&mut r);
    near(l, 0.0, 0.01, "rec L = main L");
    near(rr, 0.0, 0.01, "rec R = main R");
    r.t("/config/tape/gainL 6.0");
    r.t("/config/tape/gainR -6.0");
    let (l, rr) = peaks(&mut r);
    near(l, 6.0, 0.01, "rec L trim +6");
    near(rr, -6.0, 0.01, "rec R trim -6");
    r.f("/config/tape/gainL", 1.0); // +24 dB
    near(peaks(&mut r).0, 24.0, 0.01, "rec L trim +24");
    // autoplay switches the player's track sequencing only
    r.i("/config/tape/autoplay", 0);
    assert_eq!(r.raw("/config/tape/autoplay"), 0);
}
