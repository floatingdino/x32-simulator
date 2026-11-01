//! X013 + X032: a real channel gate's gain-reduction telemetry reaches the engine's meter bank
//! (`Console::set_meters`) through the parameter pipeline's telemetry path.

use std::time::Duration;

use x32_blocks::gate::{param as gp, GateBlock};
use x32_engine::meters::{strip_cell, word, LevelBank};
use x32_engine::strip::{block, Bypass, Slot, StripBlock};
use x32_engine::topology::StripRef;
use x32_engine::{Console, ConsoleConfig, EngineConfig};

#[test]
fn closed_gate_reports_gr_in_the_meter_bank() {
    let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        match (s, slot) {
            (StripRef::Ch(_), Slot::Gate) => Box::new(GateBlock::new(48_000.0, 64, None)),
            _ => Box::new(Bypass),
        }
    };
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let mut c = Console::build(cfg, &mut f).unwrap();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    // ch 1: GATE thr -20 dB range 40 dB; ch 2: gate off
    let n = c.topology().strip(StripRef::Ch(0));
    let tx = c.param_sender();
    for (p, v) in [
        (gp::ON, 1.0),
        (gp::MODE, 3.0),
        (gp::THR, -20.0),
        (gp::RANGE, 40.0),
        (gp::ATTACK, 0.0),
        (gp::HOLD, 0.02),
        (gp::RELEASE, 5.0),
    ] {
        tx.set(n, block::slot(Slot::Gate), p, v).unwrap();
    }
    // -40 dBFS on ch 1-2: below threshold, the gate closes to -40 dB
    for _ in 0..200 {
        c.cycle(|ch, b| b.fill(if ch < 2 { 0.01 } else { 0.0 }), |_, _| {});
    }
    let gr = bank.get(strip_cell(0, word::GATE_GR));
    assert!((gr - 40.0).abs() < 0.5, "ch 1 gate GR {gr}");
    assert_eq!(bank.get(strip_cell(1, word::GATE_GR)), 0.0);
    // levels: peak since the last read; after the gate settled, ch 1 POST = -80 dBFS, ch 2 -40
    bank.clear();
    c.cycle(|ch, b| b.fill(if ch < 2 { 0.01 } else { 0.0 }), |_, _| {});
    let (p1, p2) = (
        bank.take(strip_cell(0, word::POST_L)),
        bank.take(strip_cell(1, word::POST_L)),
    );
    assert!(
        (p1 - 0.0001).abs() < 1e-5 && (p2 - 0.01).abs() < 1e-6,
        "{p1} {p2}"
    );
}
