//! Laws and composer unit tests (audio-level and Rivers.scn tests: `tests/mix.rs`).

use std::collections::HashMap;

use x32_model::ParamStore;

use super::law::*;
use crate::graph::{NodeIo, ProcessCtx, Processor};
use crate::params::console_map::bind_console;
use crate::params::{ParamMsg, ParamPipeline, PipelineConfig, ProcessorAccess};
use crate::strip::{block, param, tap};
use crate::topology::{self, Placeholders, Topology};
use crate::NodeId;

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

struct Rig {
    st: ParamStore,
    pl: ParamPipeline,
    p: Procs,
    t: Topology,
}

impl Rig {
    fn new() -> Self {
        let st = x32_model::power_on();
        let (g, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
        let mut pl = ParamPipeline::new(g.num_nodes(), Vec::new(), PipelineConfig::default());
        pl.attach(&st, bind_console(&t).unwrap()).unwrap();
        let mut p = Procs((0..g.num_nodes()).map(|_| Rec::default()).collect());
        pl.sync_all(&st, &mut p);
        Rig { st, pl, p, t }
    }
    fn set(&mut self, lines: &[&str]) {
        for l in lines {
            self.st
                .apply_line(l, 1)
                .unwrap_or_else(|e| panic!("{l}: {e}"));
        }
        while self.pl.apply(&mut self.p).changes > 0 {}
    }
    fn get(&self, n: NodeId, p: u16) -> f32 {
        self.p.0[n.index()].0[&p]
    }
    fn send(&self, n: NodeId, input: u16) -> f32 {
        self.get(n, param::SEND + input)
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

/// Fader positions are quantised to 1024 steps (`+0.0` is step 767 = -0.01 dB).
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-3 * b.abs().max(1.0)
}

#[test]
fn fader_taper_is_the_x32_law() {
    // 4-segment law [O appendix]: dB from the position, gain 10^(dB/20)
    let s = x32_model::Schema::get();
    let (_, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let map = bind_console(&t).unwrap();
    let id = s.lookup_param("/ch/01/mix/fader").unwrap();
    let law = |i: i32| -> f32 {
        let f = i as f32 / 1023.0;
        if i == 0 {
            return 0.0;
        }
        let db = if f >= 0.5 {
            40.0 * f - 30.0
        } else if f >= 0.25 {
            80.0 * f - 50.0
        } else if f >= 0.0625 {
            160.0 * f - 70.0
        } else {
            480.0 * f - 90.0
        };
        10f32.powf(db / 20.0)
    };
    for i in [
        0, 1, 32, 64, 65, 200, 255, 256, 511, 512, 767, 768, 900, 1023,
    ] {
        let g = map.mix_value(id, i).unwrap();
        let w = law(i);
        // the store rounds dB to its display step (0.1 dB) at most
        assert!((g - w).abs() <= w * 0.012 + 1e-7, "step {i}: {g} vs {w}");
    }
    assert_eq!(map.mix_value(id, 0), Some(0.0));
    assert!(close(map.mix_value(id, 1023).unwrap(), 10f32.powf(0.5)));
    // send levels: 161 steps, same law
    let lv = s.lookup_param("/ch/01/mix/01/level").unwrap();
    assert!(close(map.mix_value(lv, 120).unwrap(), 1.0)); // 0 dB at 0.75
    assert_eq!(map.mix_value(lv, 0), Some(0.0));
    assert!(close(db_gain(0.0), 1.0) && db_gain(-144.0) == 0.0);
}

#[test]
fn pan_law_is_constant_power_minus_3db() {
    let (l, r) = PAN_LAW.gains(0.0);
    assert!(close(l, r) && close(20.0 * l.log10(), -3.0103));
    assert_eq!(PAN_LAW.gains(-100.0), (1.0, 0.0));
    assert_eq!(PAN_LAW.gains(100.0), (0.0, 1.0));
    for p in (-100..=100).step_by(2) {
        let (l, r) = PAN_LAW.gains(p as f32);
        assert!(close(l * l + r * r, 1.0), "{p}");
        let (l2, r2) = PAN_LAW.gains(-p as f32);
        assert!(close(l, r2) && close(r, l2));
    }
    let (l, r) = PAN_LAW.gains(-50.0);
    assert!(close(l, (3.0 * std::f32::consts::PI / 8.0).sin()) && l > r);
    // main balance: unity at centre, far side constant-power taper
    assert_eq!(MAIN_BALANCE_LAW.gains(0.0), (1.0, 1.0));
    let (l, r) = MAIN_BALANCE_LAW.gains(50.0);
    assert!(
        r == 1.0
            && close(
                l,
                std::f32::consts::SQRT_2 * (3.0 * std::f32::consts::PI / 8.0).cos()
            )
    );
    assert_eq!(MAIN_BALANCE_LAW.gains(100.0).0, 0.0);
    // LCR
    assert_eq!(lcr_gains(0.0), (0.0, 1.0, 0.0));
    assert_eq!(lcr_gains(-100.0), (1.0, 0.0, 0.0));
    assert_eq!(lcr_gains(100.0), (0.0, 0.0, 1.0));
    let (l, c, r) = lcr_gains(-50.0);
    assert!(close(l, c) && r == 0.0 && close(l * l + c * c, 1.0));
}

#[test]
fn strip_pan_and_assigns_follow_the_laws() {
    let mut r = Rig::new();
    r.set(&["/ch/05/mix ON +0.0 ON -50 ON -6.0"]);
    let ch = r.t.inputs[4];
    let (wl, wr) = PAN_LAW.gains(-50.0);
    assert!(near(r.get(ch, param::FADER), 1.0));
    assert_eq!(r.get(ch, param::MUTE), 0.0);
    assert!(close(r.get(ch, param::PAN_L), wl) && close(r.get(ch, param::PAN_R), wr));
    let (l, rr) = Topology::main_send_strip(4);
    assert_eq!((r.send(r.t.main, l), r.send(r.t.main, rr)), (1.0, 1.0));
    let mc = r.send(r.t.mc, Topology::mc_send_strip(4));
    assert!(close(mc, db_gain(-6.0)), "{mc}");
    // main balance
    r.set(&["/main/st/mix ON +0.0 +50"]);
    assert_eq!(r.get(r.t.main, param::PAN_R), 1.0);
    assert!(r.get(r.t.main, param::PAN_L) < 1.0);
}

#[test]
fn lcr_mode_pans_across_left_centre_right() {
    let mut r = Rig::new();
    r.set(&[
        "/config/mono LCR OFF",
        "/ch/01/mix ON +0.0 ON +0 ON +0.0",
        "/bus/03/mix ON +0.0 ON -50 ON -6.0",
    ]);
    let ch = r.t.inputs[0];
    let mc = |r: &Rig, i| r.send(r.t.mc, i);
    // centre: C only
    assert_eq!(
        (r.get(ch, param::PAN_L), r.get(ch, param::PAN_R)),
        (0.0, 0.0)
    );
    assert!(close(mc(&r, Topology::mc_send_strip(0)), 1.0));
    // hard left: L only
    r.set(&["/ch/01/mix/pan -100"]);
    assert_eq!(
        (r.get(ch, param::PAN_L), r.get(ch, param::PAN_R)),
        (1.0, 0.0)
    );
    assert_eq!(mc(&r, Topology::mc_send_strip(0)), 0.0);
    // +50: C and R at -3 dB
    r.set(&["/ch/01/mix/pan +50"]);
    let (_, c, rr) = lcr_gains(50.0);
    assert!(close(r.get(ch, param::PAN_R), rr) && r.get(ch, param::PAN_L) == 0.0);
    assert!(close(mc(&r, Topology::mc_send_strip(0)), c));
    // bus: centre leg scaled by mlevel
    let b = r.t.buses[2];
    let (l, c, _) = lcr_gains(-50.0);
    assert!(close(r.get(b, param::PAN_L), l));
    assert!(close(mc(&r, Topology::mc_send_bus(2)), c * db_gain(-6.0)));
    // only one assign: plain LR pan law / plain mlevel
    r.set(&["/ch/01/mix/mono OFF", "/ch/01/mix/pan +0"]);
    let (pl, pr) = PAN_LAW.gains(0.0);
    assert!(close(r.get(ch, param::PAN_L), pl) && close(r.get(ch, param::PAN_R), pr));
    assert_eq!(mc(&r, Topology::mc_send_strip(0)), 0.0);
    // back to LR+M: the M/C send is independent of the pan
    r.set(&[
        "/config/mono LR+M OFF",
        "/ch/01/mix/mono ON",
        "/ch/01/mix/pan -100",
    ]);
    assert!(close(mc(&r, Topology::mc_send_strip(0)), 1.0));
    assert_eq!(r.get(ch, param::PAN_L), 1.0);
}

#[test]
fn sends_taps_and_linked_bus_pairs() {
    let mut r = Rig::new();
    let bus = |r: &Rig, b: usize, s: usize, t: u32| r.send(r.t.buses[b], Topology::bus_send(s, t));
    r.set(&[
        "/ch/02/mix ON +0.0 ON +0 OFF -oo",
        "/ch/02/mix/01 ON +0.0 -50 PRE 0",
        "/ch/02/mix/02 ON -6.0",
        "/ch/02/mix/03 ON -6.0 +0 EQ-> 0",
    ]);
    // unlinked: each send its own level, the odd send's tap
    assert!(close(bus(&r, 0, 1, tap::PRE), 1.0));
    assert!(close(bus(&r, 1, 1, tap::PRE), db_gain(-6.0)));
    assert_eq!(bus(&r, 0, 1, tap::POST), 0.0);
    assert!(close(bus(&r, 2, 1, tap::POST_EQ), db_gain(-6.0)));
    // linked 1-2: odd send level + pan for both sides, even send ignored
    r.set(&["/config/buslink ON OFF OFF OFF OFF OFF OFF OFF"]);
    let (pl, pr) = PAN_LAW.gains(-50.0);
    assert!(close(bus(&r, 0, 1, tap::PRE), pl));
    assert!(close(bus(&r, 1, 1, tap::PRE), pr));
    r.set(&["/ch/02/mix/02 ON -30.0"]);
    assert!(close(bus(&r, 1, 1, tap::PRE), pr));
    // panFollow: the channel's LR pan
    r.set(&["/ch/02/mix/pan +100", "/ch/02/mix/01/panFollow 1"]);
    assert_eq!(
        (bus(&r, 0, 1, tap::PRE), bus(&r, 1, 1, tap::PRE)),
        (0.0, 1.0)
    );
    // tap change zeroes the old tap
    r.set(&["/ch/02/mix/01/type POST"]);
    assert_eq!(bus(&r, 1, 1, tap::PRE), 0.0);
    assert_eq!(bus(&r, 1, 1, tap::POST), 1.0);
    // GRP: post-pan legs at unity (level ignored) into the linked pair, POST when unlinked
    r.set(&[
        "/ch/02/mix/01 ON -20.0 +0 GRP 0",
        "/ch/02/mix/03 ON -20.0 +0 GRP 0",
        "/ch/02/mix/04 ON -20.0",
    ]);
    assert_eq!((bus(&r, 0, 1, tap::L), bus(&r, 1, 1, tap::R)), (1.0, 1.0));
    assert_eq!(
        (bus(&r, 0, 1, tap::POST), bus(&r, 0, 1, tap::R)),
        (0.0, 0.0)
    );
    assert_eq!(
        (bus(&r, 2, 1, tap::POST), bus(&r, 3, 1, tap::POST)),
        (1.0, 1.0)
    );
    // send off
    r.set(&["/ch/02/mix/01/on OFF"]);
    assert_eq!((bus(&r, 0, 1, tap::L), bus(&r, 1, 1, tap::R)), (0.0, 0.0));
}

#[test]
fn matrix_sends_and_links() {
    let mut r = Rig::new();
    let m = |r: &Rig, k: usize, i: u16| r.send(r.t.matrices[k], i);
    r.set(&[
        "/bus/05/mix/01 ON -6.0 -100 PRE 0",
        "/bus/05/mix/03 ON +0.0 +0 POST 0",
        "/main/st/mix/05 ON +0.0 +0 POST 0",
        "/main/st/mix/03 ON +0.0 +0 EQ-> 0",
        "/main/m/mix/01 ON +0.0 +0 IN/LC 0",
        "/config/mtxlink OFF OFF ON",
    ]);
    // bus 5 -> mtx 1 (unlinked): PRE at -6 dB, pan ignored
    assert!(close(
        m(&r, 0, Topology::mtx_send_bus(4, tap::PRE)),
        db_gain(-6.0)
    ));
    // main LR -> mtx 3 (unlinked): (L + R) / 2 at EQ->
    let (l, rr) = (
        Topology::mtx_send_main(tap::POST_EQ, 0),
        Topology::mtx_send_main(tap::POST_EQ, 1),
    );
    assert_eq!(
        (m(&r, 2, l), m(&r, 2, rr)),
        (STEREO_TO_MONO, STEREO_TO_MONO)
    );
    // main LR -> linked mtx 5/6: L -> 5, R -> 6 at unity (balance centre)
    let (l, rr) = (
        Topology::mtx_send_main(tap::POST, 0),
        Topology::mtx_send_main(tap::POST, 1),
    );
    assert_eq!((m(&r, 4, l), m(&r, 4, rr)), (1.0, 0.0));
    assert_eq!((m(&r, 5, l), m(&r, 5, rr)), (0.0, 1.0));
    // M/C -> mtx 1 IN/LC
    assert_eq!(m(&r, 0, Topology::mtx_send_mc(tap::IN)), 1.0);
    // linked mtx 1/2: bus 5's odd send pan -100 -> mtx 1 only
    r.set(&["/config/mtxlink ON OFF ON"]);
    assert!(close(
        m(&r, 0, Topology::mtx_send_bus(4, tap::PRE)),
        db_gain(-6.0)
    ));
    assert_eq!(m(&r, 1, Topology::mtx_send_bus(4, tap::PRE)), 0.0);
}

#[test]
fn effective_mute_mutes_post_and_every_send() {
    let mut r = Rig::new();
    r.set(&[
        "/ch/03/mix ON +0.0 ON +0 ON +0.0",
        "/ch/03/mix/01 ON +0.0 +0 IN/LC 0",
        "/ch/03/grp %00000100 %000010",
        "/dca/3 ON -6.0",
    ]);
    let ch = r.t.inputs[2];
    let bus1 = |r: &Rig| r.send(r.t.buses[0], Topology::bus_send(2, tap::IN));
    assert_eq!((r.get(ch, param::MUTE), bus1(&r)), (0.0, 1.0));
    assert!(near(r.get(ch, param::FADER), db_gain(-6.0))); // DCA offsets the fader
    for (on, off) in [
        (
            "/config/mute ON ON OFF OFF OFF OFF",
            "/config/mute OFF OFF OFF OFF OFF OFF",
        ),
        ("/dca/3 OFF -6.0", "/dca/3 ON -6.0"),
        ("/ch/03/mix/on OFF", "/ch/03/mix/on ON"),
    ] {
        r.set(&[on]);
        assert_eq!(r.get(ch, param::MUTE), 1.0, "{on}");
        assert_eq!(bus1(&r), 0.0, "{on}");
        let (l, _) = Topology::main_send_strip(2);
        assert_eq!(r.send(r.t.main, l), 0.0);
        assert_eq!(r.send(r.t.mc, Topology::mc_send_strip(2)), 0.0);
        r.set(&[off]);
        assert_eq!((r.get(ch, param::MUTE), bus1(&r)), (0.0, 1.0), "{off}");
    }
}

/// X037: every send gain into a bus / matrix is mirrored to its odd/even partner's `PAIR_SEND`
/// (the partner recomputes this side's sum for linked detection) and the link flags reach the
/// bus / matrix nodes as `LINK_PAIR`.
#[test]
fn bus_and_matrix_partner_sums_and_link_flags() {
    use crate::topology::StripRef;
    let mut r = Rig::new();
    r.set(&[
        "/ch/03/mix ON 0.0 OFF +0 OFF -oo",
        "/ch/03/mix/05 ON -6.0 +0 POST 0",
        "/bus/05/mix ON 0.0 OFF +0 OFF -oo",
        "/bus/05/mix/04 ON -6.0",
        "/bus/05/mix/03 ON -oo +0 PRE 0",
    ]);
    let (b5, b6) = (r.t.strip(StripRef::Bus(4)), r.t.strip(StripRef::Bus(5)));
    let i = Topology::bus_send(2, tap::POST);
    let g = r.send(b5, i);
    assert!(near(g, 0.5012), "{g}");
    assert_eq!(r.get(b6, param::PAIR_SEND + i), g);
    assert_eq!(r.get(b5, param::PAIR_SEND + i), r.send(b6, i));
    let (m3, m4) = (r.t.strip(StripRef::Mtx(2)), r.t.strip(StripRef::Mtx(3)));
    let j = Topology::mtx_send_bus(4, tap::PRE);
    assert!(near(r.send(m4, j), 0.5012));
    assert_eq!(r.get(m3, param::PAIR_SEND + j), r.send(m4, j));
    for n in [b5, b6, m3, m4] {
        assert_eq!(r.get(n, param::LINK_PAIR), 0.0);
    }
    r.set(&["/config/buslink/5-6 ON", "/config/mtxlink/3-4 ON"]);
    for n in [b5, b6, m3, m4] {
        assert_eq!(r.get(n, param::LINK_PAIR), 1.0);
    }
    assert_eq!(r.get(r.t.strip(StripRef::Bus(0)), param::LINK_PAIR), 0.0);
    // linked: the odd send feeds the pair (pan law), both sides' sums mirrored
    assert_eq!(r.get(b6, param::PAIR_SEND + i), r.send(b5, i));
    assert_eq!(r.get(b5, param::PAIR_SEND + i), r.send(b6, i));
}
