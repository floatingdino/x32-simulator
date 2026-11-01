//! X03B acceptance at the console level: `/ch/01..08/automix` and `/config/amixenable` reach the
//! automixer through the parameter pipeline, the gain-sharing gain lands on the post-fader path
//! (`POST`, not `PRE`) of channels 1-8, and `/meters/16`'s automix cells carry the gain reduction.

use std::time::Duration;

use x32_engine::meters::{automix_cell, LevelBank};
use x32_engine::strip::tap;
use x32_engine::{Console, ConsoleConfig, EngineConfig, Port};
use x32_model::ParamStore;

fn set(st: &ParamStore, lines: &[&str]) {
    for l in lines {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
}

fn console() -> Console {
    Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..Default::default()
    })
    .unwrap()
}

/// Run `cycles` with DC `amp[ch]` on card inputs (passthrough routing: card k -> ch k).
fn run(c: &mut Console, cycles: usize, amp: &[f32]) {
    for _ in 0..cycles {
        c.cycle(
            |ch, b| b.fill(amp.get(ch).copied().unwrap_or(0.0)),
            |_, _| {},
        );
    }
}

/// Automix gain of channel `k` in dB: `POST / PRE` relative to ch 8 (never automixed; all faders
/// at the same 0 dB step, which the X32 taper puts at -0.01 dB).
fn gain_db(c: &Console, k: usize) -> f32 {
    raw_db(c, k) - raw_db(c, 7)
}

fn raw_db(c: &Console, k: usize) -> f32 {
    let n = c.topology().inputs[k];
    let pre = c.port(Port::node(n, tap::PRE));
    let post = c.port(Port::node(n, tap::POST));
    let (p, q) = (pre[pre.len() - 1], post[post.len() - 1]);
    assert!(p != 0.0, "ch{} silent", k + 1);
    20.0 * (q / p).abs().log10()
}

#[test]
fn automix_through_the_console() {
    let st = x32_model::power_on();
    let mut c = console();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    c.attach_store(&st).unwrap();
    let mut lines = vec!["/config/amixenable ON ON".to_string()];
    for k in 1..=8 {
        lines.push(format!("/ch/{k:02}/mix ON +0.0 ON +0 OFF -oo"));
    }
    for k in 1..=4 {
        lines.push(format!("/ch/{k:02}/automix X +0.0"));
    }
    for k in 5..=6 {
        lines.push(format!("/ch/{k:02}/automix Y +0.0"));
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    set(&st, &refs);

    // X: ch 1 talks (0.3), ch 2-4 at -50 dB relative; Y: ch 5 and 6 equal; ch 7 not a member
    let amp = [0.3, 0.000_95, 0.000_95, 0.000_95, 0.1, 0.1, 0.2, 0.2];
    run(&mut c, 300, &amp);
    assert!(gain_db(&c, 0) > -0.01, "{}", gain_db(&c, 0));
    for k in 1..4 {
        let g = gain_db(&c, k);
        assert!((g + 50.0).abs() < 0.5, "ch{} {g}", k + 1);
    }
    for k in 4..6 {
        let g = gain_db(&c, k);
        assert!((g + 3.01).abs() < 0.05, "ch{} {g}", k + 1);
    }
    assert!(gain_db(&c, 6).abs() < 1e-5);
    // PRE (pre-fader sends) is not automixed
    let pre2 = c.port(Port::node(c.topology().inputs[1], tap::PRE));
    assert_eq!(pre2[10], amp[1]);
    // meter cells: gain reduction in dB
    assert!(bank.get(automix_cell(0)) < 0.01);
    assert!((bank.get(automix_cell(1)) - 50.0).abs() < 0.5);
    assert!((bank.get(automix_cell(4)) - 3.01).abs() < 0.05);
    assert_eq!(bank.get(automix_cell(6)), 0.0);

    // weight +6 dB on ch 5
    set(&st, &["/ch/05/automix/weight +6.0"]);
    run(&mut c, 10, &amp);
    let w = 10f32.powf(0.6);
    let want = 10.0 * (w / (w + 1.0)).log10();
    assert!((gain_db(&c, 4) - want).abs() < 0.05, "{}", gain_db(&c, 4));

    // group X disabled: unity on X, Y unchanged
    set(&st, &["/config/amixenable OFF ON"]);
    run(&mut c, 3, &amp);
    for k in 0..4 {
        assert!(gain_db(&c, k).abs() < 1e-5, "ch{}", k + 1);
        assert_eq!(bank.get(automix_cell(k)), 0.0);
    }
    assert!((gain_db(&c, 4) - want).abs() < 0.05);

    // ch 9-32 have no automixer: their group is always OFF; recall of defaults = unity
    st.reset_to_defaults();
    for k in [1, 5, 8] {
        set(&st, &[&format!("/ch/{k:02}/mix ON +0.0 ON +0 OFF -oo")]);
    }
    run(&mut c, 3, &amp);
    assert!(gain_db(&c, 0).abs() < 1e-5);
    assert!(gain_db(&c, 4).abs() < 1e-5);
}
