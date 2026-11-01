//! X032 key source routing through the real X32 console graph (x32-engine `Console`, parallel
//! workers): the Input slot of every strip publishes its key, channel gates read any channel or
//! bus via `keysrc`, one block late; cycles between keys are legal.

use std::time::Duration;

use x32_blocks::gate::{param as gp, GateBlock};
use x32_blocks::input::{InputBlock, InputConfig};
use x32_blocks::key::{source_index, KeyBank, KeyOut};
use x32_engine::strip::{block, param, tap, Bypass, Slot, StripBlock};
use x32_engine::topology::{StripRef, Topology};
use x32_engine::{Console, ConsoleConfig, EngineConfig};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn console(workers: usize) -> (Console, KeyBank) {
    let bank = KeyBank::new(BLOCK);
    let b = bank.clone();
    let mut f = move |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        let key = source_index(s).map(|i| KeyOut::new(b.clone(), i));
        match (s, slot) {
            (StripRef::Ch(_), Slot::Input) => {
                Box::new(InputBlock::new(InputConfig::channel(FS), key))
            }
            (StripRef::Main, Slot::Input) => {
                Box::new(InputBlock::new(InputConfig::plain(FS, 2), None))
            }
            (_, Slot::Input) => Box::new(InputBlock::new(InputConfig::plain(FS, 1), key)),
            (StripRef::Ch(_), Slot::Gate) => Box::new(GateBlock::new(FS, BLOCK, Some(b.clone()))),
            _ => Box::new(Bypass),
        }
    };
    let cfg = ConsoleConfig {
        block: BLOCK,
        engine: EngineConfig {
            workers,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    };
    (Console::build(cfg, &mut f).unwrap(), bank)
}

/// Gate settings: mode, thr, range, attack 0, hold 0.02 ms, release 5 ms, keysrc.
fn set_gate(c: &Console, ch: u8, mode: f32, thr: f32, range: f32, keysrc: i32) {
    let tx = c.param_sender();
    let n = c.topology().strip(StripRef::Ch(ch));
    for (p, v) in [
        (gp::ON, 1.0),
        (gp::MODE, mode),
        (gp::THR, thr),
        (gp::RANGE, range),
        (gp::ATTACK, 0.0),
        (gp::HOLD, 0.02),
        (gp::RELEASE, 5.0),
        (gp::KEYSRC, keysrc as f32),
    ] {
        tx.set(n, block::slot(Slot::Gate), p, v).unwrap();
    }
}

/// Run `cycles` cycles with constant card inputs `ins[ch]`; return the last sample of card
/// outs (= channel POST by default).
fn run(c: &mut Console, ins: &[f32; 32], cycles: usize) -> [f32; 32] {
    let mut out = [0.0f32; 32];
    for _ in 0..cycles {
        c.cycle(|ch, b| b.fill(ins[ch]), |ch, b| out[ch] = b[b.len() - 1]);
    }
    out
}

#[test]
fn channel_and_bus_keys_route_through_the_bank() {
    let (mut c, bank) = console(3);
    let lvl = |db: f32| 10f32.powf(db / 20.0);
    // ch 2 (index 1): DUCK -20 dB / 20 dB keyed by In01.
    set_gate(&c, 1, 4.0, -20.0, 20.0, 1);
    // ch 3: GATE thr -40 range 40, keyed by Bus01; ch 3's own -30 dB would open it if self-keyed.
    set_gate(&c, 2, 3.0, -40.0, 40.0, 49);
    // ch 5 / ch 6 key each other (a cycle), EXP2.
    set_gate(&c, 4, 0.0, -40.0, 60.0, 6);
    set_gate(&c, 5, 0.0, -40.0, 60.0, 5);
    // bus 1 <- ch 4 POST
    let t = c.topology().clone();
    c.param_sender()
        .set(
            t.buses[0],
            block::MIX,
            param::SEND + Topology::bus_send(3, tap::POST),
            1.0,
        )
        .unwrap();

    let mut ins = [0.0f32; 32];
    ins[1] = lvl(-30.0);
    ins[2] = lvl(-30.0);
    ins[4] = lvl(-30.0);
    ins[5] = lvl(-50.0);
    let out = run(&mut c, &ins, 100);
    assert_eq!(bank.demand(source_index(StripRef::Ch(0)).unwrap()), 1);
    assert_eq!(bank.demand(source_index(StripRef::Bus(0)).unwrap()), 1);
    assert!(
        (out[1] - ins[1]).abs() < 1e-6,
        "no key: ch2 not ducked {}",
        out[1]
    );
    assert!(
        (out[2] - ins[2] * 0.01).abs() < 1e-6,
        "no bus key: ch3 closed {}",
        out[2]
    );
    // ch5 keyed by ch6 at -50 dB: EXP2 thr -40 -> -10 dB; ch6 keyed by ch5 (-30, open): unity.
    assert!(
        (out[4] / ins[4] - lvl(-10.0)).abs() < 1e-4,
        "{}",
        out[4] / ins[4]
    );
    assert!((out[5] - ins[5]).abs() < 1e-7);

    // Ch 1 loud and ch 4 present: ch 2 ducks, ch 3 opens.
    ins[0] = lvl(-6.0);
    ins[3] = lvl(-20.0);
    // first cycle: keys are one block late, nothing has reacted yet
    let out = run(&mut c, &ins, 1);
    assert!((out[1] - ins[1]).abs() < 1e-6, "one block late");
    let out = run(&mut c, &ins, 2);
    assert!((out[1] - ins[1] * 0.1).abs() < 1e-6, "ducked {}", out[1]);
    assert!(
        (out[2] - ins[2]).abs() < 1e-6,
        "bus key opens ch3 {}",
        out[2]
    );

    // Re-point ch 2's key to itself (keysrc 0): its own -30 dB is below -20, no ducking.
    let n = t.strip(StripRef::Ch(1));
    c.param_sender()
        .set(n, block::slot(Slot::Gate), gp::KEYSRC, 0.0)
        .unwrap();
    let out = run(&mut c, &ins, 40);
    assert!((out[1] - ins[1]).abs() < 1e-6, "self key {}", out[1]);
    assert_eq!(bank.demand(source_index(StripRef::Ch(0)).unwrap()), 0);
}
