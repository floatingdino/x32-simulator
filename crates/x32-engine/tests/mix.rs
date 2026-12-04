//! X036 acceptance: the mix (fader, pan, sends with taps, bus / matrix links, LR, M/C, LCR,
//! matrices, effective mute) against an independent reference of the X32 rules
//! (`common/mixref.rs`), on `fixtures/Rivers.scn` and on targeted setups, at the parameter level
//! (composer output) and at the audio level (bus / main / matrix sums of known DC inputs).

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::mixref::{MixRef, TAPS};
use x32_engine::graph::{NodeIo, Port, ProcessCtx, Processor};
use x32_engine::params::console_map::{bind_console, strip_prefix};
use x32_engine::params::{ParamMsg, ParamPipeline, PipelineConfig, ProcessorAccess};
use x32_engine::routing::addr::{mute_strip, MUTE_STRIPS};
use x32_engine::routing::{RoutingControl, RoutingTable};
use x32_engine::strip::{block, param, tap};
use x32_engine::swap::TableSender;
use x32_engine::topology::{
    self, Placeholders, StripRef, Topology, BUSES, CHANNELS, INPUT_STRIPS, MATRICES, OUT_LOCAL,
    OUT_REC,
};
use x32_engine::{Console, ConsoleConfig, EngineConfig, NodeId};
use x32_model::ParamStore;

fn rivers_lines() -> Vec<String> {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    let text = std::fs::read_to_string(p).expect("fixtures/Rivers.scn");
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn set(st: &ParamStore, lines: &[&str]) {
    for l in lines {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
}

fn rivers() -> ParamStore {
    let st = x32_model::power_on();
    for l in rivers_lines() {
        st.apply_line(&l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    st
}

fn close(a: f32, b: f32, what: &str) {
    assert!(
        (a - b).abs() <= 1e-5 + 1e-4 * b.abs(),
        "{what}: got {a}, want {b}"
    );
}

// ---------------------------------------------------------------------------------------------
// parameter level

#[derive(Default)]
struct Rec(HashMap<u16, f32>);
impl Processor for Rec {
    fn process(&mut self, _: &ProcessCtx, _: &mut NodeIo<'_>) {}
    fn set_param(&mut self, m: &ParamMsg) {
        if let ParamMsg::Set {
            block: block::MIX,
            param,
            value,
        } = *m
        {
            self.0.insert(param, value);
        }
    }
}
struct Procs(Vec<Rec>);
impl ProcessorAccess for Procs {
    fn processor(&mut self, id: NodeId) -> &mut dyn Processor {
        &mut self.0[id.index()]
    }
    fn num_nodes(&self) -> usize {
        self.0.len()
    }
}

/// Every gain the composer emits for Rivers (as saved, then with all DCAs and a mute group
/// switched, then in LCR mode) equals the reference, and the strip mute equals the routing's
/// `+M` mute for all 72 strips.
#[test]
fn rivers_composer_matches_reference_and_routing_mutes() {
    let st = x32_model::power_on();
    let (g, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let mut pl = ParamPipeline::new(g.num_nodes(), Vec::new(), PipelineConfig::default());
    pl.attach(&st, bind_console(&t).unwrap()).unwrap();
    let mut p = Procs((0..g.num_nodes()).map(|_| Rec::default()).collect());
    pl.sync_all(&st, &mut p);
    let rc = RoutingControl::new(t.clone(), TableSender::new(RoutingTable::silent()));
    let lines = rivers_lines();
    set(&st, &lines.iter().map(String::as_str).collect::<Vec<_>>());

    let steps: [&[&str]; 7] = [
        &[],
        &[
            "/dca/1 ON",
            "/dca/2 ON",
            "/dca/3 ON",
            "/dca/4 ON",
            "/dca/5 ON",
            "/dca/7 ON",
            "/dca/8 ON",
        ],
        &[
            "/config/mute ON OFF OFF OFF OFF OFF",
            "/ch/05/grp %00000001 %000001",
        ],
        &[
            "/config/mono LCR OFF",
            "/ch/01/mix/mono ON",
            "/bus/03/mix ON +0.0 ON -30 ON -3.0",
        ],
        // X065: M/C depends on main LR (fader like a DCA, main mute mutes M/C)
        &[
            "/config/mono LCR ON",
            "/main/m/mix ON -6.0",
            "/main/st/mix OFF -3.0 +0",
        ],
        &["/main/st/mix ON -3.0 +0"],
        &["/config/mono LCR OFF"],
    ];
    for (k, lines) in steps.iter().enumerate() {
        set(&st, lines);
        while pl.apply(&mut p).changes > 0 {}
        let r = MixRef(&st);
        let get = |n: NodeId, prm: u16| p.0[n.index()].0[&prm];
        let mutes = rc.config(&st).muted;
        let mut audible_sends = 0;
        for (i, &routing_muted) in mutes.iter().enumerate().take(MUTE_STRIPS) {
            let s = mute_strip(i);
            let pre = strip_prefix(s);
            let node = t.strip(s);
            let ctx = format!("step {k} {pre}");
            // one effective mute: composer == routing +M == reference
            assert_eq!(get(node, param::MUTE) == 1.0, routing_muted, "{ctx}");
            assert_eq!(routing_muted, r.muted(&pre), "{ctx}");
            let fader = r.fader(&pre);
            close(get(node, param::FADER), fader, &format!("{ctx} fader"));
            let mono_strip = i < INPUT_STRIPS + BUSES;
            if mono_strip {
                let (l, rr, c) = r.legs(&pre);
                close(get(node, param::PAN_L), l, &format!("{ctx} pan L"));
                close(get(node, param::PAN_R), rr, &format!("{ctx} pan R"));
                let live = !r.muted(&pre) as u8 as f32;
                let st_on = r.on(&format!("{pre}/mix/st")) as u8 as f32 * live;
                let ((ml, mr), mc) = match s {
                    StripRef::Bus(b) => (
                        Topology::main_send_bus(b as usize),
                        Topology::mc_send_bus(b as usize),
                    ),
                    _ => (Topology::main_send_strip(i), Topology::mc_send_strip(i)),
                };
                close(get(t.main, param::SEND + ml), st_on, &format!("{ctx} LR"));
                close(get(t.main, param::SEND + mr), st_on, &format!("{ctx} LR"));
                let mono = if r.on(&format!("{pre}/mix/mono")) {
                    r.gain(&format!("{pre}/mix/mlevel")) * c * live
                } else {
                    0.0
                };
                close(get(t.mc, param::SEND + mc), mono, &format!("{ctx} M/C"));
            }
            if i < INPUT_STRIPS {
                for (b, item) in t.buses.iter().enumerate().take(BUSES) {
                    let want = r.send(&pre, "bus", b);
                    for (tp, &w) in want.iter().enumerate() {
                        let got = get(*item, param::SEND + Topology::bus_send(i, tp as u32));
                        close(got, w, &format!("{ctx} -> bus {} tap {tp}", b + 1));
                        audible_sends += (got > 0.0) as usize;
                    }
                }
            }
            if matches!(s, StripRef::Bus(_) | StripRef::Mc) {
                for (m, item) in t.matrices.iter().enumerate().take(MATRICES) {
                    let want = r.send(&pre, "mtx", m);
                    for (tp, &w) in want.iter().enumerate().take(5) {
                        let input = match s {
                            StripRef::Bus(b) => Topology::mtx_send_bus(b as usize, tp as u32),
                            _ => Topology::mtx_send_mc(tp as u32),
                        };
                        let got = get(*item, param::SEND + input);
                        close(got, w, &format!("{ctx} -> mtx {} tap {tp}", m + 1));
                    }
                }
            }
        }
        if k == 1 {
            assert!(audible_sends > 200, "{audible_sends}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// audio level

fn console() -> Console {
    Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..Default::default()
    })
    .unwrap()
}

/// DC per card input (= channel, passthrough routing).
fn dc(k: usize) -> f32 {
    0.01 * (k + 1) as f32
}

fn run(c: &mut Console, cycles: usize, input: impl Fn(usize) -> f32) {
    for _ in 0..cycles {
        c.cycle(|ch, b| b.fill(input(ch)), |_, _| {});
    }
}

fn level(c: &Console, p: Port) -> f32 {
    let x = c.port(p);
    let v = x[x.len() - 1];
    assert!(
        x.iter().all(|&y| (y - v).abs() <= 1e-6 * v.abs().max(1.0)),
        "not settled"
    );
    v
}

/// The input sum (tap `IN/LC`, blocks are Bypass) of every bus, main L/R, M/C and matrix equals
/// the reference send gains applied to the measured source taps, for Rivers with all DCAs on
/// (and FX returns silenced so only channel DC reaches the busses).
#[test]
fn rivers_send_layout_bus_sums() {
    let st = rivers();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    set(
        &st,
        &[
            "/dca/1 ON",
            "/dca/2 ON",
            "/dca/3 ON",
            "/dca/4 ON",
            "/dca/5 ON",
            "/dca/7 ON",
            "/dca/8 ON",
            "/fx/1/source INS INS",
            "/fx/2/source INS INS",
            "/fx/3/source INS INS",
            "/fx/4/source INS INS",
        ],
    );
    run(&mut c, 6, dc);
    let r = MixRef(&st);
    let tap_of = |i: usize, tp: u32| level(&c, Port::node(t.inputs[i], tp));

    // channel taps: Bypass blocks -> IN..PRE = the DC, POST = DC x fader x DCA (muted: 0)
    for k in 0..CHANNELS {
        let pre = strip_prefix(StripRef::Ch(k as u8));
        close(tap_of(k, tap::PRE), dc(k), &pre);
        close(
            tap_of(k, tap::POST),
            dc(k) * r.post(&pre),
            &format!("{pre} POST"),
        );
    }
    let mut nonzero = 0;
    for (b, item) in t.buses.iter().enumerate().take(BUSES) {
        let mut want = 0.0;
        for i in 0..INPUT_STRIPS {
            let pre = strip_prefix(StripRef::input(i));
            let g = r.send(&pre, "bus", b);
            for (tp, &gain) in g.iter().enumerate().take(TAPS) {
                if gain != 0.0 {
                    want += gain * tap_of(i, tp as u32);
                }
            }
        }
        let got = level(&c, Port::node(*item, tap::IN));
        close(got, want, &format!("bus {}", b + 1));
        nonzero += (got.abs() > 1e-4) as usize;
    }
    assert!(nonzero >= 12, "{nonzero} busses carry signal");

    // main LR: channels' and busses' post-pan legs where assigned
    for (ch, leg) in [(0u32, tap::L), (1, tap::R)] {
        let mut want = 0.0;
        for i in 0..INPUT_STRIPS + BUSES {
            let s = mute_strip(i);
            let pre = strip_prefix(s);
            if r.on(&format!("{pre}/mix/st")) && !r.muted(&pre) {
                want += level(&c, Port::node(t.strip(s), leg));
            }
        }
        let got = level(&c, Port::node(t.main, tap::stereo(tap::IN, ch)));
        close(got, want, &format!("main {ch}"));
    }
    // matrices: bus, main LR and M/C taps (mtxlink 1-2, 5-6 in Rivers)
    for m in 0..MATRICES {
        let mut want = 0.0;
        for (b, item) in t.buses.iter().enumerate().take(BUSES) {
            let g = r.send(&strip_prefix(StripRef::Bus(b as u8)), "mtx", m);
            for (tp, &gain) in g.iter().enumerate().take(5) {
                want += gain * level(&c, Port::node(*item, tp as u32));
            }
        }
        let g = r.send("/main/m", "mtx", m);
        for (tp, &gain) in g.iter().enumerate().take(5) {
            want += gain * level(&c, Port::node(t.mc, tp as u32));
        }
        // main LR: Rivers sends POST at 0 dB, pan 0, into mtx 1/2 (linked) and the rest
        let mp = format!("/main/st/mix/{:02}", m / 2 * 2 + 1);
        let linked = m != 2 && m != 3;
        let own = if linked {
            mp.clone()
        } else {
            format!("/main/st/mix/{:02}", m + 1)
        };
        if r.on(&format!("{own}/on")) && !r.muted("/main/st") {
            let tp = r.raw(&format!("{mp}/type")) as u32;
            let lv = r.gain(&format!("{own}/level"));
            let (l, rr) = (
                level(&c, Port::node(t.main, tap::stereo(tp, 0))),
                level(&c, Port::node(t.main, tap::stereo(tp, 1))),
            );
            assert_eq!(r.float(&format!("{mp}/pan")), 0.0);
            want += lv
                * if !linked {
                    0.5 * (l + rr)
                } else if m % 2 == 0 {
                    l
                } else {
                    rr
                };
        }
        let got = level(&c, Port::node(t.matrices[m], tap::IN));
        close(got, want, &format!("mtx {}", m + 1));
    }
}

/// Hand-computed Rivers values: ch 7/8 (OH L/R, linked, pans -100/+100) into bus 1/2 (linked)
/// with send 01 at -4.3 dB PRE, send pans -100 / +100.
#[test]
fn rivers_overheads_reach_their_side_of_bus_1_2() {
    let st = rivers();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    // drums DCA (OFF in the scene); FX returns silenced (Bypass FX would feed bus 15 back)
    set(
        &st,
        &[
            "/dca/1 ON",
            "/fx/1/source INS INS",
            "/fx/2/source INS INS",
            "/fx/3/source INS INS",
            "/fx/4/source INS INS",
        ],
    );
    let only = |k: usize| move |ch: usize| if ch == k { 1.0 } else { 0.0 };
    let r = MixRef(&st);
    let g = r.gain("/ch/07/mix/01/level"); // -4.3 dB as stored (161-step level)
    assert!((g - 10f32.powf(-4.3 / 20.0)).abs() < 0.01);
    run(&mut c, 4, only(6)); // OH L
    close(
        level(&c, Port::node(t.buses[0], tap::IN)),
        g,
        "OH L -> bus 1",
    );
    close(
        level(&c, Port::node(t.buses[1], tap::IN)),
        0.0,
        "OH L -> bus 2",
    );
    run(&mut c, 4, only(7)); // OH R
    close(
        level(&c, Port::node(t.buses[0], tap::IN)),
        0.0,
        "OH R -> bus 1",
    );
    close(
        level(&c, Port::node(t.buses[1], tap::IN)),
        g,
        "OH R -> bus 2",
    );
    // ch 1 (kick): send 01 +3.3 dB PRE pan 0 into the linked pair: -3 dB each side
    run(&mut c, 4, only(0));
    let k = r.gain("/ch/01/mix/01/level") * std::f32::consts::FRAC_1_SQRT_2;
    close(
        level(&c, Port::node(t.buses[0], tap::IN)),
        k,
        "kick -> bus 1",
    );
    close(
        level(&c, Port::node(t.buses[1], tap::IN)),
        k,
        "kick -> bus 2",
    );
    // DCA 1 muted again: the kick leaves the monitor busses too (sends follow the mute)
    set(&st, &["/dca/1 OFF"]);
    run(&mut c, 3, only(0));
    close(
        level(&c, Port::node(t.buses[0], tap::IN)),
        0.0,
        "kick, DCA 1 muted",
    );
}

/// Pan law and LCR at the audio level: ch 1 at 1.0 into main LR and M/C.
#[test]
fn pan_law_and_lcr_audio() {
    let st = x32_model::power_on();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let one = |ch: usize| if ch == 0 { 1.0 } else { 0.0 };
    let main = |c: &Console| {
        (
            level(c, Port::node(t.main, tap::stereo(tap::IN, 0))),
            level(c, Port::node(t.main, tap::stereo(tap::IN, 1))),
            level(c, Port::node(t.mc, tap::IN)),
        )
    };
    // fader at +10 dB exactly (step 1023) -> use the channel fader 0 dB-ish via the gain itself
    set(&st, &["/ch/01/mix ON +10.0 ON +0 ON +0.0"]);
    let f = 10f32.powf(0.5);
    run(&mut c, 3, one);
    let (l, r, m) = main(&c);
    close(l, f * std::f32::consts::FRAC_1_SQRT_2, "C: L at -3 dB");
    close(r, l, "C: R = L");
    close(m, f, "LR+M: M/C at mlevel, post-fader, pan-independent");
    for p in [-100, -50, 30, 100] {
        set(&st, &[&format!("/ch/01/mix/pan {p}")]);
        run(&mut c, 3, one);
        let (l, r, m) = main(&c);
        let (wl, wr) = MixRef::pan(p as f32);
        close(l, f * wl, &format!("pan {p} L"));
        close(r, f * wr, &format!("pan {p} R"));
        close(m, f, &format!("pan {p} M/C"));
        close(l * l + r * r, f * f, &format!("pan {p} constant power"));
    }
    // LCR: L - C - R
    set(&st, &["/config/mono LCR OFF"]);
    for (p, want) in [
        (-100, (1.0, 0.0, 0.0)),
        (0, (0.0, 0.0, 1.0)),
        (100, (0.0, 1.0, 0.0)),
    ] {
        set(&st, &[&format!("/ch/01/mix/pan {p}")]);
        run(&mut c, 3, one);
        let (l, r, m) = main(&c);
        close(l, f * want.0, &format!("LCR {p} L"));
        close(r, f * want.1, &format!("LCR {p} R"));
        close(m, f * want.2, &format!("LCR {p} C"));
    }
    set(&st, &["/ch/01/mix/pan -50", "/ch/01/mix/mlevel -6.0"]);
    run(&mut c, 3, one);
    let (l, r, m) = main(&c);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    close(l, f * h, "LCR -50 L");
    close(r, 0.0, "LCR -50 R");
    close(m, f * h * 10f32.powf(-6.0 / 20.0), "LCR -50 C x mlevel");
}

/// A linked bus pair: the odd send's level and pan feed both sides; the even send is ignored;
/// `panFollow` takes the channel pan.
#[test]
fn linked_bus_pan_audio() {
    let st = x32_model::power_on();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let one = |ch: usize| if ch == 0 { 1.0 } else { 0.0 };
    let bus = |c: &Console| {
        (
            level(c, Port::node(t.buses[2], tap::IN)),
            level(c, Port::node(t.buses[3], tap::IN)),
        )
    };
    set(
        &st,
        &[
            "/ch/01/mix ON +0.0 ON -100 OFF -oo",
            "/ch/01/mix/03 ON +0.0 +50 PRE 0",
            "/ch/01/mix/04 ON -10.0",
        ],
    );
    run(&mut c, 3, one);
    close(bus(&c).0, 1.0, "unlinked odd");
    close(bus(&c).1, 10f32.powf(-0.5), "unlinked even: own level");
    set(&st, &["/config/buslink OFF ON OFF OFF OFF OFF OFF OFF"]);
    run(&mut c, 3, one);
    let (wl, wr) = MixRef::pan(50.0);
    close(bus(&c).0, wl, "linked L");
    close(bus(&c).1, wr, "linked R");
    close(bus(&c).0.powi(2) + bus(&c).1.powi(2), 1.0, "constant power");
    set(&st, &["/ch/01/mix/03/panFollow 1"]);
    run(&mut c, 3, one);
    assert_eq!(bus(&c), (1.0, 0.0), "panFollow: channel pan -100");
}

/// `+M` output taps and the strip's sends follow the same effective mute (mix/on, mute group,
/// DCA mute); `PRE` (without `+M`) keeps passing.
#[test]
fn mute_and_plus_m_taps_agree() {
    let st = rivers();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    // ch 5 (Tom, DCA 1, PRE sends to bus 1-12) on local outs 1-3: PRE+M, PRE, POST
    set(
        &st,
        &[
            "/outputs/main/01 30 PRE+M OFF",
            "/outputs/main/02 30 PRE OFF",
            "/outputs/main/03 30 POST OFF",
            "/config/routing PLAY",
            "/config/routing/OUT OUT1-4 OUT5-8 OUT9-12 OUT13-16",
            "/ch/05/mix ON -10.0 ON +0 OFF -oo",
        ],
    );
    let five = |ch: usize| if ch == 4 { 1.0 } else { 0.0 };
    let probe = |c: &Console| {
        let o = |k: usize| level(c, Port::node(t.output, (OUT_LOCAL + k) as u32));
        (o(0), o(1), o(2), level(c, Port::node(t.buses[4], tap::IN)))
    };
    let states: [(&str, bool); 7] = [
        ("/dca/1 OFF", true), // as saved: DCA 1 muted
        ("/dca/1 ON", false),
        ("/config/mute OFF OFF ON OFF OFF OFF", false), // ch 5 not in group 3
        ("/ch/05/grp %00000001 %000100", true),         // now it is
        ("/config/mute OFF OFF OFF OFF OFF OFF", false),
        ("/ch/05/mix/on OFF", true),
        ("/ch/05/mix/on ON", false),
    ];
    for (line, muted) in states {
        set(&st, &[line]);
        rc.refresh(&st);
        run(&mut c, 3, five);
        let (pre_m, pre, post, bus5) = probe(&c);
        assert_eq!(rc.config(&st).muted[4], muted, "{line}");
        close(pre, 1.0, &format!("{line}: PRE passes"));
        assert_eq!(pre_m == 0.0, muted, "{line}: PRE+M {pre_m}");
        assert_eq!(post == 0.0, muted, "{line}: POST {post}");
        assert_eq!(bus5 == 0.0, muted, "{line}: send to bus 5 {bus5}");
    }
}

/// `/outputs/main/NN/delay`: local out 1 delayed by the set time, other outputs not.
#[test]
fn local_output_delay() {
    let st = x32_model::power_on();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    set(
        &st,
        &[
            "/config/routing PLAY",
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
            "/outputs/main/01 26 IN/LC OFF",
            "/outputs/main/02 26 IN/LC OFF",
            "/outputs/main/01/delay ON 1.0",
        ],
    );
    rc.refresh(&st);
    let blk = c.block();
    let mut y1 = Vec::new();
    let mut y2 = Vec::new();
    for n in 0..4 {
        // an impulse at the start of block 2
        c.cycle(
            |ch, b| {
                b.fill(0.0);
                if ch == 0 && n == 2 {
                    b[0] = 1.0;
                }
            },
            |_, _| {},
        );
        y1.extend_from_slice(c.port(Port::node(t.output, OUT_LOCAL as u32)));
        y2.extend_from_slice(c.port(Port::node(t.output, OUT_LOCAL as u32 + 1)));
    }
    let at = |y: &[f32]| y.iter().position(|&v| v != 0.0);
    assert_eq!(at(&y2), Some(2 * blk));
    assert_eq!(at(&y1), Some(2 * blk + 48), "1.0 ms at 48 kHz");
    assert_eq!(y1[2 * blk + 48], 1.0);
}

/// X065 `/config/tape/gainL|gainR`: USB recorder input trim on `/outputs/rec`, ramped over one
/// block (no step), the other side untouched.
#[test]
fn usb_recorder_trim_ramps() {
    let st = x32_model::power_on();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    set(
        &st,
        &[
            "/config/routing PLAY",
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
            "/outputs/rec/01 26 IN/LC",
            "/outputs/rec/02 26 IN/LC",
        ],
    );
    rc.refresh(&st);
    let rec = |c: &Console, k: u32| c.port(Port::node(t.output, OUT_REC as u32 + k)).to_vec();
    run(&mut c, 4, |ch| if ch == 0 { 0.5 } else { 0.0 });
    assert!(rec(&c, 0).iter().all(|&v| (v - 0.5).abs() < 1e-6), "unity");
    set(&st, &["/config/tape/gainL 6.0"]);
    run(&mut c, 1, |ch| if ch == 0 { 0.5 } else { 0.0 });
    let y = rec(&c, 0);
    let want = 0.5 * 10f32.powf(6.0 / 20.0);
    let max_step = (want - 0.5) / y.len() as f32 + 1e-6;
    let mut prev = 0.5;
    for &v in &y {
        assert!(
            v >= prev - 1e-6 && v - prev <= max_step,
            "ramp {prev} -> {v}"
        );
        prev = v;
    }
    close(*y.last().unwrap(), want, "ramp end");
    run(&mut c, 1, |ch| if ch == 0 { 0.5 } else { 0.0 });
    assert!(rec(&c, 0).iter().all(|&v| (v - want).abs() < 1e-5), "+6 dB");
    assert!(
        rec(&c, 1).iter().all(|&v| (v - 0.5).abs() < 1e-6),
        "R untouched"
    );
}
