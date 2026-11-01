//! X038 monitor section costs (serial, no workers):
//!
//! * `monitor_node_idle`: the monitor node with only the monitor source on (2 of 436 inputs).
//! * `monitor_node_10_solos_mono_delay`: 10 strips soloed (20 inputs), mono, dim and a 250 ms
//!   delay (worst case of the node).
//! * `gen_node_pink_talk_ab`: pink oscillator + both talkback feeds on.
//! * `solo_toggle`: one `/-stat/solosw` switch through the pipeline (composer recomputes the 436
//!   monitor gains + generator / destination gains, emits the changed ones).
//! * `osc_dest_cycle`: an oscillator destination change (bus / main / M/C / matrix send gains).

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{criterion_group, Criterion};
use x32_engine::graph::{GraphBuilder, Port};
use x32_engine::mix::generator::{self, GenNode};
use x32_engine::mix::monitor::{input, param, MonitorNode};
use x32_engine::params::console_map::bind_console;
use x32_engine::params::{ParamMsg, ParamPipeline, PipelineConfig, ProcessorAccess};
use x32_engine::strip::{block, param::SEND};
use x32_engine::topology::{self, Placeholders};
use x32_engine::{Engine, EngineConfig, NodeId};

fn serial(g: GraphBuilder) -> Engine {
    Engine::new(
        g.build().unwrap(),
        EngineConfig {
            workers: 0,
            rt_workers: false,
            ..Default::default()
        },
    )
}

fn set(e: &mut Engine, p: u16, v: f32) {
    e.processor(NodeId(0)).set_param(&ParamMsg::Set {
        block: block::MIX,
        param: p,
        value: v,
    });
}

fn monitor_engine() -> Engine {
    let mut g = GraphBuilder::new(64, 48_000.0, 8);
    let ins: Vec<Port> = (0..input::COUNT)
        .map(|i| Port::External((i % 8) as u32))
        .collect();
    g.add_node("monitor", 2, &ins, MonitorNode::new(48_000.0, 64))
        .unwrap();
    let mut e = serial(g);
    for k in 0..8 {
        e.external_mut(k).fill(0.01 * k as f32);
    }
    set(&mut e, param::LEVEL, 1.0);
    e
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("monitor");
    let mut e = monitor_engine();
    set(&mut e, SEND + input::strip(64, input::AFL_L) as u16, 1.0);
    set(&mut e, SEND + input::strip(64, input::AFL_R) as u16, 1.0);
    g.bench_function("monitor_node_idle", |b| {
        b.iter(|| black_box(e.process_cycle()))
    });
    let mut e = monitor_engine();
    for s in 0..10 {
        for k in [input::PFL_L, input::PFL_R] {
            set(&mut e, SEND + input::strip(s * 5, k) as u16, 1.0);
        }
    }
    set(&mut e, param::MONO, 1.0);
    set(&mut e, param::DIM, 0.1);
    set(&mut e, param::DELAY_MS, 250.0);
    g.bench_function("monitor_node_10_solos_mono_delay", |b| {
        b.iter(|| black_box(e.process_cycle()))
    });

    let mut gb = GraphBuilder::new(64, 48_000.0, 2);
    gb.add_node(
        "gen",
        generator::out::COUNT,
        &[Port::External(0), Port::External(1)],
        GenNode::new(48_000.0),
    )
    .unwrap();
    let mut e = serial(gb);
    e.external_mut(1).fill(0.1);
    use generator::param as gp;
    for (p, v) in [
        (gp::OSC_GAIN, 0.1),
        (gp::OSC_TYPE, 1.0),
        (gp::TB_A, 1.0),
        (gp::TB_B, 0.5),
        (gp::TB_SRC, 1.0),
    ] {
        set(&mut e, p, v);
    }
    g.bench_function("gen_node_pink_talk_ab", |b| {
        b.iter(|| black_box(e.process_cycle()))
    });

    // composer through the pipeline
    let st = x32_model::power_on();
    let (graph, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let n = graph.num_nodes();
    let mut e = serial_graph(graph);
    let mut pl = ParamPipeline::new(n, Vec::new(), PipelineConfig::default());
    pl.attach(&st, bind_console(&t).unwrap()).unwrap();
    pl.sync_all(&st, &mut e);
    let id = |p: &str| st.schema().lookup_param(p).unwrap();
    for (name, p, range) in [
        ("solo_toggle", id("/-stat/solosw/05"), 2),
        ("osc_dest_cycle", id("/config/osc/dest"), 26),
    ] {
        g.bench_function(name, |b| {
            b.iter_custom(|iters| {
                let mut dt = Duration::ZERO;
                for k in 0..iters {
                    st.set_raw(p, (k as i32 * 7 + 1) % range, 1).unwrap();
                    let t0 = Instant::now();
                    black_box(pl.apply(&mut e));
                    dt += t0.elapsed();
                }
                dt
            })
        });
    }
    g.finish();
}

fn serial_graph(graph: x32_engine::Graph) -> Engine {
    Engine::new(
        graph,
        EngineConfig {
            workers: 0,
            rt_workers: false,
            ..Default::default()
        },
    )
}

criterion_group!(benches, bench);

fn main() {
    benches();
    Criterion::default().configure_from_args().final_summary();
}
