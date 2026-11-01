//! X023 routing: `fixtures/Rivers.scn` resolves to the expected per-channel sources and outputs
//! (the reference table in `docs/research/routing.md`), and the output taps / input sources
//! behave as resolved when audio runs through the console.

use std::time::Duration;

use x32_engine::graph::Port;
use x32_engine::routing::addr::Phys;
use x32_engine::routing::{Route, RoutingControl, RoutingTable};
use x32_engine::strip::{block, param, tap, Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::{
    Source, StripRef, Topology, EXT_BUS_FEEDBACK, EXT_FX_RETURN, OUT_AES, OUT_AES50A, OUT_AES50B,
    OUT_AUX, OUT_CARD, OUT_LOCAL, OUT_P16, OUT_REC,
};
use x32_engine::{Console, ConsoleConfig, EngineConfig, ProcessCtx};
use x32_model::ParamStore;

fn cfg() -> ConsoleConfig {
    ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    }
}

fn rivers() -> ParamStore {
    let st = ParamStore::new();
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    let text = std::fs::read_to_string(p).expect("fixtures/Rivers.scn");
    for l in text.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    st
}

fn set(st: &ParamStore, line: &str) {
    st.apply_line(line, 1)
        .unwrap_or_else(|e| panic!("{line}: {e}"));
}

/// Source of router output `j` as a [`Source`] and gain.
fn out(t: &RoutingTable, topo: &Topology, j: usize) -> Option<(Source, f32)> {
    let r = t.outputs[j];
    topo.sources().get(r.src as usize).map(|&s| (s, r.gain))
}

fn post(s: StripRef) -> Option<(Source, f32)> {
    Some((Source::tap(s, tap::POST), 1.0))
}

/// Rivers.scn input side (REC): `/config/routing/IN B1-8 B9-16 B17-24 UIN25-32 AUX1-4`,
/// `/config/userrout/in 81..112` (UIN25-32 = AES50-B 25-32), `/ch/24/config` source In28,
/// aux 1-6 = Aux 1-6 (local jacks), aux 7/8 = USB L/R. PLAY: `CARD1-8..CARD25-32`.
fn rivers_expected_inputs(play: bool) -> Vec<Phys> {
    let ch = |k: u8| {
        if play {
            Phys::Card(k)
        } else {
            Phys::Aes50B(k)
        }
    };
    let mut v: Vec<Phys> = (0..32u8)
        .map(|k| ch(if k == 23 { 27 } else { k }))
        .collect();
    v.extend((0..6).map(Phys::AuxIn));
    v.extend([Phys::Usb(0), Phys::Usb(1)]);
    v
}

#[test]
fn rivers_channel_sources_table() {
    let st = rivers();
    let mut c = Console::placeholder(cfg()).unwrap();
    let topo = c.topology().clone();
    let mut rc = RoutingControl::new(topo, c.take_routing().unwrap());
    assert!(rc.refresh(&st));
    assert!(!rc.refresh(&st), "unchanged config: no publish");
    for play in [false, true] {
        if play {
            set(&st, "/config/routing PLAY");
            assert!(rc.refresh(&st));
        }
        let want = rivers_expected_inputs(play);
        let t = rc.table();
        for (i, p) in want.iter().enumerate() {
            assert_eq!(t.input(i), Some(p.external()), "strip {i} (play {play})");
        }
    }
    // PLAY: the DAW's card tracks reach the channels; ch 24 plays card 28.
    for cy in 0..3 {
        c.cycle(|ch, b| b.fill(ch as f32 + 1.0), |_, _| {});
        if cy == 0 {
            continue;
        }
        let t = c.topology().clone();
        for k in 0..32 {
            let want = if k == 23 { 28.0 } else { k as f32 + 1.0 };
            assert_eq!(
                c.port(Port::node(t.inputs[k], tap::IN))[0],
                want,
                "ch{}",
                k + 1
            );
        }
    }
    // REC: channels hear AES50-B (silence unless a test signal is injected).
    set(&st, "/config/routing REC");
    assert!(rc.refresh(&st));
    c.input_mut(Phys::Aes50B(27)).fill(0.25);
    c.input_mut(Phys::Aes50B(4)).fill(-0.5);
    c.cycle(|ch, b| b.fill(ch as f32 + 1.0), |_, _| {});
    let t = c.topology().clone();
    let at = |k: usize| c.port(Port::node(t.inputs[k], tap::IN))[0];
    assert_eq!(at(23), 0.25);
    assert_eq!(at(4), -0.5);
    assert_eq!(at(0), 0.0);
    // aux 7/8 = USB player (test hook = aux source externals 6/7)
    c.aux_in_mut(7).fill(0.75);
    c.cycle(|_, b| b.fill(0.0), |_, _| {});
    assert_eq!(c.port(Port::node(t.inputs[39], tap::IN))[0], 0.75);
}

#[test]
fn rivers_outputs_table() {
    let st = rivers();
    let mut c = Console::placeholder(cfg()).unwrap();
    let topo = c.topology().clone();
    let mut rc = RoutingControl::new(topo.clone(), c.take_routing().unwrap());
    rc.refresh(&st);
    let t = rc.table().clone();
    let o = |j| out(&t, &topo, j);
    let src = |p| Some((Source::input(p), 1.0));
    // card out 1-32: CARD UIN1-8..UIN25-32 = user in 1-32 = AES50-B 1-32 (recording rig)
    for k in 0..32u8 {
        assert_eq!(o(OUT_CARD + k as usize), src(Phys::Aes50B(k)));
    }
    // local XLR out: OUT AUX/CR OUT13-16 OUT9-12 OUT13-16
    let main_src = [4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 22, 23, 20, 21]; // /outputs/main src
    let strip_of = |v: i32| match v {
        4..=19 => StripRef::Bus((v - 4) as u8),
        _ => StripRef::Mtx((v - 20) as u8),
    };
    let out_main = |k: usize| post(strip_of(main_src[k]));
    let aux_src = [
        StripRef::Mtx(4),
        StripRef::Mtx(5),
        StripRef::Bus(12),
        StripRef::Bus(13),
    ];
    for (k, &a) in aux_src.iter().enumerate() {
        assert_eq!(o(OUT_LOCAL + k), post(a), "XLR {}", k + 1);
        assert_eq!(o(OUT_LOCAL + 4 + k), out_main(12 + k), "XLR {}", k + 5);
        assert_eq!(o(OUT_LOCAL + 8 + k), out_main(8 + k), "XLR {}", k + 9);
        assert_eq!(o(OUT_LOCAL + 12 + k), out_main(12 + k), "XLR {}", k + 13);
    }
    // aux out 1-6: /outputs/aux src 24 25 16 17 0 0
    for (k, &a) in aux_src.iter().enumerate() {
        assert_eq!(o(OUT_AUX + k), post(a));
    }
    assert_eq!(o(OUT_AUX + 4), None);
    // AES50-A: OUT9-16 OUT1-8 OUT1-8 OUT9-16 P161-8 P169-16
    for k in 0..8 {
        assert_eq!(o(OUT_AES50A + k), out_main(8 + k));
        assert_eq!(o(OUT_AES50A + 8 + k), out_main(k));
        assert_eq!(o(OUT_AES50A + 32 + k), o(OUT_P16 + k));
        assert_eq!(o(OUT_AES50A + 40 + k), o(OUT_P16 + 8 + k));
    }
    // AES50-B: OUT1-8 OUT9-16 OUT9-16 OUT9-16 P161-8 P169-16
    for k in 0..8 {
        assert_eq!(o(OUT_AES50B + k), out_main(k));
        assert_eq!(o(OUT_AES50B + 24 + k), out_main(8 + k));
    }
    // P16: PRE+M of ch 25 26 27 28 1 2 7 8 9 17 11 10 15 24 23 29; Rivers mutes (mix/on OFF or a
    // muted DCA: /dca/N on=OFF for every DCA but 6 [I]) leave only ch 23 (Click) and ch 24 (MD),
    // which are in no muted DCA and switched on.
    let p16_ch = [25, 26, 27, 28, 1, 2, 7, 8, 9, 17, 11, 10, 15, 24, 23, 29];
    for (k, &ch) in p16_ch.iter().enumerate() {
        let (s, g) = o(OUT_P16 + k).unwrap();
        assert_eq!(
            s,
            Source::tap(StripRef::Ch(ch - 1), tap::PRE),
            "P16 {}",
            k + 1
        );
        let audible = ch == 23 || ch == 24;
        assert_eq!(
            g,
            if audible { 1.0 } else { 0.0 },
            "P16 {} (ch {ch})",
            k + 1
        );
    }
    // AES/EBU: main L/R POST; USB recorder: main L/R <-EQ
    for ch in 0..2u8 {
        let main = |t| Source::Tap {
            strip: StripRef::Main,
            tap: t,
            ch,
        };
        assert_eq!(o(OUT_AES + ch as usize), Some((main(tap::POST), 1.0)));
        assert_eq!(o(OUT_REC + ch as usize), Some((main(tap::PRE_EQ), 1.0)));
    }
    // unmute DCA 1 (Drums) and ch 1 Kick (on, DCA 1) comes back on P16 5
    set(&st, "/dca/1 ON");
    assert!(rc.refresh(&st));
    assert_eq!(rc.table().outputs[OUT_P16 + 4].gain, 1.0);
    assert_eq!(rc.table().outputs[OUT_P16].gain, 0.0); // ch 25: DCA 5 still muted
}

/// Multiplies by a fixed gain (makes the taps distinguishable).
struct Gain(f32);
impl StripBlock for Gain {
    fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        for c in 0..a.channels() {
            a.channel(c).iter_mut().for_each(|x| *x *= self.0);
        }
    }
}

/// Fresh store with ch 1 <- card 1 (PLAY), card out 1-16 <- Out 1-16, card out 17-24 <- user
/// out 1-8, local out 1-4 <- Out 1-4.
fn tap_console() -> (Console, ParamStore, RoutingControl) {
    let mut f = |_: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        match slot {
            Slot::Gate => Box::new(Gain(2.0)),
            Slot::Eq => Box::new(Gain(3.0)),
            Slot::Dyn => Box::new(Gain(5.0)),
            _ => Box::new(Bypass),
        }
    };
    let mut c = Console::build(cfg(), &mut f).unwrap();
    let st = ParamStore::new();
    for l in [
        "/config/routing PLAY",
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
        "/config/routing/CARD OUT1-8 OUT9-16 UOUT1-8 P161-8",
        "/config/routing/OUT OUT1-4 OUT5-8 AN1-4 AN5-8",
        "/ch/01/config \"\" 1 RD 1",
        "/ch/01/mix ON",
    ] {
        set(&st, l);
    }
    let topo = c.topology().clone();
    let rc = RoutingControl::new(topo, c.take_routing().unwrap());
    (c, st, rc)
}

#[test]
fn output_taps_mute_follow_invert_and_user_out() {
    let (mut c, st, mut rc) = tap_console();
    let t = c.topology().clone();
    let tx = c.param_sender();
    tx.set(t.inputs[0], block::MIX, param::FADER, 0.5).unwrap();
    let pos = [
        "IN/LC", "IN/LC+M", "<-EQ", "<-EQ+M", "EQ->", "EQ->+M", "PRE", "PRE+M", "POST",
    ];
    // card 1 = 1.0: IN 1, <-EQ 2 (gate x2), EQ-> 6 (eq x3), PRE 30 (dyn x5), POST 15 (fader)
    let want = [1.0, 1.0, 2.0, 2.0, 6.0, 6.0, 30.0, 30.0, 15.0];
    let run = |c: &mut Console| {
        let mut o = [0.0f32; 32];
        c.cycle(
            |ch, b| b.fill(if ch == 0 { 1.0 } else { 0.0 }),
            |ch, b| o[ch] = b[b.len() - 1],
        );
        o
    };
    for (p, &w) in pos.iter().zip(&want) {
        set(&st, &format!("/outputs/main/01 26 {p} OFF"));
        rc.refresh(&st);
        let o = run(&mut c);
        assert_eq!(o[0], w, "card out 1 = ch 1 {p}");
        let local1 = c.port(Port::node(t.output, OUT_LOCAL as u32))[0];
        assert_eq!(local1, w, "local out 1 = Out 1 {p}");
    }
    // engine mute (fader section): POST silent, PRE / PRE+M still pass (store mix/on is ON)
    tx.set(t.inputs[0], block::MIX, param::MUTE, 1.0).unwrap();
    set(&st, "/outputs/main/01 26 POST OFF");
    set(&st, "/outputs/main/02 26 PRE OFF");
    set(&st, "/outputs/main/03 26 PRE+M ON");
    rc.refresh(&st);
    let o = run(&mut c);
    assert_eq!(o[..3], [0.0, 30.0, -30.0]);
    // ch 1 muted in the model: PRE+M ramps to silence over one block, PRE keeps passing
    set(&st, "/ch/01/mix OFF");
    assert!(rc.refresh(&st));
    run(&mut c);
    let ramp = c.port(Port::node(t.output, OUT_CARD as u32 + 2)).to_vec();
    assert!(
        ramp[0] < 0.0 && ramp[0] > -30.0 && ramp[63] == 0.0,
        "{ramp:?}"
    );
    assert!(ramp.windows(2).all(|w| w[1] >= w[0]));
    let o = run(&mut c);
    assert_eq!(o[1..3], [30.0, 0.0]);
    // mute group 3 (ch 1 member) and DCA 2 mute follow the same way
    set(&st, "/ch/01/mix ON");
    set(&st, "/ch/01/grp %00000000 %000100");
    set(&st, "/config/mute OFF OFF ON OFF OFF OFF");
    rc.refresh(&st);
    run(&mut c);
    assert_eq!(run(&mut c)[2], 0.0);
    set(&st, "/config/mute OFF OFF OFF OFF OFF OFF");
    set(&st, "/ch/01/grp %00000010 %000000");
    set(&st, "/dca/2 OFF");
    rc.refresh(&st);
    run(&mut c);
    assert_eq!(run(&mut c)[2], 0.0);
    set(&st, "/dca/2 ON");
    rc.refresh(&st);
    run(&mut c);
    assert_eq!(run(&mut c)[2], -30.0);
    // user out: card out 17-24 = UOUT1-8; user out 1 = 170 = Out 2, 2 = 129 = card in 1,
    // 3 = AES50-A 1 (test signal), 4 = OFF
    set(&st, "/config/userrout/out 170 129 33 0");
    rc.refresh(&st);
    c.input_mut(Phys::Aes50A(0)).fill(0.125);
    let o = run(&mut c);
    assert_eq!(o[16..20], [30.0, 1.0, 0.125, 0.0]);
    // P16 out 1 <- main L PRE; card out 25-32 = P16 1-8 (ch 1 unmuted: main sum = ch 1 POST 15,
    // main chain x30)
    tx.set(t.inputs[0], block::MIX, param::MUTE, 0.0).unwrap();
    set(&st, "/outputs/p16/01 1 PRE OFF");
    rc.refresh(&st);
    let o = run(&mut c);
    let main_l_pre = c.port(Port::node(t.main, tap::stereo(tap::PRE, 0)))[63];
    assert_eq!(main_l_pre, 450.0);
    assert_eq!(o[24], main_l_pre);
    assert_eq!(c.port(Port::node(t.output, OUT_P16 as u32))[63], main_l_pre);
    // talkback: /config/talk source EXT -> talkback external 1
    set(&st, "/outputs/p16/02 76 POST OFF");
    set(&st, "/config/talk ON EXT");
    rc.refresh(&st);
    c.input_mut(Phys::Talkback(1)).fill(0.5);
    assert_eq!(run(&mut c)[25], 0.5);
}

#[test]
fn bus_and_fx_return_sources_are_one_block_late() {
    let (mut c, st, mut rc) = tap_console();
    let t = c.topology().clone();
    let tx = c.param_sender();
    // ch 1 POST (x30 chain, fader 1) -> bus 1; ch 2 source = Bus 01; FX 1 reads bus 13
    // (topology default) <- ch 1 POST; ch 3 source = Fx 1L.
    tx.set(
        t.buses[0],
        block::MIX,
        param::SEND + Topology::bus_send(0, tap::POST),
        1.0,
    )
    .unwrap();
    tx.set(
        t.buses[12],
        block::MIX,
        param::SEND + Topology::bus_send(0, tap::POST),
        0.5,
    )
    .unwrap();
    set(&st, "/ch/02/config \"\" 1 RD 49");
    set(&st, "/ch/03/config \"\" 1 RD 41");
    rc.refresh(&st);
    assert_eq!(rc.table().input(1), Some(EXT_BUS_FEEDBACK));
    assert_eq!(rc.table().input(2), Some(EXT_FX_RETURN));
    let mut ch2 = Vec::new();
    let mut ch3 = Vec::new();
    for cy in 0..4 {
        c.cycle(
            |ch, b| b.fill(if ch == 0 { cy as f32 } else { 0.0 }),
            |_, _| {},
        );
        ch2.push(c.port(Port::node(t.inputs[1], tap::IN))[0]);
        ch3.push(c.port(Port::node(t.inputs[2], tap::IN))[0]);
    }
    // ch 1 POST = 30 n; bus 1 POST (its own x30 chain) of cycle n-1 = 900 (n-1); bus 13 at
    // half level -> FX 1 (Bypass effect) -> FX return externals, also one block late
    assert_eq!(ch2, [0.0, 0.0, 900.0, 1800.0]);
    assert_eq!(ch3, [0.0, 0.0, 450.0, 900.0]);
}

#[test]
fn passthrough_until_published_and_silent_table() {
    let mut c = Console::placeholder(cfg()).unwrap();
    let t = c.topology().clone();
    let mut out = [0.0f32; 32];
    c.cycle(|ch, b| b.fill(ch as f32), |ch, b| out[ch] = b[0]);
    assert!(out.iter().enumerate().all(|(k, &x)| x == k as f32));
    let tx = c.take_routing().unwrap();
    assert!(c.take_routing().is_none());
    assert_eq!(*tx.latest(), RoutingTable::passthrough(&t));
    let mut tx = tx;
    let mut table = RoutingTable::silent();
    table.inputs[0] = 5; // ch 1 <- card 6
    table.outputs[OUT_CARD + 3] = Route {
        src: t
            .output_source(Source::tap(StripRef::Ch(0), tap::IN))
            .unwrap(),
        gain: -1.0,
    };
    tx.publish(table);
    c.cycle(|ch, b| b.fill(ch as f32), |ch, b| out[ch] = b[0]);
    assert_eq!(out[3], -5.0);
    assert_eq!(out.iter().filter(|&&x| x != 0.0).count(), 1);
    assert!(tx.settled());
}

/// X025 virtual soundcheck on Rivers (REC as saved): card out N recorded AES50-B N, so card in N
/// plays into the channel that heard AES50-B N: ch 1-23, 25-32 <- card N, ch 24 "MD" (In 28) <-
/// card 28; aux 1-6 (jacks) and aux 7/8 (USB) were not recorded and stay live. The store is
/// never written.
#[test]
fn rivers_virtual_soundcheck() {
    use x32_engine::routing::soundcheck;
    let st = rivers();
    let mut c = Console::placeholder(cfg()).unwrap();
    let topo = c.topology().clone();
    let mut rc = RoutingControl::new(topo, c.take_routing().unwrap());
    rc.set_soundcheck(true);
    let before = x32_model::scene::save_scene(&st, &x32_model::scene::Scene::new("x", ""));
    assert!(rc.refresh(&st));
    assert_eq!(rc.soundcheck_strips(), 32);
    let cfg = rc.last_config().unwrap().clone();
    let rec = soundcheck::recorded_inputs(&cfg);
    assert!((0..32u8).all(|k| rec[k as usize] == Some(Phys::Aes50B(k))));
    let want = rivers_expected_inputs(true);
    for (i, p) in want.iter().enumerate() {
        assert_eq!(rc.table().input(i), Some(p.external()), "strip {i}");
    }
    c.input_mut(Phys::Aes50B(27)).fill(0.25); // the (silent) stage box is no longer heard
    c.cycle(|ch, b| b.fill(ch as f32 + 1.0), |_, _| {});
    let t = c.topology().clone();
    for k in 0..32 {
        let want = if k == 23 { 28.0 } else { k as f32 + 1.0 };
        assert_eq!(
            c.port(Port::node(t.inputs[k], tap::IN))[0],
            want,
            "ch{}",
            k + 1
        );
    }
    // off again: back to the scene's REC routing (stage box)
    rc.set_soundcheck(false);
    assert!(rc.refresh(&st));
    assert_eq!(rc.soundcheck_strips(), 0);
    c.cycle(|ch, b| b.fill(ch as f32 + 1.0), |_, _| {});
    assert_eq!(c.port(Port::node(t.inputs[23], tap::IN))[0], 0.25);
    assert_eq!(c.port(Port::node(t.inputs[0], tap::IN))[0], 0.0);
    let after = x32_model::scene::save_scene(&st, &x32_model::scene::Scene::new("x", ""));
    assert_eq!(before, after, "the store is never written");
}
