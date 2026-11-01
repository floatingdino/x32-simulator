//! X03A parameter pipeline cost per cycle (`ParamPipeline::apply` on the full X32 graph with
//! placeholder blocks, store attached, no audio processing): what the RT driver thread spends
//! before each cycle delivering store changes to the processors.
//!
//! * `idle`: nothing queued (the per-cycle floor).
//! * `faders_10`, `mixed_100`, `sends_512`: control bursts of that many changed parameters.
//! * `mix_pan_32`, `mix_buslink`, `mix_dca_mute` (X036 mix composer): 32 channel pans (32 strips
//!   recomputed), a bus-link toggle (48 input strips x 16 bus sends re-derived), a DCA mute toggle
//!   (all 72 strips re-derived, every send gain re-emitted).
//! * `fx_type`: one FX type switch (type + 64 parameter reloads -> Model + full parameter set).
//! * `rivers_recall`: a full Rivers.scn recall (≈5.9k changes, one cycle at the default budget),
//!   alternating with a recall of the default state.
//!
//! The summary prints the Rivers recall per cycle as % of the 1.333 ms period.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{criterion_group, Criterion};
use x32_engine::params::console_map::bind_console;
use x32_engine::params::{ParamPipeline, PipelineConfig};
use x32_engine::topology::{self, Placeholders};
use x32_engine::{Engine, EngineConfig};
use x32_model::{ParamId, ParamStore};

const PERIOD: Duration = Duration::from_nanos(1_333_333);

fn setup() -> (ParamStore, Engine, ParamPipeline) {
    let st = ParamStore::new();
    let (graph, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let n = graph.num_nodes();
    let mut e = Engine::new(
        graph,
        EngineConfig {
            workers: 0,
            ..Default::default()
        },
    );
    let mut pl = ParamPipeline::new(n, Vec::new(), PipelineConfig::default());
    pl.attach(&st, bind_console(&t).unwrap()).unwrap();
    pl.sync_all(&st, &mut e);
    (st, e, pl)
}

fn rivers() -> Vec<String> {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .skip(1)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

fn ids(st: &ParamStore, paths: impl IntoIterator<Item = String>) -> Vec<ParamId> {
    paths
        .into_iter()
        .map(|p| st.schema().lookup_param(&p).unwrap())
        .collect()
}

fn bench(c: &mut Criterion) {
    let (st, mut e, mut pl) = setup();
    let faders = ids(&st, (1..=32).map(|k| format!("/ch/{k:02}/mix/fader")));
    let levels = ids(
        &st,
        (1..=32).flat_map(|k| (1..=16).map(move |b| format!("/ch/{k:02}/mix/{b:02}/level"))),
    );
    let mixed = ids(
        &st,
        (1..=25).flat_map(|k| {
            [
                format!("/ch/{k:02}/mix/fader"),
                format!("/ch/{k:02}/eq/2/g"),
                format!("/ch/{k:02}/dyn/thr"),
                format!("/ch/{k:02}/mix/03/level"),
            ]
        }),
    );
    let mut g = c.benchmark_group("params");
    g.bench_function("idle", |b| b.iter(|| black_box(pl.apply(&mut e))));
    let mut flip = 0;
    let burst = |list: &[ParamId], n: usize, flip: &mut i32| {
        *flip ^= 1;
        for &id in &list[..n] {
            st.set_raw(id, 100 + *flip * 20, 1).unwrap();
        }
    };
    for (name, list, n) in [
        ("faders_10", &faders, 10),
        ("mixed_100", &mixed, 100),
        ("sends_512", &levels, 512),
    ] {
        g.bench_function(name, |b| {
            b.iter_custom(|iters| {
                let mut t = Duration::ZERO;
                for _ in 0..iters {
                    burst(list, n, &mut flip);
                    let t0 = Instant::now();
                    black_box(pl.apply(&mut e));
                    t += t0.elapsed();
                }
                t
            })
        });
    }
    let pans = ids(&st, (1..=32).map(|k| format!("/ch/{k:02}/mix/pan")));
    let buslink = ids(&st, ["/config/buslink/1-2".to_string()]);
    let dca = ids(&st, ["/dca/1/on".to_string()]);
    // give every channel live sends so the re-derived gains are real messages
    for k in 1..=32 {
        st.apply_line(&format!("/ch/{k:02}/mix ON +0.0 ON +0 OFF -oo"), 1)
            .unwrap();
        st.apply_line(&format!("/ch/{k:02}/grp %00000001 %000000"), 1)
            .unwrap();
        for b in (1..=16).step_by(2) {
            st.apply_line(&format!("/ch/{k:02}/mix/{b:02} ON -6.0 -30 PRE 0"), 1)
                .unwrap();
        }
    }
    while pl.apply(&mut e).changes > 0 {}
    for (name, list, range) in [
        ("mix_pan_32", &pans, 101),
        ("mix_buslink", &buslink, 2),
        ("mix_dca_mute", &dca, 2),
    ] {
        g.bench_function(name, |b| {
            b.iter_custom(|iters| {
                let mut t = Duration::ZERO;
                for k in 0..iters {
                    for &id in list.iter() {
                        st.set_raw(id, (k as i32 * 37 + 1) % range, 1).unwrap();
                    }
                    let t0 = Instant::now();
                    black_box(pl.apply(&mut e));
                    t += t0.elapsed();
                }
                t
            })
        });
    }
    let fx1 = st.schema().fx_type_param(1);
    g.bench_function("fx_type", |b| {
        b.iter_custom(|iters| {
            let mut t = Duration::ZERO;
            for k in 0..iters {
                st.set_raw(fx1, (k % 2) as i32 * 10, 1).unwrap();
                let t0 = Instant::now();
                black_box(pl.apply(&mut e));
                t += t0.elapsed();
            }
            t
        })
    });
    let lines = rivers();
    g.sample_size(20);
    g.bench_function("rivers_recall", |b| {
        b.iter_custom(|iters| {
            let mut t = Duration::ZERO;
            for _ in 0..iters {
                for l in &lines {
                    st.apply_line(l, 1).unwrap();
                }
                let t0 = Instant::now();
                while pl.apply(&mut e).changes > 0 {}
                t += t0.elapsed();
                st.reset_to_defaults();
                while pl.apply(&mut e).changes > 0 {}
            }
            t
        })
    });
    g.finish();
}

fn summary() {
    let (st, mut e, mut pl) = setup();
    let lines = rivers();
    let mut best = [Duration::MAX; 3];
    let mut counts = [0usize; 3];
    for _ in 0..30 {
        for l in &lines {
            st.apply_line(l, 1).unwrap();
        }
        for k in 0..3 {
            let t0 = Instant::now();
            let r = pl.apply(&mut e);
            best[k] = best[k].min(t0.elapsed());
            counts[k] = r.changes;
        }
        st.reset_to_defaults();
        while pl.apply(&mut e).changes > 0 {}
    }
    let pct = |d: Duration| 100.0 * d.as_secs_f64() / PERIOD.as_secs_f64();
    println!("\n== X03A Rivers.scn recall through the pipeline (best of 30; % of 1333 us) ==");
    for k in 0..3 {
        println!(
            "cycle {}: {:5} changes  {:8.1} us  {:5.2} %",
            k + 1,
            counts[k],
            best[k].as_secs_f64() * 1e6,
            pct(best[k])
        );
    }
    // reset to defaults after the recall (only the parameters that differ are queued)
    for l in &lines {
        st.apply_line(l, 1).unwrap();
    }
    while pl.apply(&mut e).changes > 0 {}
    st.reset_to_defaults();
    for k in 0..3 {
        let t0 = Instant::now();
        let r = pl.apply(&mut e);
        let d = t0.elapsed();
        println!(
            "reset cycle {}: {:5} changes  {:8.1} us  {:5.2} %",
            k + 1,
            r.changes,
            d.as_secs_f64() * 1e6,
            pct(d)
        );
    }
}

criterion_group!(benches, bench);

fn main() {
    benches();
    summary();
    Criterion::default().configure_from_args().final_summary();
}
