//! X037 bus / main LR / M/C / matrix strip processing through the real blocks
//! ([`x32_blocks::assembly::ConsoleBlocks`]) and the store bindings (`console_map`): processing
//! order and taps per strip type (signal-flow.md 5 / 6), the insert slot hook on every output
//! strip, the 6-band EQ crossover types on main / matrix (band 1 / 6 silence band 2 / 5), linked
//! bus and matrix pairs (shared dynamics detection + parameter mirroring), bus dynamics keyed by
//! another bus, and a Rivers.scn recall with the bus / main / matrix processing active.

use std::sync::Arc;
use std::time::Duration;

use x32_blocks::assembly::link::LinkMirror;
use x32_blocks::assembly::{ConsoleBlocks, InsertRack};
use x32_blocks::dynamics::{static_gain_db, DynMode};
use x32_blocks::eq::{BandParams, BandType, Eq, EqKind};
use x32_engine::graph::Port;
use x32_engine::meters::{strip as mstrip, strip_cell, word, LevelBank};
use x32_engine::routing::addr::Phys;
use x32_engine::routing::RoutingControl;
use x32_engine::strip::{tap, StripAudio};
use x32_engine::topology::StripRef;
use x32_engine::{Console, ConsoleConfig, EngineConfig, ProcessCtx};
use x32_model::{ParamStore, Value};

const FS: f32 = 48_000.0;

fn cfg() -> ConsoleConfig {
    ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    }
}

fn db(x: f32) -> f32 {
    20.0 * x.abs().max(1e-12).log10()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn sine(f: f32, a: f32) -> impl Fn(usize, usize) -> f32 + Copy {
    move |_, i| a * (2.0 * std::f32::consts::PI * f * i as f32 / FS).sin()
}

/// Run `cycles` cycles, card in `k` = `f(k, sample index)`.
fn run(c: &mut Console, cycles: usize, f: impl Fn(usize, usize) -> f32) {
    for _ in 0..cycles {
        let base = c.engine().cycle() as usize * c.block();
        c.cycle(
            |ch, b| {
                for (i, x) in b.iter_mut().enumerate() {
                    *x = f(ch, base + i);
                }
            },
            |_, _| {},
        );
    }
}

/// Output index of tap `t` (`IN..=POST`), channel `ch`, of strip `s` (main LR is stereo).
fn tap_of(s: StripRef, t: u32, ch: u32) -> u32 {
    match s {
        StripRef::Main => tap::stereo(t, ch),
        _ => t,
    }
}

fn last(c: &Console, s: StripRef, t: u32) -> f32 {
    let n = c.topology().strip(s);
    *c.port(Port::node(n, tap_of(s, t, 0))).last().unwrap()
}

/// Capture `(strip, tap, channel)` over `cycles` cycles.
fn capture(
    c: &mut Console,
    cycles: usize,
    taps: &[(StripRef, u32, u32)],
    f: impl Fn(usize, usize) -> f32 + Copy,
) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); taps.len()];
    let t = c.topology().clone();
    for _ in 0..cycles {
        run(c, 1, f);
        for (k, &(s, tp, ch)) in taps.iter().enumerate() {
            out[k].extend_from_slice(c.port(Port::node(t.strip(s), tap_of(s, tp, ch))));
        }
    }
    out
}

/// The console's power-on state (`data/schema/x32-defaults.scn`).
fn defaults(st: &ParamStore) {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../data/schema/x32-defaults.scn"
    );
    for l in std::fs::read_to_string(p).unwrap().lines().skip(1) {
        if !l.trim().is_empty() {
            st.apply_line(l, 0).unwrap_or_else(|e| panic!("{l}: {e}"));
        }
    }
}

fn store_console_with(f: &mut ConsoleBlocks) -> (Console, Arc<ParamStore>, LinkMirror) {
    let mut st = ParamStore::new();
    defaults(&st);
    let mirror = LinkMirror::install(&mut st);
    let st = Arc::new(st);
    mirror.attach(&st);
    let mut c = Console::build(cfg(), f).unwrap();
    c.attach_store(&st).unwrap();
    (c, st, mirror)
}

fn store_console() -> (Console, Arc<ParamStore>, LinkMirror) {
    store_console_with(&mut ConsoleBlocks::new(48_000.0, 64))
}

fn line(st: &ParamStore, l: &str) {
    st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
}

fn fval(st: &ParamStore, path: &str) -> f32 {
    match st.get(st.schema().lookup_param(path).unwrap()) {
        Some(Value::Float(v)) => v,
        Some(Value::Enum(i)) => i as f32,
        Some(Value::Int(i)) => i as f32,
        v => panic!("{path}: {v:?}"),
    }
}

fn prefix(s: StripRef) -> String {
    x32_engine::params::console_map::strip_prefix(s)
}

/// ch 1 at 0 dB into bus 1 (POST send), LR, M/C; bus 1 at 0 dB into matrix 1 (POST); busses 1-16,
/// main LR, M/C and the matrices at 0 dB.
fn feed_everything(st: &ParamStore) {
    line(st, "/ch/01/mix ON 0.0 ON +0 ON 0.0");
    line(st, "/ch/01/mix/01 ON 0.0 +0 POST 0");
    line(st, "/bus/01/mix ON 0.0 OFF +0 OFF -oo");
    line(st, "/bus/01/mix/01 ON 0.0 +0 POST 0");
    line(st, "/main/st/mix ON 0.0 +0");
    line(st, "/main/m/mix ON 0.0");
    line(st, "/mtx/01/mix ON 0.0");
}

/// Compressor (per-field lines, so main / matrix without `keysrc` take the same calls): COMP,
/// RMS, LOG, `thr`, `ratio`, knee 0, fast, `pos`.
fn comp(st: &ParamStore, s: StripRef, thr: f32, ratio: f32, post: bool) {
    let p = prefix(s);
    let pos = if post { "POST" } else { "PRE" };
    for l in [
        "on ON".to_string(),
        "mode COMP".into(),
        "det RMS".into(),
        "env LOG".into(),
        format!("thr {thr:.1}"),
        format!("ratio {ratio:.1}"),
        "knee 0".into(),
        "mgain 0.00".into(),
        "attack 1".into(),
        "hold 0.02".into(),
        "release 30".into(),
        "mix 100".into(),
        format!("pos {pos}"),
    ] {
        line(st, &format!("{p}/dyn/{l}"));
    }
}

const OUTPUT_STRIPS: [StripRef; 4] = [
    StripRef::Bus(0),
    StripRef::Main,
    StripRef::Mc,
    StripRef::Mtx(0),
];

#[test]
fn order_and_taps_per_output_strip_type() {
    let (mut c, st, _m) = store_console();
    feed_everything(&st);
    for s in OUTPUT_STRIPS {
        let p = prefix(s);
        // EQ: low shelf +6 dB at 1 kHz (DC gain = the shelf gain), compressor -40 dB 4:1 POST
        line(&st, &format!("{p}/eq ON"));
        line(&st, &format!("{p}/eq/1 LShv 1k00 +6.00 2.0"));
        comp(&st, s, -40.0, 4.0, true);
        line(&st, &format!("{p}/mix/fader -6.0"));
    }
    let dc = |_: usize, _: usize| 0.5f32;
    let g = |lvl: f32| 10f32.powf(static_gain_db(DynMode::Comp, -40.0, 4.0, 0.0, lvl) / 20.0);
    let close = |a: f32, b: f32, what: &str| {
        assert!((db(a) - db(b)).abs() < 0.05, "{what}: {a} vs {b}");
    };
    for post in [true, false] {
        for s in OUTPUT_STRIPS {
            let pos = if post { "POST" } else { "PRE" };
            line(&st, &format!("{}/dyn/pos {pos}", prefix(s)));
        }
        run(&mut c, 800, dc);
        for s in OUTPUT_STRIPS {
            let eq = 10f32.powf(fval(&st, &format!("{}/eq/1/g", prefix(s))) / 20.0);
            let fader = 10f32.powf(fval(&st, &format!("{}/mix/fader", prefix(s))) / 20.0);
            let (i, pe, qe, pre, postt) = (
                last(&c, s, tap::IN),
                last(&c, s, tap::PRE_EQ),
                last(&c, s, tap::POST_EQ),
                last(&c, s, tap::PRE),
                last(&c, s, tap::POST),
            );
            let w = format!("{s:?} dyn {}", if post { "POST" } else { "PRE" });
            assert!(i.abs() > 1e-3, "{w}: no input {i}");
            if post {
                // Insert PRE (off) -> EQ -> Dyn POST -> fader
                close(pe, i, &format!("{w} <-EQ"));
                close(qe, eq * pe, &format!("{w} EQ->"));
                close(pre, qe * g(db(qe)), &format!("{w} PRE"));
                assert!(pre < 0.5 * qe, "{w}: compressing {pre} {qe}");
            } else {
                // Dyn PRE -> <-EQ (includes it [I]) -> EQ -> fader
                close(pe, i * g(db(i)), &format!("{w} <-EQ"));
                close(qe, eq * pe, &format!("{w} EQ->"));
                close(pre, qe, &format!("{w} PRE"));
            }
            close(postt, fader * pre, &format!("{w} POST"));
        }
    }
    // main LR is stereo: both channels carry the (centre-panned) signal through the same chain
    let n = c.topology().strip(StripRef::Main);
    let (l, r) = (
        *c.port(Port::node(n, tap::stereo(tap::PRE, 0)))
            .last()
            .unwrap(),
        *c.port(Port::node(n, tap::stereo(tap::PRE, 1)))
            .last()
            .unwrap(),
    );
    assert!((l - r).abs() < 1e-6 && l.abs() > 1e-3, "main L {l} R {r}");
}

/// Multiplies the insert by a gain (X040 stand-in); records the channel count it saw.
struct GainRack(f32, Arc<std::sync::atomic::AtomicUsize>);
impl InsertRack for GainRack {
    fn process(&mut self, sel: u16, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        assert_eq!(sel, 5);
        self.1
            .store(a.channels(), std::sync::atomic::Ordering::Relaxed);
        for ch in 0..a.channels() {
            a.channel(ch).iter_mut().for_each(|x| *x *= self.0);
        }
    }
}

#[test]
fn insert_slot_on_every_output_strip() {
    let chans: Vec<_> = (0..4)
        .map(|_| Arc::new(std::sync::atomic::AtomicUsize::new(0)))
        .collect();
    let cc = chans.clone();
    let mut f = ConsoleBlocks::new(48_000.0, 64).with_insert_racks(Box::new(move |s| {
        let k = OUTPUT_STRIPS.iter().position(|&x| x == s)?;
        Some(Box::new(GainRack(0.25, cc[k].clone())) as Box<dyn InsertRack>)
    }));
    let (mut c, st, _m) = store_console_with(&mut f);
    feed_everything(&st);
    for s in OUTPUT_STRIPS {
        let p = prefix(s);
        line(&st, &format!("{p}/eq ON"));
        line(&st, &format!("{p}/eq/1 LShv 1k00 +6.00 2.0"));
        line(&st, &format!("{p}/insert ON POST FX3L"));
    }
    let dc = |_: usize, _: usize| 0.5f32;
    run(&mut c, 50, dc);
    for (k, s) in OUTPUT_STRIPS.into_iter().enumerate() {
        // POST: after EQ ->, before PRE
        let (qe, pre) = (last(&c, s, tap::POST_EQ), last(&c, s, tap::PRE));
        assert!(
            (pre / qe - 0.25).abs() < 1e-5,
            "{s:?} insert POST {pre} {qe}"
        );
        let want = if s == StripRef::Main { 2 } else { 1 };
        assert_eq!(chans[k].load(std::sync::atomic::Ordering::Relaxed), want);
    }
    for s in OUTPUT_STRIPS {
        line(&st, &format!("{}/insert/pos PRE", prefix(s)));
    }
    run(&mut c, 50, dc);
    for s in OUTPUT_STRIPS {
        // PRE: before <-EQ
        let (i, pe, pre) = (
            last(&c, s, tap::IN),
            last(&c, s, tap::PRE_EQ),
            last(&c, s, tap::PRE),
        );
        assert!((pe / i - 0.25).abs() < 1e-5, "{s:?} insert PRE {pe} {i}");
        assert!(
            (db(pre) - db(2.0 * pe)).abs() < 0.05,
            "{s:?} EQ after insert"
        );
    }
    for s in OUTPUT_STRIPS {
        line(&st, &format!("{}/insert/on OFF", prefix(s)));
    }
    run(&mut c, 50, dc);
    for s in OUTPUT_STRIPS {
        assert!((last(&c, s, tap::PRE_EQ) - last(&c, s, tap::IN)).abs() < 1e-6);
    }
}

/// Reference EQ of `kind` with the store's values of `prefix`.
fn reference_eq(st: &ParamStore, prefix: &str, kind: EqKind) -> Eq {
    let mut eq = Eq::new(kind);
    eq.prepare(48_000.0);
    for b in 0..kind.bands() {
        let p = |f: &str| fval(st, &format!("{prefix}/eq/{}/{f}", b + 1));
        let ty = BandType::from_index(p("type") as usize).unwrap();
        eq.set_band(b, BandParams::new(ty, p("f"), p("g"), p("q")));
    }
    eq.set_on(true);
    eq
}

#[test]
fn main_and_matrix_eq_crossover_types_silence_their_neighbour_band() {
    let (mut c, st, _m) = store_console();
    feed_everything(&st);
    // matrix 1: band 1 BU24 high-pass at 120.5 Hz (Rivers), band 2 +12 dB at 158.9 Hz (ignored)
    line(&st, "/mtx/01/eq ON");
    line(&st, "/mtx/01/eq/1 BU24 120.5 +0.00 2.0");
    line(&st, "/mtx/01/eq/2 PEQ 158.9 +12.00 2.0");
    // main LR: band 6 LR12 low-pass at 2 kHz, band 5 +12 dB at 5 kHz (ignored)
    line(&st, "/main/st/eq ON");
    line(&st, "/main/st/eq/6 LR12 2k00 +0.00 2.0");
    line(&st, "/main/st/eq/5 PEQ 5k02 +12.00 2.0");
    // bus 1: no crossover types, band 2 +12 dB applies
    line(&st, "/bus/01/eq ON");
    line(&st, "/bus/01/eq/2 PEQ 158.9 +12.00 2.0");
    assert_eq!(
        BandType::from_index(fval(&st, "/mtx/01/eq/1/type") as usize),
        Some(BandType::Bu24)
    );
    let mtx = reference_eq(&st, "/mtx/01", EqKind::MainMatrix);
    let main = reference_eq(&st, "/main/st", EqKind::MainMatrix);
    let bus = reference_eq(&st, "/bus/01", EqKind::Bus);
    // the neighbour bands really are silenced in the reference
    assert!((mtx.magnitude_db(158.9) - mtx.magnitude_db(1000.0)).abs() < 3.0);
    assert!(main.magnitude_db(5020.0) < -6.0);
    assert!(bus.magnitude_db(158.9) > 11.0);
    for f in [40.0f32, 158.9, 1000.0, 5020.0] {
        let x = sine(f, 0.1);
        run(&mut c, 200, x);
        let taps = [
            (StripRef::Mtx(0), tap::PRE_EQ, 0),
            (StripRef::Mtx(0), tap::POST_EQ, 0),
            (StripRef::Main, tap::PRE_EQ, 1),
            (StripRef::Main, tap::POST_EQ, 1),
            (StripRef::Bus(0), tap::PRE_EQ, 0),
            (StripRef::Bus(0), tap::POST_EQ, 0),
        ];
        let cap = capture(&mut c, 150, &taps, x);
        let got = |k: usize| db(rms(&cap[k + 1])) - db(rms(&cap[k]));
        for (k, (name, eq)) in [(0, ("mtx", &mtx)), (2, ("main", &main)), (4, ("bus", &bus))] {
            let want = eq.magnitude_db(f as f64) as f32;
            assert!(
                (got(k) - want).abs() < 0.1,
                "{name} EQ at {f} Hz: {} want {want}",
                got(k)
            );
        }
    }
}

/// `(dyn GR of a, dyn GR of b)` in dB (PRE / EQ-> RMS, dyn POST, EQ off).
fn gr_pair(
    c: &mut Console,
    a: StripRef,
    b: StripRef,
    f: impl Fn(usize, usize) -> f32 + Copy,
) -> (f32, f32) {
    let taps = [
        (a, tap::POST_EQ, 0),
        (a, tap::PRE, 0),
        (b, tap::POST_EQ, 0),
        (b, tap::PRE, 0),
    ];
    let cap = capture(c, 20, &taps, f);
    (
        db(rms(&cap[1])) - db(rms(&cap[0])),
        db(rms(&cap[3])) - db(rms(&cap[2])),
    )
}

#[test]
fn linked_bus_pair_shares_dynamics_detection() {
    let (mut c, st, m) = store_console();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    // ch 1 loud, ch 2 quiet; ch 1 -> bus 1 (send 01 panned hard left), ch 2 -> bus 2 (send 02;
    // its odd send 01, panned hard right, also feeds bus 1 while unlinked)
    line(&st, "/ch/01/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/02/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/01/mix/01 ON 0.0 -100 POST 0");
    line(&st, "/ch/02/mix/01 ON 0.0 +100 POST 0");
    line(&st, "/ch/02/mix/02 ON 0.0");
    for b in ["01", "02"] {
        line(
            &st,
            &format!("/bus/{b}/dyn ON COMP RMS LOG -30.0 4.0 0 0.00 1 0.02 30 POST 0 100 OFF"),
        );
    }
    let input = |ch: usize, _: usize| match ch {
        0 => 0.5f32,
        1 => 0.003,
        _ => 0.0,
    };
    run(&mut c, 400, input);
    let (b1, b2) = (StripRef::Bus(0), StripRef::Bus(1));
    let (g1, g2) = gr_pair(&mut c, b1, b2, input);
    assert!(g1 < -10.0, "bus 1 compressed {g1}");
    assert!(g2.abs() < 0.05, "bus 2 (quiet) not compressed {g2}");
    // link 1-2: odd copied to even (mirror), one detector over both sides
    line(&st, "/config/buslink/1-2 ON");
    line(&st, "/bus/02/dyn/thr -20.0");
    assert_eq!(
        fval(&st, "/bus/01/dyn/thr"),
        -20.0,
        "linked bus parameters mirror"
    );
    assert!(m
        .partner(st.schema().lookup_param("/bus/01/dyn/ratio").unwrap())
        .is_some());
    run(&mut c, 400, input);
    let (h1, h2) = gr_pair(&mut c, b1, b2, input);
    assert!(h1 < -10.0, "bus 1 {h1}");
    assert!((h1 - h2).abs() < 0.05, "linked GR bus 1 {h1} bus 2 {h2}");
    // sends into the linked pair: ch 1 only on bus 1, ch 2 only on bus 2 (odd send + pan)
    let near = |a: f32, b: f32| (db(a) - db(b)).abs() < 0.05;
    assert!(
        near(last(&c, b2, tap::IN), 0.003),
        "{}",
        last(&c, b2, tap::IN)
    );
    assert!(
        near(last(&c, b1, tap::IN), 0.5),
        "{}",
        last(&c, b1, tap::IN)
    );
    let (r1, r2) = (
        bank.get(strip_cell(mstrip::BUS, word::DYN_GR)),
        bank.get(strip_cell(mstrip::BUS + 1, word::DYN_GR)),
    );
    assert!(r1 > 10.0 && (r1 - r2).abs() < 0.05, "GR meters {r1} {r2}");
    // unlink: independent again
    line(&st, "/config/buslink/1-2 OFF");
    run(&mut c, 400, input);
    let (_, k2) = gr_pair(&mut c, b1, b2, input);
    assert!(k2.abs() < 0.05, "bus 2 independent again {k2}");
}

#[test]
fn linked_matrix_pair_shares_dynamics_detection() {
    let (mut c, st, _m) = store_console();
    // ch 1 (loud) -> bus 3, ch 2 (quiet) -> bus 4; bus 3 -> matrix 1, bus 4 -> matrix 2
    line(&st, "/ch/01/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/02/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/01/mix/03 ON 0.0 +0 POST 0");
    line(&st, "/ch/02/mix/03 ON -oo +0 POST 0");
    line(&st, "/ch/02/mix/04 ON 0.0");
    line(&st, "/bus/03/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/bus/04/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/bus/03/mix/01 ON 0.0 -100 POST 0");
    line(&st, "/bus/04/mix/01 ON 0.0 +100 POST 0");
    line(&st, "/bus/04/mix/02 ON -oo");
    for m in ["01", "02"] {
        line(
            &st,
            &format!("/mtx/{m}/dyn ON COMP RMS LOG -30.0 4.0 0 0.00 1 0.02 30 POST 100 OFF"),
        );
    }
    let input = |ch: usize, _: usize| match ch {
        0 => 0.5f32,
        1 => 0.003,
        _ => 0.0,
    };
    run(&mut c, 400, input);
    let (m1, m2) = (StripRef::Mtx(0), StripRef::Mtx(1));
    let (g1, _) = gr_pair(&mut c, m1, m2, input);
    assert!(g1 < -10.0, "matrix 1 compressed {g1}");
    assert!(
        last(&c, m2, tap::IN).abs() < 1e-9,
        "matrix 2 unfed while unlinked"
    );
    line(&st, "/config/mtxlink/1-2 ON");
    run(&mut c, 400, input);
    let (h1, h2) = gr_pair(&mut c, m1, m2, input);
    let m2in = last(&c, m2, tap::IN);
    assert!(
        (db(m2in) - db(0.003)).abs() < 0.05,
        "matrix 2 fed by bus 4 only: {m2in}"
    );
    assert!(h1 < -10.0 && (h1 - h2).abs() < 0.05, "linked GR {h1} {h2}");
}

#[test]
fn bus_dynamics_keyed_by_another_bus() {
    let (mut c, st, _m) = store_console();
    // ch 1 (loud) -> bus 1, ch 2 (quiet) -> bus 3; bus 3 compressor keyed by bus 1
    line(&st, "/ch/01/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/02/mix ON 0.0 OFF +0 OFF -oo");
    line(&st, "/ch/01/mix/01 ON 0.0 +0 POST 0");
    line(&st, "/ch/02/mix/03 ON 0.0 +0 POST 0");
    line(
        &st,
        "/bus/03/dyn ON COMP PEAK LOG -30.0 4.0 0 0.00 1 0.02 30 POST 0 100 OFF",
    );
    let input = |ch: usize, _: usize| match ch {
        0 => 0.5f32,
        1 => 0.003,
        _ => 0.0,
    };
    let b3 = StripRef::Bus(2);
    run(&mut c, 300, input);
    let gain = |c: &Console| db(last(c, b3, tap::PRE)) - db(last(c, b3, tap::POST_EQ));
    assert!(gain(&c).abs() < 0.01, "self keyed, quiet: {}", gain(&c));
    // keysrc 49 = Bus01
    line(&st, "/bus/03/dyn/keysrc 49");
    run(&mut c, 300, input);
    let want = static_gain_db(DynMode::Comp, -30.0, 4.0, 0.0, db(0.5));
    assert!(
        (gain(&c) - want).abs() < 0.1,
        "keyed by bus 1: {} want {want}",
        gain(&c)
    );
}

fn rivers() -> Vec<String> {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    std::fs::read_to_string(p)
        .expect("fixtures/Rivers.scn")
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn rivers_recall_with_bus_main_and_matrix_processing() {
    let (mut c, st, _m) = store_console();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    let mut rc = RoutingControl::new(c.topology().clone(), c.take_routing().unwrap());
    for l in rivers() {
        line(&st, &l);
    }
    rc.refresh(&st);
    // Rivers has the drums DCA (1, ch 1-8) muted: unmute it so the drums reach main LR
    line(&st, "/dca/1/on ON");
    // Rivers: ch 1-8 <- AES50-B 1-8; loud tones (sum of 40 Hz and 1 kHz) on all eight
    let src = |k: usize, i: usize| {
        let a = 2.0 * (1.0 + k as f32 * 0.05);
        sine(40.0, a)(k, i) + sine(1000.0, a)(k, i)
    };
    let feed = |c: &mut Console, taps: &[(StripRef, u32, u32)], cycles: usize| {
        let mut out = vec![Vec::new(); taps.len()];
        let t = c.topology().clone();
        for _ in 0..cycles {
            let base = c.engine().cycle() as usize * 64;
            for k in 0..8 {
                let b = c.input_mut(Phys::Aes50B(k as u8));
                for (i, x) in b.iter_mut().enumerate() {
                    *x = src(k, base + i);
                }
            }
            run(c, 1, |_, _| 0.0);
            for (k, &(s, tp, ch)) in taps.iter().enumerate() {
                out[k].extend_from_slice(c.port(Port::node(t.strip(s), tap_of(s, tp, ch))));
            }
        }
        out
    };
    feed(&mut c, &[], 1500);
    let (main, m1, m3) = (StripRef::Main, StripRef::Mtx(0), StripRef::Mtx(2));
    let taps = [
        (main, tap::POST_EQ, 0),
        (main, tap::POST_EQ, 1),
        (main, tap::PRE, 0),
        (main, tap::PRE, 1),
        (m1, tap::PRE_EQ, 0),
        (m1, tap::POST_EQ, 0),
        (m3, tap::PRE_EQ, 0),
        (m3, tap::POST_EQ, 0),
    ];
    let cap = feed(&mut c, &taps, 300);
    let lv = |k: usize| db(rms(&cap[k]));
    // main LR: dyn ON (COMP RMS LOG -10.5 dB 2:1 knee 1, POST), EQ OFF, insert PRE with no source;
    // stereo-linked detection on the louder side
    let level = lv(0).max(lv(1));
    assert!(level > -6.0, "main loud enough to compress: {level}");
    let want = static_gain_db(DynMode::Comp, -10.5, 2.0, 1.0, level);
    for ch in 0..2 {
        let got = lv(2 + ch) - lv(ch);
        assert!(
            (got - want).abs() < 0.5,
            "main {ch} dyn {got} want {want} at {level}"
        );
    }
    assert!(want < -1.0, "compressing {want}");
    let gr = bank.get(strip_cell(mstrip::LR, word::DYN_GR));
    assert!(gr > 1.0, "main GR meter {gr}");
    // matrices 1 (BU24 high-pass 120.5 Hz) and 3 (band 6 BU24 low-pass 120.5 Hz): the matrix EQ
    // response at 40 Hz / 1 kHz, measured by splitting the captured signals
    let band = |x: &[f32], f: f32| {
        // single-bin DFT magnitude
        let w = 2.0 * std::f64::consts::PI * f as f64 / FS as f64;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &v) in x.iter().enumerate() {
            re += v as f64 * (w * i as f64).cos();
            im += v as f64 * (w * i as f64).sin();
        }
        (re.hypot(im) / x.len() as f64) as f32
    };
    for (k, prefix) in [(4, "/mtx/01"), (6, "/mtx/03")] {
        let eq = reference_eq(&st, prefix, EqKind::MainMatrix);
        for f in [40.0f32, 1000.0] {
            let got = db(band(&cap[k + 1], f)) - db(band(&cap[k], f));
            let want = eq.magnitude_db(f as f64) as f32;
            assert!(
                (got - want).abs() < 0.3,
                "{prefix} EQ at {f} Hz: {got} want {want}"
            );
        }
    }
}
