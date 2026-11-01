//! X03A acceptance: a scene recall of `fixtures/Rivers.scn` (loaded line by line through
//! x32-model `apply_line`) reaches the RT processors within two blocks, with every bound value
//! equal to the store's, and without audible steps.
//!
//! * `rivers_recall_state_within_two_blocks`: the console bindings on recording processors;
//!   after two `apply`s the queue is empty and every processor holds exactly what the store says
//!   (plain values, composed send / assign gains, FX types and parameters).
//! * `rivers_recall_audio_is_glitch_free`: the real console graph (placeholder blocks, 3
//!   workers) running DC through every channel while Rivers is recalled and then reset: input
//!   strips reach their final gain within two blocks and no output moves by more than a small
//!   fraction of its total change in one sample.

use std::collections::HashMap;
use std::time::Duration;

use x32_engine::graph::{NodeIo, ProcessCtx, Processor};
use x32_engine::params::console_map::{bind_console, strip_prefix};
use x32_engine::params::{ParamMsg, ParamPipeline, PipelineConfig, ProcessorAccess, TARGET_BASE};
use x32_engine::strip::{block, param, tap};
use x32_engine::topology::{self, Placeholders, StripRef, Topology, BUSES, INPUT_STRIPS};
use x32_engine::{Console, ConsoleConfig, EngineConfig, NodeId, Port};
use x32_model::{ParamStore, Value};

fn rivers() -> Vec<String> {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    let text = std::fs::read_to_string(p).expect("fixtures/Rivers.scn");
    text.lines()
        .skip(1) // #4.0# header
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn recall(st: &ParamStore, lines: &[String]) {
    for l in lines {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
}

#[derive(Default)]
struct Rec {
    state: HashMap<(u8, u16), f32>,
    model: HashMap<u8, u16>,
}

impl Processor for Rec {
    fn process(&mut self, _: &ProcessCtx, _: &mut NodeIo<'_>) {}
    fn set_param(&mut self, msg: &ParamMsg) {
        match *msg {
            ParamMsg::Set {
                block,
                param,
                value,
            } => {
                self.state.insert((block, param), value);
            }
            ParamMsg::Model { block, model } => {
                self.model.insert(block, model);
            }
            ParamMsg::Commit => {}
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

fn db_gain(st: &ParamStore, path: &str) -> f32 {
    let id = st.schema().lookup_param(path).unwrap();
    match st.get(id) {
        Some(Value::Float(db)) if db <= x32_model::FADER_MIN_DB => 0.0,
        Some(Value::Float(db)) => 10f32.powf(db / 20.0),
        v => panic!("{path}: {v:?}"),
    }
}

fn raw(st: &ParamStore, path: &str) -> i32 {
    st.get_raw(st.schema().lookup_param(path).unwrap())
}

#[test]
fn rivers_recall_state_within_two_blocks() {
    let st = ParamStore::new();
    let (graph, t) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let mut p = Procs((0..graph.num_nodes()).map(|_| Rec::default()).collect());
    let mut pl = ParamPipeline::new(graph.num_nodes(), Vec::new(), PipelineConfig::default());
    pl.attach(&st, bind_console(&t).unwrap()).unwrap();
    pl.sync_all(&st, &mut p);
    assert_eq!(pl.apply(&mut p).changes, 0);

    let lines = rivers();
    recall(&st, &lines);
    let a = pl.apply(&mut p);
    let b = pl.apply(&mut p);
    let c = pl.apply(&mut p);
    eprintln!(
        "Rivers recall: {} + {} changes, {} + {} messages, budget {}",
        a.changes,
        b.changes,
        a.messages,
        b.messages,
        pl.budget()
    );
    assert!(a.changes > 3000, "{a:?}");
    assert_eq!(c.changes, 0, "not drained within two blocks");

    // every plain / FX binding holds the store's value
    let s = st.schema();
    let map = pl.map();
    let mut checked = 0;
    for &id in map.bound() {
        let Some((node, blk, Some(prm))) = map.binding_of(id) else {
            continue;
        };
        let want = if prm >= TARGET_BASE {
            let d = st.def_index(id);
            if s.def_at(d).kind == x32_model::Kind::Unused {
                continue;
            }
            map.eng_value(d, st.get_raw(id))
        } else {
            map.plain_value(id, st.get_raw(id)).unwrap()
        };
        let got = p.0[node.index()].state.get(&(blk, prm)).copied();
        let mut path = String::new();
        s.write_param_path(id, &mut path).unwrap();
        assert_eq!(got, Some(want), "{path}");
        checked += 1;
    }
    assert!(checked > 3000, "{checked}");
    for slot in 1..=8 {
        let want = s
            .fx_type_number(slot, st.get_raw(s.fx_type_param(slot)))
            .unwrap() as u16;
        assert_eq!(p.0[t.fx[slot - 1].index()].model[&block::FX_EFFECT], want);
    }

    // composed sends: gain on the selected tap only
    let send =
        |node: NodeId, input: u16| p.0[node.index()].state[&(block::MIX, param::SEND + input)];
    let taps = [tap::IN, tap::PRE_EQ, tap::POST_EQ, tap::PRE, tap::POST];
    let mut on_sends = 0;
    for i in 0..INPUT_STRIPS {
        let pre = strip_prefix(StripRef::input(i));
        for bus in 0..BUSES {
            let sp = format!("{pre}/mix/{:02}", bus + 1);
            let odd = format!("{pre}/mix/{:02}", bus / 2 * 2 + 1);
            let ty = raw(&st, &format!("{odd}/type")) as usize;
            let g = if raw(&st, &format!("{sp}/on")) != 0 {
                db_gain(&st, &format!("{sp}/level"))
            } else {
                0.0
            };
            let grp = if bus % 2 == 0 { tap::L } else { tap::R };
            for (k, tp) in taps.iter().copied().chain([grp]).enumerate() {
                let want = if k == ty { g } else { 0.0 };
                let got = send(t.buses[bus], Topology::bus_send(i, tp));
                assert!((got - want).abs() <= 1e-6 * want.max(1.0), "{sp} tap {k}");
            }
            on_sends += (g > 0.0) as usize;
        }
        let (l, r) = Topology::main_send_strip(i);
        let st_on = raw(&st, &format!("{pre}/mix/st")) as f32;
        assert_eq!(
            (send(t.main, l), send(t.main, r)),
            (st_on, st_on),
            "{pre} LR"
        );
        let mono = if raw(&st, &format!("{pre}/mix/mono")) != 0 {
            db_gain(&st, &format!("{pre}/mix/mlevel"))
        } else {
            0.0
        };
        let got = send(t.mc, Topology::mc_send_strip(i));
        assert!((got - mono).abs() < 1e-6, "{pre} mono");
    }
    assert!(on_sends > 100, "{on_sends}");
}

fn console() -> Console {
    Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..Default::default()
    })
    .unwrap()
}

/// Runs `cycles` cycles with DC `x` on every card input, collecting a port per cycle.
fn run(c: &mut Console, cycles: usize, x: f32, ports: &[Port], out: &mut [Vec<f32>]) {
    for _ in 0..cycles {
        c.cycle(|_, b| b.fill(x), |_, _| {});
        for (k, &p) in ports.iter().enumerate() {
            out[k].extend_from_slice(c.port(p));
        }
    }
}

/// Largest sample-to-sample jump relative to the signal's total excursion.
fn worst_step(y: &[f32]) -> (f32, f32) {
    let lo = y.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = y.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let step = y
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    (step, hi - lo)
}

#[test]
fn rivers_recall_audio_is_glitch_free() {
    let st = ParamStore::new();
    let mut c = console();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let x = 0.1;
    // channel POST taps, main L/R POST, M/C, bus 1, matrix 1
    let mut ports: Vec<Port> = (0..32)
        .map(|k| Port::node(t.inputs[k], tap::POST))
        .collect();
    ports.push(Port::node(t.main, tap::stereo(tap::POST, 0)));
    ports.push(Port::node(t.main, tap::stereo(tap::POST, 1)));
    ports.push(Port::node(t.mc, tap::POST));
    ports.push(Port::node(t.buses[0], tap::POST));
    ports.push(Port::node(t.matrices[0], tap::POST));
    let mut out = vec![Vec::new(); ports.len()];
    run(&mut c, 4, x, &ports, &mut out);
    let n0 = out[0].len();

    // recall between two cycles (as the control thread would, mid-stream)
    recall(&st, &rivers());
    let mut reports = Vec::new();
    for _ in 0..6 {
        run(&mut c, 1, x, &ports, &mut out);
        reports.push(c.last_apply());
    }
    assert!(reports[0].changes > 3000);
    assert!(reports[2..].iter().all(|r| r.changes == 0), "{reports:?}");

    // input strips: final gain (fader, mute) from the second block after the recall on
    let blk = c.block();
    for (k, y) in out.iter().enumerate().take(32) {
        let pre = strip_prefix(StripRef::Ch(k as u8));
        let on = raw(&st, &format!("{pre}/mix/on")) != 0;
        let want = if on {
            x * db_gain(&st, &format!("{pre}/mix/fader"))
        } else {
            0.0
        };
        let y = &y[n0 + blk..];
        assert!(
            y.iter().all(|&v| (v - want).abs() <= 1e-6),
            "{pre}: {} want {want}",
            y[0]
        );
    }

    // back to the defaults (everything silent): the same glitch-free fade out
    st.reset_to_defaults();
    run(&mut c, 6, x, &ports, &mut out);

    // A one-block linear ramp moves by range/64 per sample; a path through up to six gain stages
    // that all ramp in the same block (strip fader, pan, LR assign, main fader, main pan, ...)
    // is a product of linear ramps whose slope is at most 6/64 of the change. A step (hard
    // switch) would be the whole range in one sample.
    let mut worst = 0.0f32;
    for (k, y) in out.iter().enumerate() {
        let (step, range) = worst_step(&y[n0 - blk..]);
        if range == 0.0 {
            continue;
        }
        worst = worst.max(step / range);
        assert!(
            step <= range * 6.0 / 64.0,
            "port {k}: step {step} of range {range} (a hard switch would be the whole range)"
        );
    }
    eprintln!(
        "worst per-sample step: {:.4} of the total change (1/64 = 0.0156)",
        worst
    );
    // main LR moved at all (the recall assigns channels to LR)
    assert!(worst_step(&out[32]).1 > 0.0);
}
