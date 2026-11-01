//! X035 strip assembly through the real blocks ([`x32_blocks::assembly::ConsoleBlocks`]):
//! tap points and processing order (signal-flow.md 3.1 / 3.2, every tap), dyn / insert position
//! switching (step-free), stereo-linked pairs (shared gate + dyn detection, fan-out bindings,
//! parameter mirroring), headamp gain on the source, and a Rivers.scn recall end to end
//! (routing, headamps, low cut, gate, EQ, dynamics, linked pair, GR meters).

use std::sync::Arc;
use std::time::Duration;

use x32_blocks::assembly::link::LinkMirror;
use x32_blocks::assembly::{build_console, ConsoleBlocks, InsertRack};
use x32_blocks::dynamics::{static_gain_db, DynMode};
use x32_blocks::eq::{BandParams, BandType, Eq, EqKind};
use x32_blocks::gate::{GateMode, GateParams};
use x32_engine::graph::Port;
use x32_engine::meters::{strip_cell, word, LevelBank};
use x32_engine::params::console_map::layout;
use x32_engine::routing::addr::Phys;
use x32_engine::routing::RoutingControl;
use x32_engine::strip::{block, param, tap, Slot, StripAudio};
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
    20.0 * x.max(1e-12).log10()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Direct-lane parameter set on channel `ch`, slot `slot` (layout numbering, as the store sends).
fn set(c: &Console, ch: u8, slot: Slot, p: u16, v: f32) {
    let n = c.topology().strip(StripRef::Ch(ch));
    c.param_sender().set(n, block::slot(slot), p, v).unwrap();
}

fn set_mix(c: &Console, ch: u8, p: u16, v: f32) {
    let n = c.topology().strip(StripRef::Ch(ch));
    c.param_sender().set(n, block::MIX, p, v).unwrap();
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

/// Tap `t` of channel `ch` over the next `cycles` cycles (concatenated).
fn capture(
    c: &mut Console,
    cycles: usize,
    taps: &[(u8, u32)],
    f: impl Fn(usize, usize) -> f32,
) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); taps.len()];
    for _ in 0..cycles {
        run(c, 1, &f);
        for (k, &(ch, t)) in taps.iter().enumerate() {
            let n = c.topology().strip(StripRef::Ch(ch));
            out[k].extend_from_slice(c.port(Port::node(n, t)));
        }
    }
    out
}

fn last(c: &Console, ch: u8, t: u32) -> f32 {
    let n = c.topology().strip(StripRef::Ch(ch));
    *c.port(Port::node(n, t)).last().unwrap()
}

fn sine(f: f32, a: f32) -> impl Fn(usize, usize) -> f32 + Copy {
    move |_, i| a * (2.0 * std::f32::consts::PI * f * i as f32 / FS).sin()
}

/// Compressor on ch `ch` (layout numbering): COMP, RMS, LOG, thr, ratio, knee 0, fast.
fn comp(c: &Console, ch: u8, thr: f32, ratio: f32, post: bool) {
    use layout::dynamics as d;
    for (p, v) in [
        (d::ON, 1.0),
        (d::MODE, 0.0),
        (d::DET, 1.0),
        (d::ENV, 1.0),
        (d::THR, thr),
        (d::RATIO, ratio),
        (d::KNEE, 0.0),
        (d::MGAIN, 0.0),
        (d::ATTACK, 1.0),
        (d::HOLD, 0.02),
        (d::RELEASE, 30.0),
        (d::MIX, 100.0),
        (d::POS, post as u8 as f32),
    ] {
        set(c, ch, Slot::Dyn, p, v);
    }
}

#[test]
fn taps_and_order_follow_the_x32_strip() {
    let (mut c, _) = build_console(cfg()).unwrap();
    let x = 0.5;
    let dc = |_: usize, _: usize| 0.5f32;
    // trim -6.02 dB: IN/LC = 0.25
    set(&c, 0, Slot::Input, layout::input::TRIM, -6.0206);
    // EQ: low shelf +6.02 dB at 1 kHz = x2 at DC
    use layout::eq as e;
    set(&c, 0, Slot::Eq, e::ON, 1.0);
    set(
        &c,
        0,
        Slot::Eq,
        e::band(0, e::TYPE),
        BandType::LShv as u8 as f32,
    );
    set(&c, 0, Slot::Eq, e::band(0, e::FREQ), 1000.0);
    set(&c, 0, Slot::Eq, e::band(0, e::GAIN), 6.0206);
    comp(&c, 0, -40.0, 4.0, true);
    set_mix(&c, 0, param::FADER, 0.5);
    run(&mut c, 600, dc);
    let g = |lvl: f32| 10f32.powf(static_gain_db(DynMode::Comp, -40.0, 4.0, 0.0, lvl) / 20.0);
    let close = |a: f32, b: f32, what: &str| {
        assert!((db(a) - db(b)).abs() < 0.05, "{what}: {a} vs {b}");
    };
    // dyn POST: <-EQ = IN/LC (gate off), EQ-> = 2 x, PRE = dyn(EQ->), POST = PRE x fader
    let (i, pe, qe, pre, post) = (
        last(&c, 0, tap::IN),
        last(&c, 0, tap::PRE_EQ),
        last(&c, 0, tap::POST_EQ),
        last(&c, 0, tap::PRE),
        last(&c, 0, tap::POST),
    );
    close(i, x * 0.5, "IN/LC");
    close(pe, i, "<-EQ");
    close(qe, 2.0 * pe, "EQ->");
    close(pre, qe * g(db(qe)), "PRE (dyn post-EQ)");
    close(post, 0.5 * pre, "POST");
    assert!(pre < qe * 0.5, "compressing: {pre} {qe}");
    // dyn PRE: <-EQ includes the dynamics [I], EQ-> = 2 x <-EQ, PRE = EQ->
    set(&c, 0, Slot::Dyn, layout::dynamics::POS, 0.0);
    run(&mut c, 600, dc);
    let (i, pe, qe, pre) = (
        last(&c, 0, tap::IN),
        last(&c, 0, tap::PRE_EQ),
        last(&c, 0, tap::POST_EQ),
        last(&c, 0, tap::PRE),
    );
    close(i, x * 0.5, "IN/LC (dyn pre)");
    close(pe, i * g(db(i)), "<-EQ (dyn pre-EQ)");
    close(qe, 2.0 * pe, "EQ-> (dyn pre)");
    close(pre, qe, "PRE (dyn pre)");
}

#[test]
fn low_cut_is_before_in_tap_and_gate_before_pre_eq_tap() {
    let (mut c, _) = build_console(cfg()).unwrap();
    use layout::gate as gl;
    use layout::input as il;
    // ch 1: low cut 24 dB/oct at 100 Hz kills DC at IN/LC
    set(&c, 0, Slot::Input, il::HP_ON, 1.0);
    set(&c, 0, Slot::Input, il::HP_SLOPE, 24.0);
    set(&c, 0, Slot::Input, il::HP_FREQ, 100.0);
    // ch 2: GATE thr -20 dB range 40 dB
    for (p, v) in [
        (gl::ON, 1.0),
        (gl::MODE, GateMode::Gate as u8 as f32),
        (gl::THR, -20.0),
        (gl::RANGE, 40.0),
        (gl::ATTACK, 0.0),
        (gl::HOLD, 0.02),
        (gl::RELEASE, 5.0),
    ] {
        set(&c, 1, Slot::Gate, p, v);
    }
    // loud: gate open
    run(&mut c, 300, |_, _| 0.5);
    assert!(
        last(&c, 0, tap::IN).abs() < 1e-4,
        "{}",
        last(&c, 0, tap::IN)
    );
    assert!((last(&c, 1, tap::PRE_EQ) - 0.5).abs() < 1e-5);
    // quiet (-40 dBFS): IN/LC untouched, <-EQ closed by the range
    run(&mut c, 300, |_, _| 0.01);
    assert!((last(&c, 1, tap::IN) - 0.01).abs() < 1e-7);
    let pe = last(&c, 1, tap::PRE_EQ);
    assert!((db(pe) - (-80.0)).abs() < 0.1, "gated <-EQ {}", db(pe));
    let want = GateParams {
        mode: GateMode::Gate,
        thr_db: -20.0,
        range_db: 40.0,
        ..GateParams::default()
    }
    .static_gain_db(-40.0);
    assert!((want + 40.0).abs() < 1e-3);
}

/// Multiplies the insert by a gain (X040 stand-in).
struct GainRack(f32);
impl InsertRack for GainRack {
    fn process(&mut self, sel: u16, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        assert_eq!(sel, 1);
        for ch in 0..a.channels() {
            a.channel(ch).iter_mut().for_each(|x| *x *= self.0);
        }
    }
}

#[test]
fn insert_position_and_rack_hook() {
    let mut f = ConsoleBlocks::new(48_000.0, 64).with_insert_racks(Box::new(|s| match s {
        StripRef::Ch(0) => Some(Box::new(GainRack(0.25)) as Box<dyn InsertRack>),
        _ => None,
    }));
    let mut c = Console::build(cfg(), &mut f).unwrap();
    use layout::insert as l;
    set(&c, 0, Slot::Insert, l::ON, 1.0);
    set(&c, 0, Slot::Insert, l::SEL, 1.0);
    set(&c, 0, Slot::Insert, l::POS, 1.0);
    run(&mut c, 4, |_, _| 1.0);
    // POST: after EQ ->, before PRE
    assert_eq!(last(&c, 0, tap::POST_EQ), 1.0);
    assert_eq!(last(&c, 0, tap::PRE), 0.25);
    set(&c, 0, Slot::Insert, l::POS, 0.0);
    run(&mut c, 2, |_, _| 1.0);
    // PRE: after the gate, before <-EQ
    assert_eq!(last(&c, 0, tap::IN), 1.0);
    assert_eq!(last(&c, 0, tap::PRE_EQ), 0.25);
    assert_eq!(last(&c, 0, tap::PRE), 0.25);
    set(&c, 0, Slot::Insert, l::ON, 0.0);
    run(&mut c, 2, |_, _| 1.0);
    assert_eq!(last(&c, 0, tap::PRE), 1.0);
    // ch 2 has no rack: no-op
    set(&c, 1, Slot::Insert, l::ON, 1.0);
    set(&c, 1, Slot::Insert, l::SEL, 1.0);
    run(&mut c, 2, |_, _| 1.0);
    assert_eq!(last(&c, 1, tap::PRE), 1.0);
}

/// Largest sample-to-sample step.
fn max_step(y: &[f32]) -> f32 {
    y.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn dyn_position_switch_is_step_free() {
    let (mut c, _) = build_console(cfg()).unwrap();
    use layout::eq as e;
    // low tone with a +12 dB low shelf and heavy compression: the EQ state differs a lot between
    // the two orders (the compressor applies ~-15 dB)
    set(&c, 0, Slot::Eq, e::ON, 1.0);
    set(
        &c,
        0,
        Slot::Eq,
        e::band(0, e::TYPE),
        BandType::LShv as u8 as f32,
    );
    set(&c, 0, Slot::Eq, e::band(0, e::FREQ), 400.0);
    set(&c, 0, Slot::Eq, e::band(0, e::GAIN), 12.0);
    comp(&c, 0, -40.0, 10.0, true);
    let x = sine(60.0, 0.5);
    run(&mut c, 400, x);
    for post in [false, true, false] {
        let before = capture(&mut c, 8, &[(0, tap::PRE)], x).remove(0);
        set(&c, 0, Slot::Dyn, layout::dynamics::POS, post as u8 as f32);
        let after = capture(&mut c, 40, &[(0, tap::PRE)], x).remove(0);
        let steady = max_step(&before).max(max_step(&after[64 * 20..]));
        let sw = max_step(&[&before[before.len() - 8..], &after[..256]].concat());
        assert!(
            sw < 1.25 * steady,
            "post={post}: step at the switch {sw} vs steady {steady}"
        );
        run(&mut c, 300, x);
    }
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

fn store_console() -> (Console, Arc<ParamStore>, LinkMirror) {
    let mut st = ParamStore::new();
    defaults(&st);
    let mirror = LinkMirror::install(&mut st);
    let st = Arc::new(st);
    mirror.attach(&st);
    let (mut c, _) = build_console(cfg()).unwrap();
    c.attach_store(&st).unwrap();
    (c, st, mirror)
}

fn line(st: &ParamStore, l: &str) {
    st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
}

#[test]
fn linked_pair_shares_gate_and_dynamics_detection() {
    let (mut c, st, _m) = store_console();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    line(&st, "/config/linkcfg ON ON ON ON");
    for ch in ["01", "02"] {
        line(&st, &format!("/ch/{ch}/mix ON 0.0 ON +0 OFF -oo"));
        line(&st, &format!("/ch/{ch}/gate ON GATE -30.0 60.0 0 0.02 5 0"));
        line(
            &st,
            &format!("/ch/{ch}/dyn ON COMP PEAK LOG -30.0 4.0 0 0.00 1 0.02 30 POST 0 100 OFF"),
        );
    }
    // ch 1 loud (-6 dBFS), ch 2 quiet (-40 dBFS: below the gate threshold)
    let input = |ch: usize, _: usize| match ch {
        0 => 0.5f32,
        1 => 0.01,
        _ => 0.0,
    };
    run(&mut c, 400, input);
    let gain = |c: &Console, ch: u8| last(c, ch, tap::PRE) / last(c, ch, tap::IN);
    // unlinked: ch 1 compressed, ch 2 gated (-60 dB), not compressed
    let g1 = gain(&c, 0);
    assert!(db(g1) < -10.0, "ch1 {}", db(g1));
    assert!(
        (db(gain(&c, 1)) + 60.0).abs() < 0.5,
        "ch2 gated {}",
        db(gain(&c, 1))
    );
    assert!(bank.get(strip_cell(1, word::DYN_GR)) < 0.01);
    // link 1-2 (fan-out binding to both channels): one detector over both sides
    line(&st, "/config/chlink ON");
    run(&mut c, 400, input);
    let (g1, g2) = (gain(&c, 0), gain(&c, 1));
    assert!(db(g1) < -10.0);
    assert!(
        (db(g1) - db(g2)).abs() < 0.01,
        "linked gains {} {}",
        db(g1),
        db(g2)
    );
    let (r1, r2) = (
        bank.get(strip_cell(0, word::DYN_GR)),
        bank.get(strip_cell(1, word::DYN_GR)),
    );
    assert!(r1 > 10.0 && (r1 - r2).abs() < 0.01, "GR meters {r1} {r2}");
    assert!(
        bank.get(strip_cell(1, word::GATE_GR)) < 0.01,
        "ch2 gate opened by ch1"
    );
    // linked parameters: an edit of ch 1 reaches ch 2 (store mirror) and its DSP
    line(&st, "/ch/01/dyn/thr -10.0");
    assert_eq!(
        st.get(st.schema().lookup_param("/ch/02/dyn/thr").unwrap()),
        Some(Value::Float(-10.0))
    );
    run(&mut c, 400, input);
    let (h1, h2) = (gain(&c, 0), gain(&c, 1));
    assert!(
        db(h1) > db(g1) + 3.0,
        "less GR at -10 dB thr: {} {}",
        db(h1),
        db(g1)
    );
    assert!((db(h1) - db(h2)).abs() < 0.01);
    // linkcfg dyn OFF: detection independent again
    line(&st, "/config/linkcfg/dyn OFF");
    run(&mut c, 400, input);
    assert!((db(gain(&c, 1)) + 60.0).abs() < 0.5);
}

#[test]
fn headamp_gain_follows_the_source() {
    let (mut c, st, _m) = store_console();
    let mut rc = RoutingControl::new(c.topology().clone(), c.take_routing().unwrap());
    // ch 1 <- local in 1 (headamp 000), ch 9 <- card in 9 (no headamp)
    line(
        &st,
        "/config/routing/IN AN1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
    );
    line(&st, "/headamp/000 +20.0 OFF");
    line(&st, "/headamp/008 +30.0 OFF");
    line(&st, "/ch/01/config/source 1");
    line(&st, "/ch/09/config/source 9");
    rc.refresh(&st);
    for _ in 0..50 {
        c.input_mut(Phys::Local(0)).fill(0.01);
        run(&mut c, 1, |_, _| 0.01);
    }
    assert!(
        (last(&c, 0, tap::IN) - 0.1).abs() < 1e-6,
        "{}",
        last(&c, 0, tap::IN)
    );
    assert!((last(&c, 8, tap::IN) - 0.01).abs() < 1e-7);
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

fn fval(st: &ParamStore, path: &str) -> f32 {
    match st.get(st.schema().lookup_param(path).unwrap()) {
        Some(Value::Float(v)) => v,
        Some(Value::Enum(i)) => i as f32,
        v => panic!("{path}: {v:?}"),
    }
}

/// Reference EQ with the store's values of `prefix` (4-band channel EQ).
fn reference_eq(st: &ParamStore, prefix: &str) -> Eq {
    let mut eq = Eq::new(EqKind::Input);
    eq.prepare(48_000.0);
    for b in 0..4 {
        let p = |f: &str| fval(st, &format!("{prefix}/eq/{}/{f}", b + 1));
        let ty = BandType::from_index(p("type") as usize).unwrap();
        eq.set_band(b, BandParams::new(ty, p("f"), p("g"), p("q")));
    }
    eq.set_on(true);
    eq
}

#[test]
fn rivers_recall_through_the_real_blocks() {
    let (mut c, st, _m) = store_console();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    let mut rc = RoutingControl::new(c.topology().clone(), c.take_routing().unwrap());
    for l in rivers() {
        line(&st, &l);
    }
    rc.refresh(&st);
    // Rivers: ch 1-8 <- AES50-B 1-8 (headamps 080-087)
    let feed = |c: &mut Console, cycles: usize, src: &dyn Fn(usize, usize) -> f32| {
        for _ in 0..cycles {
            let base = c.engine().cycle() as usize * 64;
            for k in 0..8 {
                let b = c.input_mut(Phys::Aes50B(k as u8));
                for (i, x) in b.iter_mut().enumerate() {
                    *x = src(k, base + i);
                }
            }
            run(c, 1, |_, _| 0.0);
        }
    };
    let tone = |a: [f32; 8]| move |k: usize, i: usize| sine(1000.0, a[k])(k, i);

    // DC: the low cut (ch 1: ON 24 dB/oct at 27 Hz) removes it before IN/LC
    feed(&mut c, 400, &|_, _| 0.01);
    assert!(
        last(&c, 0, tap::IN).abs() < 1e-4,
        "ch1 DC at IN/LC {}",
        last(&c, 0, tap::IN)
    );

    // 1 kHz tones: ch 1 -40 dBFS, ch 3 -60 dBFS (below its gate), ch 7 loud / ch 8 quiet (linked)
    let a = [0.01, 0.0, 0.001, 0.0, 0.0, 0.0, 0.1, 0.001];
    let src = tone(a);
    // settle: ch 3 gate release is 983 ms (10-90 %)
    feed(&mut c, 2500, &src);
    let taps: Vec<(u8, u32)> = [0u8, 2, 6, 7]
        .iter()
        .flat_map(|&ch| [tap::IN, tap::PRE_EQ, tap::POST_EQ, tap::PRE].map(|t| (ch, t)))
        .collect();
    let mut cap = vec![Vec::new(); taps.len()];
    let t = c.topology().clone();
    for _ in 0..150 {
        feed(&mut c, 1, &src);
        for (k, &(ch, tp)) in taps.iter().enumerate() {
            cap[k].extend_from_slice(c.port(Port::node(t.strip(StripRef::Ch(ch)), tp)));
        }
    }
    let lv = |ch: u8, t: u32| {
        let k = taps.iter().position(|&x| x == (ch, t)).unwrap();
        db(rms(&cap[k]))
    };
    // headamp 080 +23.5, trim -16.8: IN/LC = -40 dBFS sine (-43.01 dB RMS) + 6.7 dB
    let want =
        db(0.01 / 2f32.sqrt()) + fval(&st, "/headamp/080/gain") + fval(&st, "/ch/01/preamp/trim");
    assert!(
        (lv(0, tap::IN) - want).abs() < 0.05,
        "ch1 IN {} want {want}",
        lv(0, tap::IN)
    );
    // ch 1 gate open (above -53.5): <-EQ = IN/LC
    assert!((lv(0, tap::PRE_EQ) - lv(0, tap::IN)).abs() < 0.05);
    // ch 1 EQ at 1 kHz as the reference EQ with the recalled values
    let eq_db = reference_eq(&st, "/ch/01").magnitude_db(1000.0) as f32;
    let got = lv(0, tap::POST_EQ) - lv(0, tap::PRE_EQ);
    assert!((got - eq_db).abs() < 0.05, "ch1 EQ {got} want {eq_db}");
    // ch 1 dynamics (POST, COMP RMS -48 dB ratio 5 knee 1, make-up 12 dB): static law at the
    // detected (RMS) level
    let level = lv(0, tap::POST_EQ);
    let want = static_gain_db(DynMode::Comp, -48.0, 5.0, 1.0, level) + 12.0;
    let got = lv(0, tap::PRE) - lv(0, tap::POST_EQ);
    assert!(
        (got - want).abs() < 0.3,
        "ch1 dyn {got} want {want} at {level}"
    );
    assert!(want < 12.0 - 1.0, "compressing: {want}");
    // ch 3: EXP2 thr -43 range 58; IN/LC peak = -60 dBFS + 11 - 18 = -67 dB -> ~-24 dB
    let g3 = lv(2, tap::PRE_EQ) - lv(2, tap::IN);
    assert!((-30.0..-18.0).contains(&g3), "ch3 gate {g3}");
    // ch 7/8 linked (chlink 7-8, linkcfg dyn ON): the quiet side gets the loud side's GR
    let g7 = lv(6, tap::PRE) - lv(6, tap::POST_EQ);
    let g8 = lv(7, tap::PRE) - lv(7, tap::POST_EQ);
    assert!(g7 < -5.0, "ch7 GR {g7}");
    assert!((g7 - g8).abs() < 0.05, "linked ch7 {g7} ch8 {g8}");
    // GR telemetry reached the meters
    let (m1, m7, m8) = (
        bank.get(strip_cell(0, word::DYN_GR)),
        bank.get(strip_cell(6, word::DYN_GR)),
        bank.get(strip_cell(7, word::DYN_GR)),
    );
    assert!(
        m1 > 1.0 && m7 > 5.0 && (m7 - m8).abs() < 0.5,
        "{m1} {m7} {m8}"
    );
    assert!(bank.get(strip_cell(2, word::GATE_GR)) > 10.0);
}
