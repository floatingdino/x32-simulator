//! X040 FX rack through the live path (x32-model store -> pipeline -> FX nodes / Insert slots ->
//! `x32_blocks::fx::FxRack`) on the assembled console: send/return routing, inserts on mono strips
//! (dual halves on two strips, a stereo type on one strip, a stereo type split over two strips),
//! main LR owning both halves, ownership of a doubly claimed half, insert-over-send precedence,
//! slot 5-8 type validation, type switches, latency from the registry bound, meters and the GEQ
//! RTA feed. Expected latencies are derived from `Registry::max_latency`, never hard-coded.

use std::sync::Arc;
use std::time::Duration;

use x32_blocks::assembly::build_console_fx;
use x32_blocks::fx::rack::Path;
use x32_blocks::fx::{FxRack, Registry, SlotMode, TypeSpec};
use x32_engine::graph::Port;
use x32_engine::meters::{fx10_cell, fx_cell, fx_word, LevelBank};
use x32_engine::rta::{src, RtaReader, RtaSel};
use x32_engine::strip::tap;
use x32_engine::topology::StripRef;
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_model::{ParamStore, ORIGIN_LOCAL};

const BLOCK: usize = 64;

fn cfg() -> ConsoleConfig {
    ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    }
}

struct Rig {
    c: Console,
    rack: FxRack,
    st: ParamStore,
}

fn rig() -> Rig {
    let (mut c, _keys, rack) = build_console_fx(cfg()).unwrap();
    let st = x32_model::power_on();
    c.attach_store(&st).unwrap();
    Rig { c, rack, st }
}

impl Rig {
    fn line(&self, l: &str) {
        self.st
            .apply_line(l, ORIGIN_LOCAL)
            .unwrap_or_else(|e| panic!("{l}: {e}"));
    }

    /// Run `n` cycles with card in `ch` = `f(ch, cycle)` (constant per block).
    fn run(&mut self, n: usize, f: impl Fn(usize, usize) -> f32) {
        for _ in 0..n {
            let cy = self.c.engine().cycle() as usize;
            self.c.cycle(|ch, b| b.fill(f(ch, cy)), |_, _| {});
        }
    }

    fn tap(&self, s: StripRef, t: u32) -> &[f32] {
        self.c.port(Port::node(self.c.topology().strip(s), t))
    }

    fn last(&self, s: StripRef, t: u32) -> f32 {
        *self.tap(s, t).last().unwrap()
    }

    fn fx_out(&self, k: usize, side: u32) -> &[f32] {
        self.c.port(Port::node(self.c.topology().fx[k], side))
    }

    /// Insert latency of strip `s` (what its Insert slot reports).
    fn insert_latency(&self, s: StripRef) -> usize {
        self.rack.strip_latency(s)
    }
}

fn number(token: &str) -> u16 {
    TypeSpec::by_token(token).unwrap().number
}

fn db(g: f32) -> f32 {
    x32_dsp::gain::db_to_lin(g)
}

#[test]
fn send_return_runs_the_slot_on_its_bus_source() {
    let mut r = rig();
    // ch 1 -> bus 1 (post fader at 0 dB) -> FX 1 (GEQ, level +6 dB) -> FX return 1L/1R
    for l in [
        "/ch/01/mix ON +0.0 OFF +0 OFF -oo",
        "/ch/01/mix/01 ON +0.0",
        "/bus/01/mix ON +0.0 OFF +0 OFF -oo",
        "/fx/1 GEQ",
        "/fx/1/source MIX1 MIX1",
        "/fx/1/par/32 6.0",
    ] {
        r.line(l);
    }
    r.run(
        30,
        |ch, cy| if ch == 0 { 0.1 + cy as f32 * 1e-3 } else { 0.0 },
    );
    assert_eq!(r.rack.mode(0), SlotMode::Send);
    assert_eq!(r.rack.current_type(0), Some(number("GEQ")));
    // the rack's service runs in the FX 5-8 nodes: they must stay at level 0
    let g = r.c.engine().graph();
    for k in 4..8 {
        assert_eq!(g.level_of(r.c.topology().fx[k]), 0, "FX {} level", k + 1);
    }
    let bus = r.last(StripRef::Bus(0), tap::POST);
    assert!(bus > 0.1, "bus 1 carries ch 1: {bus}");
    let fx = *r.fx_out(0, 0).last().unwrap();
    assert!(
        (fx / bus - db(6.0)).abs() < 1e-4,
        "FX 1 = bus x +6 dB: {fx} / {bus}"
    );
    assert_eq!(r.fx_out(0, 0), r.fx_out(0, 1));
    // the return strip sees this block's FX output in the next one
    let prev = fx;
    r.run(
        1,
        |ch, cy| if ch == 0 { 0.1 + cy as f32 * 1e-3 } else { 0.0 },
    );
    assert_eq!(r.last(StripRef::FxRtn(0), tap::IN), prev);
    assert_eq!(r.last(StripRef::FxRtn(1), tap::IN), prev);
    // source INS: silence in, silence out (the GEQ passes it)
    r.line("/fx/1/source INS INS");
    r.run(4, |_, _| 0.3);
    assert!(r.fx_out(0, 0).iter().all(|&v| v == 0.0));
}

#[test]
fn dual_halves_insert_on_two_strips_independently() {
    let mut r = rig();
    let geq2 = number("GEQ2");
    for l in [
        "/fx/5 GEQ2",
        "/fx/5/par/32 -6.0", // A level
        "/fx/5/par/64 6.0",  // B level
        "/ch/01/insert ON POST FX5L",
        "/ch/02/insert ON POST FX5R",
    ] {
        r.line(l);
    }
    r.run(20, |ch, _| [0.5, 0.25, 0.0][ch.min(2)]);
    assert_eq!(r.rack.current_type(4), Some(geq2));
    assert_eq!(r.rack.mode(4), SlotMode::Insert);
    assert_eq!(r.rack.path(4, 0), Path::Half);
    assert_eq!(r.rack.path(4, 1), Path::Half);
    assert_eq!(r.rack.owner(4, 0), Some(StripRef::Ch(0)));
    assert_eq!(r.rack.owner(4, 1), Some(StripRef::Ch(1)));
    for (ch, g) in [(0u8, -6.0), (1, 6.0)] {
        let s = StripRef::Ch(ch);
        let (i, o) = (r.last(s, tap::POST_EQ), r.last(s, tap::PRE));
        assert!(i > 0.0);
        assert!(
            (o / i - db(g)).abs() < 1e-5,
            "ch {} half: {o} / {i}",
            ch + 1
        );
    }
    // the insert-only FX node outputs silence; inserts add the model latency only
    assert!(r.fx_out(4, 0).iter().all(|&v| v == 0.0));
    let want = Registry::max_latency(geq2, 48_000.0, BLOCK);
    assert_eq!(r.insert_latency(StripRef::Ch(0)), want);
    assert!(r.rack.slot_latency(4) <= r.rack.max_latency(4));
    // B's level does not reach A
    r.line("/fx/5/par/64 -15.0");
    r.run(20, |ch, _| [0.5, 0.25, 0.0][ch.min(2)]);
    let s = StripRef::Ch(0);
    assert!((r.last(s, tap::PRE) / r.last(s, tap::POST_EQ) - db(-6.0)).abs() < 1e-5);
    // insert off: the half fades to dry
    r.line("/ch/01/insert OFF POST FX5L");
    r.run(10, |ch, _| [0.5, 0.25, 0.0][ch.min(2)]);
    assert_eq!(r.last(s, tap::PRE), r.last(s, tap::POST_EQ));
}

#[test]
fn stereo_type_on_one_mono_strip_runs_inline() {
    let mut r = rig();
    for l in [
        "/fx/6 GEQ",
        "/fx/6/par/32 6.0",
        "/ch/05/insert ON POST FX6L",
    ] {
        r.line(l);
    }
    r.run(
        20,
        |ch, cy| if ch == 4 { 0.1 + cy as f32 * 1e-3 } else { 0.0 },
    );
    assert_eq!(r.rack.path(5, 0), Path::Stereo);
    assert_eq!(r.rack.path(5, 1), Path::None);
    let s = StripRef::Ch(4);
    let (i, o) = (r.last(s, tap::POST_EQ), r.last(s, tap::PRE));
    assert!((o / i - db(6.0)).abs() < 1e-5, "same block: {o} / {i}");
    assert_eq!(
        r.insert_latency(s),
        Registry::max_latency(number("GEQ"), 48_000.0, BLOCK)
    );
}

#[test]
fn stereo_type_over_two_strips_runs_one_block_late_and_aligned() {
    let mut r = rig();
    for l in [
        "/fx/7 GEQ",
        "/fx/7/par/32 6.0",
        "/ch/03/insert ON POST FX7L",
        "/ch/04/insert ON POST FX7R",
    ] {
        r.line(l);
    }
    let f = |ch: usize, cy: usize| match ch {
        2 => 0.1 + cy as f32 * 1e-3,
        3 => -0.2 - cy as f32 * 1e-3,
        _ => 0.0,
    };
    r.run(20, f);
    assert_eq!(r.rack.path(6, 0), Path::Deferred);
    assert_eq!(r.rack.path(6, 1), Path::Deferred);
    let mut prev = [0.0f32; 2];
    for n in 0..4 {
        let pre_in = [2, 3].map(|ch| r.last(StripRef::Ch(ch), tap::POST_EQ));
        r.run(1, f);
        for (k, ch) in [2u8, 3].into_iter().enumerate() {
            let out = r.last(StripRef::Ch(ch), tap::PRE);
            // output of this block = +6 dB x the insert input of the previous block
            assert!(
                (out - db(6.0) * pre_in[k]).abs() < 1e-5,
                "ch {} block {n}: {out} vs {}",
                ch + 1,
                pre_in[k]
            );
            assert_ne!(out, prev[k]);
            prev[k] = out;
        }
    }
    let want = Registry::max_latency(number("GEQ"), 48_000.0, BLOCK) + BLOCK;
    assert_eq!(r.insert_latency(StripRef::Ch(2)), want);
    assert_eq!(r.insert_latency(StripRef::Ch(3)), want);
}

#[test]
fn main_lr_owns_both_halves() {
    let mut r = rig();
    for l in [
        "/ch/01/mix ON +0.0 ON -100 OFF -oo",
        "/ch/02/mix ON +0.0 ON +100 OFF -oo",
        "/fx/8 GEQ2",
        "/fx/8/par/32 -6.0",
        "/fx/8/par/64 6.0",
        "/main/st/insert ON POST FX8L",
    ] {
        r.line(l);
    }
    r.run(20, |ch, _| [0.5, 0.25, 0.0][ch.min(2)]);
    assert_eq!(r.rack.owner(7, 0), Some(StripRef::Main));
    assert_eq!(r.rack.owner(7, 1), Some(StripRef::Main));
    let main = r.c.topology().main;
    let p = |t, c| {
        *r.c.port(Port::node(main, tap::stereo(t, c)))
            .last()
            .unwrap()
    };
    for (c, g) in [(0, -6.0), (1, 6.0)] {
        let (i, o) = (p(tap::POST_EQ, c), p(tap::PRE, c));
        assert!(i.abs() > 1e-3, "main {c} carries signal");
        assert!((o / i - db(g)).abs() < 1e-5, "main {c}: {o} / {i}");
    }
}

#[test]
fn doubly_claimed_half_goes_to_the_lowest_insert() {
    let mut r = rig();
    for l in [
        "/fx/5 GEQ",
        "/fx/5/par/32 6.0",
        "/ch/10/insert ON POST FX5L",
        "/ch/09/insert ON POST FX5L",
    ] {
        r.line(l);
    }
    r.run(20, |ch, _| if ch == 8 || ch == 9 { 0.3 } else { 0.0 });
    assert_eq!(r.rack.owner(4, 0), Some(StripRef::Ch(8)));
    let (a, b) = (StripRef::Ch(8), StripRef::Ch(9));
    assert!((r.last(a, tap::PRE) / r.last(a, tap::POST_EQ) - db(6.0)).abs() < 1e-5);
    assert_eq!(
        r.last(b, tap::PRE),
        r.last(b, tap::POST_EQ),
        "ch 10 passes dry"
    );
    // the owner lets go: ch 10 takes over (fading in)
    r.line("/ch/09/insert ON POST OFF");
    r.run(20, |ch, _| if ch == 8 || ch == 9 { 0.3 } else { 0.0 });
    assert_eq!(r.rack.owner(4, 0), Some(StripRef::Ch(9)));
    assert!((r.last(b, tap::PRE) / r.last(b, tap::POST_EQ) - db(6.0)).abs() < 1e-5);
}

#[test]
fn insert_wins_over_send_source_and_slots_5_8_reject_send_types() {
    let mut r = rig();
    for l in [
        "/fx/1 GEQ",
        "/fx/1/source MIX1 MIX1",
        "/ch/01/insert ON POST FX1L",
    ] {
        r.line(l);
    }
    r.run(10, |_, _| 0.2);
    assert_eq!(r.rack.mode(0), SlotMode::Insert);
    assert!(r.fx_out(0, 0).iter().all(|&v| v == 0.0));
    // the store maps slot 5-8 enum lists: HALL is not a token of /fx/5/type
    assert!(r.st.apply_line("/fx/5 HALL", ORIGIN_LOCAL).is_err());
    // a direct selection of a type the slot does not offer is rejected by the rack
    let before = r.rack.selected_type(4);
    r.rack.select(4, number("HALL"));
    assert_eq!(r.rack.rejected(4), 1);
    assert_eq!(r.rack.selected_type(4), before);
    r.rack.select(4, 999);
    assert_eq!(r.rack.rejected(4), 2);
    // every slot 5-8 type is accepted
    for s in TypeSpec::all().iter().filter(|s| s.allowed_in(5)) {
        r.rack.select(4, s.number);
    }
    assert_eq!(r.rack.rejected(4), 2);
    assert_eq!(
        TypeSpec::all().iter().filter(|s| s.allowed_in(8)).count(),
        34
    );
}

#[test]
fn type_switch_on_a_running_insert_is_step_free() {
    let mut r = rig();
    for l in [
        "/fx/5 GEQ2",
        "/fx/5/par/32 12.0",
        "/ch/01/insert ON POST FX5L",
    ] {
        r.line(l);
    }
    let sine = |i: usize| 0.25 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / 48_000.0).sin();
    let mut y = Vec::new();
    for cy in 0..120 {
        if cy == 40 {
            r.line("/fx/5 DES2"); // stub: dry
        }
        if cy == 80 {
            r.line("/fx/5 GEQ2");
            r.line("/fx/5/par/32 12.0");
        }
        let base = r.c.engine().cycle() as usize * BLOCK;
        r.c.cycle(
            |ch, b| {
                for (i, x) in b.iter_mut().enumerate() {
                    *x = if ch == 0 { sine(base + i) } else { 0.0 };
                }
            },
            |_, _| {},
        );
        y.extend_from_slice(r.tap(StripRef::Ch(0), tap::PRE));
    }
    let fade = 120; // MIN_FADE_S at 48 kHz
    for sw in [40, 80] {
        let ex = x32_blocks::fx::harness::click_excess(&y, sw * BLOCK, 20 * BLOCK, fade, 1000);
        assert!(ex <= 0.0, "step at the switch in cycle {sw}: excess {ex}");
    }
    // the switch completed (the +12 dB level is back)
    let s = StripRef::Ch(0);
    let g = r
        .tap(s, tap::PRE)
        .iter()
        .fold(0.0f32, |m, v| m.max(v.abs()))
        / r.tap(s, tap::POST_EQ)
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()));
    assert!((g - db(12.0)).abs() < 0.05, "{g}");
}

#[test]
fn meters_and_geq_rta_feed() {
    let mut r = rig();
    let bank = Arc::new(LevelBank::new());
    r.c.set_meters(bank.clone());
    r.rack.attach_meters(bank.clone());
    for l in [
        "/fx/5 GEQ2",
        "/fx/5/par/32 6.0",
        "/ch/01/insert ON POST FX5L",
    ] {
        r.line(l);
    }
    r.run(10, |ch, _| if ch == 0 { 0.5 } else { 0.0 });
    // insert send / return peaks, GR word (GEQ: no reduction -> gain 1)
    assert!((bank.take(fx_cell(4, fx_word::SEND_L)) - 0.5).abs() < 1e-3);
    let ret = bank.take(fx_cell(4, fx_word::RTN_L));
    assert!((ret - 0.5 * db(6.0)).abs() < 1e-3, "{ret}");
    assert_eq!(bank.get(fx10_cell(4, 0)), 1.0);
    // RTA: GEQ in FX 5 half A, PRE then POST; the rack is the only producer
    let feed = bank.rta();
    for (post, want) in [(false, 0.5), (true, 0.5 * db(6.0))] {
        feed.request(Some(RtaSel::new(src::GEQ + 2 * 4, post).unwrap()));
        r.run(2, |ch, _| if ch == 0 { 0.5 } else { 0.0 });
        let mut rd = RtaReader::at_end(feed);
        let w0 = feed.written();
        r.run(3, |ch, _| if ch == 0 { 0.5 } else { 0.0 });
        assert_eq!(feed.written() - w0, 3 * BLOCK as u64, "one block per cycle");
        let mut buf = [0.0f32; 3 * BLOCK];
        assert_eq!(rd.read(feed, &mut buf), 3 * BLOCK);
        assert!(
            buf.iter().all(|&v| (v - want).abs() < 1e-5),
            "post {post}: {} vs {want}",
            buf[0]
        );
    }
}
