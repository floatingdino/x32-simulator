//! Criterion benches for the X040 FX rack framework (64-sample blocks at 48 kHz): the rack
//! overhead around a model (send path, inline insert, dual halves on two strips, deferred stereo
//! over two strips, the level-0 service), a type switch (select + full parameter set + commit) and
//! a console cycle with all 8 slots in use. The per-type model benches live in each family's own
//! bench (`fx_geq` for the X040 reference models).

use std::time::Duration;

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::assembly::{build_console_fx, InsertRack};
use x32_blocks::fx::{FxRack, TypeSpec};
use x32_engine::graph::ProcessCtx;
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::topology::StripRef;
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_model::ORIGIN_LOCAL;

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn input() -> Vec<f32> {
    (0..BLOCK).map(|i| (i as f32 * 0.031).sin() * 0.5).collect()
}

fn ctx() -> ProcessCtx {
    ProcessCtx {
        cycle: 1,
        block_size: BLOCK,
        sample_rate: FS as f32,
    }
}

/// A rack with `token` selected (every parameter at its default, the level at +3 dB) in slot `k`.
fn rack_with(token: &str, k: usize) -> FxRack {
    let t = TypeSpec::by_token(token).unwrap().number;
    let rack = FxRack::with_filter(FS, BLOCK, move |_, x| x == t);
    rack.select(k, t);
    rack.set_target(k, 31, 3.0);
    rack.commit(k);
    rack.settle(k);
    rack
}

fn bench_rack(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_rack");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let x = input();
    let (mut l, mut r) = (x.clone(), x.clone());
    let cx = ctx();

    // send path: FX 1 node effect, GEQ
    let rack = rack_with("GEQ", 0);
    let mut fx1 = rack.fx_block(0);
    g.bench_function("send_geq_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            fx1.process(&cx, &mut StripAudio::stereo(black_box(&mut l), &mut r));
        })
    });

    // inline insert of a stereo type on one mono strip
    let rack = rack_with("GEQ", 4);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    ins.configure(true, 9);
    rack.settle(4);
    g.bench_function("insert_stereo_type_mono_strip_64", |b| {
        b.iter(|| {
            rack.service(4);
            l.copy_from_slice(&x);
            ins.process_insert(true, 9, &cx, &mut StripAudio::mono(black_box(&mut l)));
        })
    });

    // dual halves on two strips
    let rack = rack_with("GEQ2", 4);
    let (mut a, mut bb) = (
        rack.insert(StripRef::Ch(0)).unwrap(),
        rack.insert(StripRef::Ch(1)).unwrap(),
    );
    a.configure(true, 9);
    bb.configure(true, 10);
    rack.settle(4);
    g.bench_function("insert_dual_halves_two_strips_64", |b| {
        b.iter(|| {
            rack.service(4);
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            a.process_insert(true, 9, &cx, &mut StripAudio::mono(black_box(&mut l)));
            bb.process_insert(true, 10, &cx, &mut StripAudio::mono(black_box(&mut r)));
        })
    });

    // a stereo type over two strips: deferred (the service runs the model)
    let rack = rack_with("GEQ", 4);
    let (mut a, mut bb) = (
        rack.insert(StripRef::Ch(0)).unwrap(),
        rack.insert(StripRef::Ch(1)).unwrap(),
    );
    a.configure(true, 9);
    bb.configure(true, 10);
    rack.settle(4);
    g.bench_function("insert_stereo_type_two_strips_deferred_64", |b| {
        b.iter(|| {
            rack.service(4);
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            a.process_insert(true, 9, &cx, &mut StripAudio::mono(black_box(&mut l)));
            bb.process_insert(true, 10, &cx, &mut StripAudio::mono(black_box(&mut r)));
        })
    });

    // service of an idle slot (the per-cycle cost of a slot nobody uses)
    let rack = FxRack::with_filter(FS, BLOCK, |_, _| false);
    g.bench_function("service_all_idle", |b| b.iter(|| rack.service_all()));

    // type switch: select + 64 positions + commit (driver thread, between cycles)
    let (geq, geq2) = (
        TypeSpec::by_token("GEQ").unwrap().number,
        TypeSpec::by_token("GEQ2").unwrap().number,
    );
    let rack = FxRack::with_filter(FS, BLOCK, move |_, t| t == geq || t == geq2);
    let mut flip = false;
    g.bench_function("type_switch_select_params_commit", |b| {
        b.iter(|| {
            flip = !flip;
            let t = if flip { geq2 } else { geq };
            rack.select(4, t);
            for p in 0..TypeSpec::by_number(t).unwrap().len() as u16 {
                rack.set_target(4, p, black_box(1.5));
            }
            rack.commit(4);
        })
    });
    g.finish();
}

fn bench_console(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_rack_console");
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 0,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    };
    let (mut con, _keys, _rack) = build_console_fx(cfg).unwrap();
    let st = x32_model::power_on();
    con.attach_store(&st).unwrap();
    for l in [
        "/fx/1 GEQ",
        "/fx/1/source MIX1 MIX2",
        "/fx/2 GEQ2",
        "/fx/2/source MIX3 MIX4",
        "/fx/5 GEQ2",
        "/ch/01/insert ON POST FX5L",
        "/ch/02/insert ON POST FX5R",
        "/fx/6 GEQ",
        "/ch/03/insert ON POST FX6L",
        "/ch/04/insert ON POST FX6R",
        "/fx/7 GEQ",
        "/main/st/insert ON POST FX7L",
        "/fx/8 GEQ2",
        "/bus/01/insert ON POST FX8L",
        "/bus/02/insert ON POST FX8R",
    ] {
        st.apply_line(l, ORIGIN_LOCAL).unwrap();
    }
    for p in 1..=31 {
        for k in [1, 5, 6, 7, 8] {
            let _ = st.apply_line(&format!("/fx/{k}/par/{p:02} 3.0"), ORIGIN_LOCAL);
        }
    }
    con.warm_up(20);
    g.bench_function("cycle_8_geq_slots_serial", |b| {
        b.iter(|| {
            con.cycle(|_, b| b.fill(0.25), |_, _| {});
        })
    });
    g.finish();
}

criterion_group!(benches, bench_rack, bench_console);
criterion_main!(benches);
