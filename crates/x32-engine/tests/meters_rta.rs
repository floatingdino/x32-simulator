//! X039: console-level metering paths beyond the strip taps: the RTA capture (the latched
//! source's block lands in the bank's RTA ring), FX send levels measured by the FX node, the
//! FX meter-word hook ([`StripBlock::fx_meters`]) and automix / gate-state telemetry.

use std::time::Duration;

use x32_engine::meters::{
    self as m, automix_cell, fx10_cell, fx14_cell, fx_cell, fx_word, FxMeterWords, LevelBank,
};
use x32_engine::params::{telemetry_kind, TelemetryWriter};
use x32_engine::rta::{RtaReader, RtaSel};
use x32_engine::strip::{block, param, tap, Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::{BlockFactory, StripRef, Topology};
use x32_engine::{Console, ConsoleConfig, EngineConfig, Port, ProcessCtx};

/// An FX model reporting meter words (what X041 models do).
struct Words;
impl StripBlock for Words {
    fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        a.channel(1).iter_mut().for_each(|x| *x *= 0.5);
    }
    fn fx_meters(&mut self, w: &FxMeterWords<'_>) {
        w.m10(0, 0.75);
        w.m14(FX14_LAST, FxMeterWords::gr_db(12.0));
    }
}
const FX14_LAST: usize = m::FX14_WORDS - 1;

/// A gate reporting its state on ch 1 (automix telemetry comes from the real automixer of
/// ch 1-8 since X03B: `tests/automix.rs`).
struct GateAm;
impl StripBlock for GateAm {
    fn process(&mut self, _: &ProcessCtx, _: &mut StripAudio<'_>) {}
    fn telemetry(&mut self, b: u8, out: &mut TelemetryWriter<'_>) {
        out.push(b, telemetry_kind::GATE_STATE, 0.25);
    }
}

struct Factory;
impl BlockFactory for Factory {
    fn strip_block(&mut self, s: StripRef, slot: Slot) -> Box<dyn StripBlock> {
        match (s, slot) {
            (StripRef::Ch(0), Slot::Gate) => Box::new(GateAm),
            _ => Box::new(Bypass),
        }
    }
    fn fx_block(&mut self, fx: usize) -> Box<dyn StripBlock> {
        if fx == 1 {
            Box::new(Words)
        } else {
            Box::new(Bypass)
        }
    }
}

fn console() -> Console {
    Console::build(
        ConsoleConfig {
            engine: EngineConfig {
                workers: 2,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            telemetry_every: 1,
            ..ConsoleConfig::default()
        },
        &mut Factory,
    )
    .unwrap()
}

#[test]
fn rta_capture_pushes_the_latched_source() {
    let mut c = console();
    let t = c.topology().clone();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    let feed = bank.rta();
    assert!(feed.is_attached());
    assert_eq!(feed.sample_rate(), 48_000);
    // ch 3 pre EQ
    feed.request(RtaSel::new(2, false));
    let mut rd = RtaReader::at_end(feed);
    let sig = |i: usize| ((i as f32) * 0.01).sin() * 0.3;
    c.cycle(
        |ch, b| {
            for (i, x) in b.iter_mut().enumerate() {
                *x = if ch == 2 { sig(i) } else { 0.0 };
            }
        },
        |_, _| {},
    );
    let mut out = [0.0f32; 256];
    assert_eq!(rd.read(feed, &mut out), 64);
    let want = c.port(Port::node(t.inputs[2], tap::PRE_EQ)).to_vec();
    assert_eq!(&out[..64], &want[..]);
    assert!(want.iter().any(|&x| x != 0.0));
    // a silent source (73) pushes nothing; main LR pushes its mono sum
    feed.request(RtaSel::from_index(73));
    c.cycle(|_, b| b.fill(0.1), |_, _| {});
    assert_eq!(rd.read(feed, &mut out), 0);
    feed.request(RtaSel::new(m::strip::LR as u16, true));
    c.cycle(|_, b| b.fill(0.1), |_, _| {});
    assert_eq!(rd.read(feed, &mut out), 64);
    let l = c.port(Port::node(t.main, tap::stereo(tap::POST_EQ, 0)))[10];
    let r = c.port(Port::node(t.main, tap::stereo(tap::POST_EQ, 1)))[10];
    assert_eq!(out[10], 0.5 * (l + r));
    drop(c);
    assert!(!feed.is_attached());
}

#[test]
fn fx_sends_words_gate_state_and_automix() {
    let mut c = console();
    let t = c.topology().clone();
    let bank = LevelBank::shared();
    c.set_meters(bank.clone());
    // ch 1 -> bus 14 (POST) -> FX 2 (default source bus 14)
    let tx = c.param_sender();
    tx.set(
        t.buses[13],
        block::MIX,
        param::SEND + Topology::bus_send(0, tap::POST),
        1.0,
    )
    .unwrap();
    for _ in 0..3 {
        c.cycle(|ch, b| b.fill(if ch == 0 { 0.4 } else { 0.0 }), |_, _| {});
    }
    assert!((bank.take(fx_cell(1, fx_word::SEND_L)) - 0.4).abs() < 1e-6);
    assert!((bank.take(fx_cell(1, fx_word::SEND_R)) - 0.4).abs() < 1e-6);
    // the model halves R: return R = 0.2
    assert!((bank.take(fx_cell(1, fx_word::RTN_R)) - 0.2).abs() < 1e-6);
    assert_eq!(bank.take(fx_cell(0, fx_word::SEND_L)), 0.0);
    assert_eq!(bank.get(fx10_cell(1, 0)), 0.75);
    assert!((bank.get(fx14_cell(1, FX14_LAST)) - 0.2512).abs() < 1e-3);
    assert_eq!(bank.get(fx10_cell(0, 0)), 0.0);
    assert_eq!(
        bank.get(m::strip_cell(m::strip::CH, m::word::GATE_STATE)),
        0.75
    );
    // ch 3 is in no automix group: no gain reduction
    assert_eq!(bank.get(automix_cell(2)), 0.0);
}
