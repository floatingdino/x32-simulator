//! X038 acceptance: solo (PFL / AFL / key, bus / main / DCA solo), monitor source, dim / mono /
//! level / delay, DCA and mute-group mutes against the `+M` taps, talkback to its destinations,
//! the oscillator (level, frequency, type, destination), click-free solo transitions, and the
//! monitor on the meters / output patch. Console with placeholder blocks + `x32_model::power_on`
//! store, driven through the store like X32-Edit does.

use std::time::Duration;

use x32_engine::graph::Port;
use x32_engine::meters::{misc, misc_cell, out, output_cell, LevelBank};
use x32_engine::routing::addr::Phys;
use x32_engine::routing::RoutingControl;
use x32_engine::strip::{tap, Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::{StripRef, OUT_AUX, OUT_LOCAL};
use x32_engine::{Console, ConsoleConfig, EngineConfig, ProcessCtx};
use x32_model::ParamStore;

const PAN: f32 = std::f32::consts::FRAC_1_SQRT_2; // -3 dB centre
/// -10 dB on the 161-step level law (exact).
const M10: f32 = 0.316_227_77;
/// Fader "-10.0": the nearest of the 1024 fader steps (512/1023 -> -9.98 dB).
fn f10() -> f32 {
    10f32.powf((40.0 * 512.0 / 1023.0 - 30.0) / 20.0)
}

fn cfg() -> ConsoleConfig {
    ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..Default::default()
    }
}

fn console() -> Console {
    Console::placeholder(cfg()).unwrap()
}

fn set(st: &ParamStore, lines: &[&str]) {
    for l in lines {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
}

/// Power-on store with ch 1 (DC 0.5, fader -10 dB, centre) and ch 2 (DC 0.2, 0 dB) on main LR
/// at 0 dB, attached to a fresh console.
fn setup() -> (ParamStore, Console) {
    let st = x32_model::power_on();
    set(
        &st,
        &[
            "/ch/01/mix ON -10.0 ON +0 OFF -oo",
            "/ch/02/mix ON +0.0 ON +0 OFF -oo",
            "/main/st/mix ON +0.0 +0",
        ],
    );
    let mut c = console();
    c.attach_store(&st).unwrap();
    (st, c)
}

fn dc(ch: usize) -> f32 {
    match ch {
        0 => 0.5,
        1 => 0.2,
        _ => 0.0,
    }
}

fn run(c: &mut Console, cycles: usize) {
    for _ in 0..cycles {
        c.cycle(|ch, b| b.fill(dc(ch)), |_, _| {});
    }
}

/// Settled (L, R) of the monitor.
fn mon(c: &mut Console) -> (f32, f32) {
    run(c, 3);
    let t = c.topology().clone();
    let v = |k| {
        let x = c.port(Port::node(t.monitor, k));
        let v = x[x.len() - 1];
        assert!(x.iter().all(|&y| (y - v).abs() <= 1e-6), "not settled");
        v
    };
    (v(0), v(1))
}

/// Within 0.02 dB (the fader steps around 0 / -10 dB are ~0.01 dB off the nominal value; the
/// tapers themselves are X036's tests).
fn close(a: f32, b: f32, what: &str) {
    assert!(
        (a - b).abs() <= 1e-5 + 2.5e-3 * b.abs(),
        "{what}: got {a}, want {b}"
    );
}

fn close2(got: (f32, f32), want: (f32, f32), what: &str) {
    close(got.0, want.0, &format!("{what} L"));
    close(got.1, want.1, &format!("{what} R"));
}

#[test]
fn monitor_source_when_nothing_is_soloed() {
    let (st, mut c) = setup();
    let post = 0.5 * f10() * PAN + 0.2 * PAN;
    // power-on source LRAFL = main LR POST, level 0 dB
    close2(mon(&mut c), (post, post), "LRAFL");
    set(&st, &["/main/st/mix ON -10.0 +0"]);
    close2(mon(&mut c), (post * f10(), post * f10()), "LRAFL main -10");
    set(&st, &["/config/solo/source LRPFL"]);
    close2(mon(&mut c), (post, post), "LRPFL = main PRE");
    set(
        &st,
        &["/config/solo/source LR", "/config/solo/sourcetrim -6.0"],
    );
    let t6 = 10f32.powf(-6.0 / 20.0);
    close2(
        mon(&mut c),
        (post * f10() * t6, post * f10() * t6),
        "LR trim -6",
    );
    // LR+C: ch 2 also on M/C at 0 dB
    set(
        &st,
        &[
            "/config/solo/sourcetrim 0.0",
            "/config/solo/source LR+C",
            "/ch/02/mix/mono ON",
            "/ch/02/mix/mlevel +0.0",
            "/main/m/mix ON +0.0",
        ],
    );
    let m = post * f10();
    close2(mon(&mut c), (m + 0.2, m + 0.2), "LR+C");
    // AUX56: aux in 5 / 6 raw
    set(&st, &["/config/solo/source AUX56"]);
    c.aux_in_mut(4).fill(0.3);
    c.aux_in_mut(5).fill(-0.1);
    close2(mon(&mut c), (0.3, -0.1), "AUX56");
    set(&st, &["/config/solo/source OFF"]);
    close2(mon(&mut c), (0.0, 0.0), "OFF");
}

#[test]
fn solo_pfl_afl_bus_main_and_dca() {
    let (st, mut c) = setup();
    // ch 1 PFL: PRE (pre-fader) on both sides, replaces the source (ch 2 not heard)
    set(&st, &["/-stat/solosw/01 ON"]);
    close2(mon(&mut c), (0.5, 0.5), "ch 1 PFL");
    // AFL: post fader, post pan
    set(&st, &["/config/solo/chmode AFL"]);
    close2(
        mon(&mut c),
        (0.5 * f10() * PAN, 0.5 * f10() * PAN),
        "ch 1 AFL",
    );
    set(&st, &["/ch/01/mix/pan -100"]);
    close2(mon(&mut c), (0.5 * f10(), 0.0), "ch 1 AFL hard left");
    // two solos sum
    set(&st, &["/-stat/solosw/02 ON"]);
    close2(
        mon(&mut c),
        (0.5 * f10() + 0.2 * PAN, 0.2 * PAN),
        "ch 1 + 2 AFL",
    );
    set(
        &st,
        &[
            "/-stat/solosw/01 OFF",
            "/-stat/solosw/02 OFF",
            "/ch/01/mix/pan +0",
        ],
    );
    // bus 3 (ch 1 POST send at 0 dB): PFL = bus PRE on both sides; AFL (busmode) post-pan
    set(
        &st,
        &[
            "/ch/01/mix/03 ON +0.0 +0 POST 0",
            "/bus/03/mix ON -10.0 OFF +0 OFF -oo",
        ],
    );
    set(&st, &["/-stat/solosw/51 ON"]);
    let b = 0.5 * f10();
    close2(mon(&mut c), (b, b), "bus 3 PFL");
    set(&st, &["/config/solo/busmode AFL"]);
    close2(mon(&mut c), (b * f10() * PAN, b * f10() * PAN), "bus 3 AFL");
    set(&st, &["/-stat/solosw/51 OFF"]);
    // main LR AFL (busmode) = POST
    set(&st, &["/-stat/solosw/71 ON", "/main/st/mix ON -10.0 +0"]);
    let post = (0.5 * f10() * PAN + 0.2 * PAN) * f10();
    close2(mon(&mut c), (post, post), "LR AFL");
    set(&st, &["/-stat/solosw/71 OFF"]);
    // DCA 1 solo (dcamode PFL) solos its member ch 2 only
    set(
        &st,
        &["/ch/02/grp %00000001 %000000", "/-stat/solosw/73 ON"],
    );
    close2(mon(&mut c), (0.2, 0.2), "DCA 1 PFL");
    set(&st, &["/config/solo/dcamode AFL"]);
    close2(mon(&mut c), (0.2 * PAN, 0.2 * PAN), "DCA 1 AFL");
    // dimpfl attenuates PFL solos by dimatt (-20 dB)
    set(&st, &["/config/solo/dcamode PFL", "/config/solo/dimpfl ON"]);
    close2(mon(&mut c), (0.02, 0.02), "DCA 1 PFL dimpfl");
    set(&st, &["/-stat/solosw/73 OFF", "/config/solo/dimpfl OFF"]);
    let src = 0.5 * f10() * PAN * f10() + 0.2 * PAN * f10();
    close2(mon(&mut c), (src, src), "back to the source");
}

/// The effective mute (mix/on, mute group, DCA mute) is the same for the AFL solo and the `+M`
/// output taps; PFL keeps passing like `PRE`.
#[test]
fn dca_and_mute_group_mutes_agree_with_plus_m_taps() {
    let (st, mut c) = setup();
    let t = c.topology().clone();
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    set(
        &st,
        &[
            "/outputs/main/01 26 PRE+M OFF", // ch 1 PRE+M
            "/outputs/main/02 26 PRE OFF",
            "/config/routing PLAY",
            "/config/routing/OUT OUT1-4 OUT5-8 OUT9-12 OUT13-16",
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
            "/ch/01/config \"\" 1 YE 1",
            "/ch/01/grp %00000001 %000100",
            "/dca/1 ON +0.0",
            "/-stat/solosw/01 ON",
        ],
    );
    for (line, muted) in [
        ("/dca/1 OFF -0.0", true),
        ("/dca/1 ON +0.0", false),
        ("/config/mute OFF OFF ON OFF OFF OFF", true),
        ("/config/mute OFF OFF OFF OFF OFF OFF", false),
        ("/ch/01/mix/on OFF", true),
        ("/ch/01/mix/on ON", false),
    ] {
        set(&st, &[line]);
        rc.refresh(&st);
        assert_eq!(rc.config(&st).muted[0], muted, "{line}");
        for (mode, want) in [
            ("PFL", 0.5),
            ("AFL", if muted { 0.0 } else { 0.5 * f10() * PAN }),
        ] {
            set(&st, &[&format!("/config/solo/chmode {mode}")]);
            close2(mon(&mut c), (want, want), &format!("{line} {mode}"));
        }
        let o = |k: usize| c.port(Port::node(t.output, (OUT_LOCAL + k) as u32))[63];
        close(o(1), 0.5, &format!("{line}: PRE passes"));
        assert_eq!(o(0) == 0.0, muted, "{line}: PRE+M {}", o(0));
    }
}

#[test]
fn dim_mono_level_and_delay() {
    let (st, mut c) = setup();
    set(&st, &["/ch/01/mix/pan -100", "/ch/02/mix/on OFF"]);
    let l = 0.5 * f10();
    close2(mon(&mut c), (l, 0.0), "source, ch 1 hard left");
    set(&st, &["/config/solo/mono ON"]);
    close2(mon(&mut c), (l / 2.0, l / 2.0), "mono");
    set(&st, &["/config/solo/dim ON"]); // dimatt -20
    close2(mon(&mut c), (l / 20.0, l / 20.0), "dim");
    set(&st, &["/config/solo/dimatt -6", "/config/solo/level -10.0"]);
    let d6 = 10f32.powf(-6.0 / 20.0);
    close2(
        mon(&mut c),
        (l / 2.0 * d6 * M10, l / 2.0 * d6 * M10),
        "dimatt -6, level -10",
    );
    set(
        &st,
        &[
            "/config/solo/dim OFF",
            "/config/solo/mono OFF",
            "/config/solo/level +0.0",
        ],
    );
    close2(mon(&mut c), (l, 0.0), "back");
    // delay 10 ms = 480 samples: a step on ch 1 arrives 480 samples later
    set(
        &st,
        &["/config/solo/delaytime 10.0", "/config/solo/delay ON"],
    );
    let t = c.topology().clone();
    for _ in 0..20 {
        c.cycle(|_, b| b.fill(0.0), |_, _| {});
    }
    let mut out = Vec::new();
    for _ in 0..20 {
        c.cycle(|ch, b| b.fill(dc(ch)), |_, _| {});
        out.extend_from_slice(c.port(Port::node(t.monitor, 0)));
    }
    let first = out.iter().position(|&x| x != 0.0).unwrap();
    assert_eq!(first, 480);
    close(out[out.len() - 1], l, "delayed level");
}

#[test]
fn talkback_reaches_its_destinations_and_dims_the_monitor() {
    let (st, mut c) = setup();
    let t = c.topology().clone();
    c.input_mut(Phys::Talkback(1)).fill(0.25);
    c.input_mut(Phys::Talkback(0)).fill(0.0);
    // A: bus 1, bus 3, M/C (bit 17); B: LR (bit 16)
    set(
        &st,
        &[
            "/config/talk ON EXT",
            "/config/talk/A +0.0 ON OFF %100000000000000101",
            "/config/talk/B -6.0 OFF OFF %010000000000000000",
        ],
    );
    let lvl = |c: &Console, p: Port| c.port(p)[63];
    let base = mon(&mut c);
    for item in t.buses.iter().take(16) {
        assert_eq!(lvl(&c, Port::node(*item, tap::IN)), 0.0);
    }
    set(&st, &["/-stat/talk/A ON"]);
    let dimmed = mon(&mut c);
    close(dimmed.0, base.0 * 0.1, "talk A dims the monitor");
    for (b, item) in t.buses.iter().enumerate().take(16) {
        let want = if b == 0 || b == 2 { 0.25 } else { 0.0 };
        close(
            lvl(&c, Port::node(*item, tap::IN)),
            want,
            &format!("bus {}", b + 1),
        );
    }
    close(lvl(&c, Port::node(t.mc, tap::IN)), 0.25, "M/C");
    let main_in = |c: &Console| lvl(c, Port::node(t.main, tap::stereo(tap::IN, 0)));
    let main_before = main_in(&c);
    // B: LR at -6 dB, no dim
    set(&st, &["/-stat/talk/A OFF", "/-stat/talk/B ON"]);
    let b6 = 0.25 * 10f32.powf(-6.0 / 20.0);
    // no dim; the monitor source (main LR POST) now carries B too
    close2(mon(&mut c), (base.0 + b6, base.1 + b6), "B does not dim");
    close(
        lvl(&c, Port::node(t.buses[0], tap::IN)),
        0.0,
        "bus 1 after A off",
    );
    close(main_in(&c), main_before + b6, "LR gets B");
    // internal mic (silent), then talkback disabled
    set(&st, &["/config/talk ON INT"]);
    run(&mut c, 3);
    close(main_in(&c), main_before, "INT mic is silent");
    set(&st, &["/config/talk OFF EXT"]);
    run(&mut c, 3);
    close(main_in(&c), main_before, "talkback disabled");
}

fn period(x: &[f32]) -> f32 {
    let ups: Vec<usize> = (1..x.len())
        .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .collect();
    (ups[ups.len() - 1] - ups[0]) as f32 / (ups.len() - 1) as f32
}

#[test]
fn oscillator_level_frequency_type_and_destination() {
    let (st, mut c) = setup();
    let t = c.topology().clone();
    set(&st, &["/config/osc -20.0 1k00 100.0 F1 SINE 0"]);
    let capture = |c: &mut Console, p: Port, cycles: usize| {
        run(c, 2);
        let mut v = Vec::new();
        for _ in 0..cycles {
            c.cycle(|ch, b| b.fill(dc(ch)), |_, _| {});
            v.extend_from_slice(c.port(p));
        }
        v
    };
    let bus1 = Port::node(t.buses[0], tap::IN);
    assert!(capture(&mut c, bus1, 4).iter().all(|&x| x == 0.0), "off");
    set(&st, &["/-stat/osc/on ON"]);
    let v = capture(&mut c, bus1, 750);
    let peak = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    close(peak, 0.1, "sine peak -20 dBFS");
    // f1 "1k00" is the nearest of the 121 log steps (1002.4 Hz)
    let f = 48_000.0 / period(&v);
    assert!((f - 1002.4).abs() < 2.0, "f1 {f}");
    set(&st, &["/config/osc/fsel F2"]);
    let f = 48_000.0 / period(&capture(&mut c, bus1, 750));
    assert!((f - 100.0).abs() < 1.0, "f2 {f}");
    // destinations: L+R, M/C, matrix 3
    set(&st, &["/config/osc/dest 18"]);
    run(&mut c, 2);
    assert!(capture(&mut c, bus1, 2).iter().all(|&x| x == 0.0));
    let main_l = capture(&mut c, Port::node(t.main, tap::stereo(tap::IN, 0)), 750);
    let osc_l: Vec<f32> = main_l
        .iter()
        .map(|x| x - (0.5 * f10() * PAN + 0.2 * PAN))
        .collect();
    close(
        osc_l.iter().fold(0.0f32, |m, x| m.max(x.abs())),
        0.1,
        "osc on L",
    );
    set(&st, &["/config/osc/dest 22"]);
    let m3 = capture(&mut c, Port::node(t.matrices[2], tap::IN), 750);
    close(
        m3.iter().fold(0.0f32, |m, x| m.max(x.abs())),
        0.1,
        "osc on matrix 3",
    );
    // pink / white noise at the sine's RMS
    for ty in ["PINK", "WHITE"] {
        set(&st, &[&format!("/config/osc/type {ty}")]);
        let v = capture(&mut c, Port::node(t.matrices[2], tap::IN), 1500);
        let rms = (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        assert!((rms / (0.1 * PAN) - 1.0).abs() < 0.15, "{ty} rms {rms}");
    }
    // the oscillator meter cell
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    run(&mut c, 4);
    assert!(bank.get(misc_cell(misc::OSC)) > 0.05);
    set(&st, &["/-stat/osc/on OFF"]);
    let v = capture(&mut c, Port::node(t.matrices[2], tap::IN), 2);
    assert!(v[64..].iter().all(|&x| x == 0.0));
}

/// Gate stand-in with a fixed key.
struct Key(Box<[f32]>);

impl StripBlock for Key {
    fn process(&mut self, _ctx: &ProcessCtx, _audio: &mut StripAudio<'_>) {}
    fn key_signal(&self) -> Option<&[f32]> {
        Some(&self.0)
    }
}

#[test]
fn key_solo_plays_the_gate_key() {
    let st = x32_model::power_on();
    set(&st, &["/ch/01/mix ON -10.0 ON +0 OFF -oo"]);
    let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        if s == StripRef::Ch(0) && slot == Slot::Gate {
            Box::new(Key(vec![0.3; 64].into()))
        } else {
            Box::new(Bypass)
        }
    };
    let mut c = Console::build(cfg(), &mut f).unwrap();
    c.attach_store(&st).unwrap();
    set(&st, &["/-stat/solosw/01 ON"]);
    close2(mon(&mut c), (0.5, 0.5), "PFL");
    set(&st, &["/-stat/keysolo ON"]);
    close2(mon(&mut c), (0.3, 0.3), "key solo");
    set(&st, &["/-stat/solosw/01 OFF", "/-stat/solosw/02 ON"]);
    close2(mon(&mut c), (0.0, 0.0), "ch 2 has no key");
}

/// Entering / leaving solo and switching PFL/AFL crossfade over one block: no step larger than
/// the signals' own.
#[test]
fn solo_transitions_are_click_free() {
    let (st, mut c) = setup();
    let t = c.topology().clone();
    let sr = 48_000.0f32;
    let mut n = 0u64;
    let mut capture = |c: &mut Console, cycles: usize, out: &mut Vec<f32>| {
        for _ in 0..cycles {
            let base = n;
            c.cycle(
                |ch, b| {
                    let f = [440.0, 1000.0][ch.min(1)];
                    for (i, x) in b.iter_mut().enumerate() {
                        let ph = (base + i as u64) as f32 / sr;
                        *x = if ch < 2 {
                            0.5 * (std::f32::consts::TAU * f * ph).sin()
                        } else {
                            0.0
                        };
                    }
                },
                |_, _| {},
            );
            n += 64;
            out.extend_from_slice(c.port(Port::node(t.monitor, 0)));
        }
    };
    let mut steady = Vec::new();
    capture(&mut c, 100, &mut steady);
    let mut trans = Vec::new();
    for line in [
        "/-stat/solosw/01 ON",
        "/config/solo/chmode AFL",
        "/-stat/solosw/02 ON",
        "/-stat/solosw/01 OFF",
        "/config/solo/chmode PFL",
        "/-stat/solosw/02 OFF",
        "/config/solo/mono ON",
        "/config/solo/dim ON",
    ] {
        set(&st, &[line]);
        capture(&mut c, 10, &mut trans);
    }
    let max_step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    // the signals' own steepest step: both channels' PFL (0.5 at 440 Hz + 0.5 at 1 kHz) is
    // 0.094; a hard switch between source and solo would step by up to ~0.8
    let w = |f: f32| 0.5 * std::f32::consts::TAU * f / sr;
    let limit = 1.25 * (w(440.0) + w(1000.0));
    assert!(max_step(&steady) < limit);
    let m = max_step(&trans);
    eprintln!("steady {} transitions {m} limit {limit}", max_step(&steady));
    assert!(m < limit, "transition step {m} (limit {limit})");
}

/// Monitor L/R reach the output patch (`/outputs/aux/01` src Monitor L) and the out::MON meter
/// cells; the host bridge taps `cr` / `phones` read the same ports (x32-hostio).
#[test]
fn monitor_on_output_patch_and_meters() {
    let (st, mut c) = setup();
    let t = c.topology().clone();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    set(
        &st,
        &[
            "/config/routing PLAY",
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
            "/outputs/aux/01 74 POST OFF",
            "/outputs/aux/02 75 POST ON",
            "/-stat/solosw/01 ON",
        ],
    );
    rc.refresh(&st);
    run(&mut c, 3);
    let o = |k: usize| c.port(Port::node(t.output, (OUT_AUX + k) as u32))[63];
    close(o(0), 0.5, "aux out 1 = monitor L");
    close(o(1), -0.5, "aux out 2 = monitor R inverted");
    close(bank.get(output_cell(out::MON)), 0.5, "MON L meter");
    close(bank.get(output_cell(out::MON + 1)), 0.5, "MON R meter");
}
