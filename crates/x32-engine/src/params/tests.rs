//! Pipeline unit tests on recording processors (no audio).

use std::collections::HashMap;

use x32_model::{ParamStore, Value};

use super::console_map::{bind_console, layout};
use super::*;
use crate::graph::{NodeIo, ProcessCtx};
use crate::strip::{block, param, tap, Slot};
use crate::topology::{self, Placeholders, Topology};

#[derive(Default)]
struct Rec {
    log: Vec<ParamMsg>,
    commits: u32,
    state: HashMap<(u8, u16), f32>,
    model: HashMap<u8, u16>,
}

impl Processor for Rec {
    fn process(&mut self, _: &ProcessCtx, _: &mut NodeIo<'_>) {}
    fn set_param(&mut self, msg: &ParamMsg) {
        match *msg {
            ParamMsg::Commit => self.commits += 1,
            m => {
                self.log.push(m);
                match m {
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
    }
    fn telemetry(&mut self, out: &mut TelemetryWriter<'_>) {
        out.push(3, telemetry_kind::GAIN_REDUCTION_DB, self.log.len() as f32);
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

fn procs(n: usize) -> Procs {
    Procs((0..n).map(|_| Rec::default()).collect())
}

fn set(v: f32) -> ParamMsg {
    ParamMsg::Set {
        block: 1,
        param: 2,
        value: v,
    }
}

#[test]
fn direct_lane_delivers_in_order_with_one_commit_per_touched_node() {
    let mut p = procs(3);
    let mut q = ParamPipeline::new(
        3,
        vec![NodeId(0), NodeId(2)],
        PipelineConfig {
            direct_capacity: 8,
            direct_budget: 4,
            telemetry_every: 2,
            telemetry_capacity: 16,
            ..Default::default()
        },
    );
    let tx = q.sender();
    tx.send(NodeId(0), ParamMsg::Model { block: 1, model: 7 })
        .unwrap();
    tx.send(NodeId(0), set(1.0)).unwrap();
    tx.send(NodeId(9), set(2.0)).unwrap(); // unknown node: dropped
    tx.send(NodeId(2), set(3.0)).unwrap();
    tx.send(NodeId(2), set(4.0)).unwrap(); // over budget: next cycle
    assert_eq!(q.apply(&mut p).direct, 4);
    assert_eq!(
        p.0[0].log,
        [ParamMsg::Model { block: 1, model: 7 }, set(1.0)]
    );
    assert_eq!((p.0[0].commits, p.0[1].commits, p.0[2].commits), (1, 0, 1));
    assert_eq!(q.apply(&mut p).direct, 1);
    assert_eq!(p.0[2].log, [set(3.0), set(4.0)]);
    assert_eq!(p.0[2].commits, 2);
    assert_eq!(q.apply(&mut p), ApplyReport::default());
    for _ in 0..8 {
        tx.send(NodeId(1), set(0.0)).unwrap();
    }
    assert!(tx.send(NodeId(1), set(0.0)).is_err());

    let mut rx = q.telemetry_rx().unwrap();
    assert!(q.telemetry_rx().is_none());
    q.publish_telemetry(&mut p, 3); // not a polling cycle
    assert!(rx.pop().is_none());
    q.publish_telemetry(&mut p, 4);
    let t = rx.pop().unwrap();
    assert_eq!((t.node, t.block, t.value, t.cycle), (0, 3, 2.0, 4));
    assert_eq!(rx.pop().unwrap().node, 2);
    assert!(rx.pop().is_none());
    assert_eq!(rx.dropped(), 0);
}

fn console_pipeline(store: &ParamStore, budget: usize) -> (ParamPipeline, Procs, Topology) {
    let (graph, topo) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let n = graph.num_nodes();
    let map = bind_console(&topo).unwrap();
    let mut pl = ParamPipeline::new(
        n,
        Vec::new(),
        PipelineConfig {
            budget,
            ..Default::default()
        },
    );
    pl.attach(store, map).unwrap();
    let mut p = procs(n);
    pl.sync_all(store, &mut p);
    (pl, p, topo)
}

fn pid(st: &ParamStore, path: &str) -> x32_model::ParamId {
    st.schema().lookup_param(path).unwrap()
}

#[test]
fn plain_bindings_deliver_converted_values() {
    let st = ParamStore::new();
    let (mut pl, mut p, t) = console_pipeline(&st, 0);
    assert!(pl.attach(&st, bind_console(&t).unwrap()).is_err()); // consumer taken
    let ch3 = t.inputs[2].index();
    st.apply_line("/ch/03/mix ON  +0.0 ON -50 OFF   -oo", 1)
        .unwrap();
    st.apply_line(
        "/ch/03/dyn ON COMP RMS LOG -48.0 5.0 1 12.0 96 0.02  25 POST 0 100 OFF",
        1,
    )
    .unwrap();
    st.apply_line("/ch/03/eq/2 PEQ 1k00 +3.00 2.0", 1).unwrap();
    let r = pl.apply(&mut p);
    assert!(r.changes > 0 && !r.saturated);
    let s = &p.0[ch3].state;
    assert!((s[&(block::MIX, param::FADER)] - 1.0).abs() < 2e-3);
    assert_eq!(s[&(block::MIX, param::MUTE)], 0.0);
    let (l, r) = crate::mix::law::PAN_LAW.gains(-50.0);
    assert_eq!(s[&(block::MIX, param::PAN_L)], l);
    assert_eq!(s[&(block::MIX, param::PAN_R)], r);
    let dy = block::slot(Slot::Dyn);
    assert_eq!(s[&(dy, layout::dynamics::RATIO)], 5.0);
    assert_eq!(s[&(dy, layout::dynamics::THR)], -48.0);
    assert_eq!(s[&(dy, layout::dynamics::POS)], 1.0);
    let eq = block::slot(Slot::Eq);
    assert_eq!(s[&(eq, layout::eq::band(1, layout::eq::TYPE))], 2.0);
    assert!((s[&(eq, layout::eq::band(1, layout::eq::FREQ))] - 1000.0).abs() < 15.0);
    assert_eq!(s[&(eq, layout::eq::band(1, layout::eq::GAIN))], 3.0);
    assert_eq!(p.0[ch3].commits, 2); // sync + this cycle
                                     // mute
    st.set(pid(&st, "/ch/03/mix/on"), Value::Enum(0), 1)
        .unwrap();
    pl.apply(&mut p);
    assert_eq!(p.0[ch3].state[&(block::MIX, param::MUTE)], 1.0);
    // FX source: MIX3 -> input 2; INS -> silence
    st.apply_line("/fx/2/source MIX3 INS", 1).unwrap();
    pl.apply(&mut p);
    let fx2 = &p.0[t.fx[1].index()].state;
    assert_eq!(fx2[&(block::MIX, param::ROUTE)], 2.0);
    assert_eq!(fx2[&(block::MIX, param::ROUTE + 1)], -1.0);
}

#[test]
fn sends_compose_on_level_and_tap() {
    let st = ParamStore::new();
    let (mut pl, mut p, t) = console_pipeline(&st, 0);
    let bus = |p: &Procs, b: usize, s: usize, tp: u32| {
        p.0[t.buses[b].index()]
            .state
            .get(&(block::MIX, param::SEND + Topology::bus_send(s, tp)))
            .copied()
    };
    // sync wrote every input of every group: sends off
    assert_eq!(bus(&p, 0, 4, tap::IN), Some(0.0));
    assert_eq!(bus(&p, 0, 4, tap::L), Some(0.0));
    // a fresh store has every strip OFF (muted, so its sends are silent: crate::mix)
    st.apply_line("/ch/05/mix ON -oo OFF +0 OFF -oo", 1)
        .unwrap();
    st.apply_line("/main/st/mix ON -oo +0", 1).unwrap();
    st.apply_line("/ch/05/mix/01 ON  +0.0 +0 PRE 0", 1).unwrap();
    st.apply_line("/ch/05/mix/02 ON -6.0", 1).unwrap();
    pl.apply(&mut p);
    assert!((bus(&p, 0, 4, tap::PRE).unwrap() - 1.0).abs() < 1e-6);
    let g6 = bus(&p, 1, 4, tap::PRE).unwrap(); // the even send follows the odd type
    assert!((g6 - 0.501).abs() < 0.01, "{g6}");
    // tap change: PRE -> GRP zeroes PRE; unlinked busses: POST at the send's on (level ignored)
    st.apply_line("/ch/05/mix/01 ON  +0.0 +0 GRP 0", 1).unwrap();
    pl.apply(&mut p);
    assert_eq!(bus(&p, 0, 4, tap::PRE), Some(0.0));
    assert_eq!(bus(&p, 1, 4, tap::PRE), Some(0.0));
    assert_eq!(bus(&p, 0, 4, tap::POST), Some(1.0));
    assert_eq!(bus(&p, 1, 4, tap::POST), Some(1.0));
    // off
    st.apply_line("/ch/05/mix/01 OFF", 1).unwrap();
    pl.apply(&mut p);
    assert_eq!(bus(&p, 0, 4, tap::POST), Some(0.0));
    // LR / mono assign
    let main = |p: &Procs| {
        let (l, r) = Topology::main_send_strip(4);
        let m = &p.0[t.main.index()].state;
        (
            m[&(block::MIX, param::SEND + l)],
            m[&(block::MIX, param::SEND + r)],
        )
    };
    assert_eq!(main(&p), (0.0, 0.0)); // default st OFF
    st.apply_line("/ch/05/mix ON -10.0 ON +0 ON -6.0", 1)
        .unwrap();
    pl.apply(&mut p);
    assert_eq!(main(&p), (1.0, 1.0));
    let mc = p.0[t.mc.index()].state[&(block::MIX, param::SEND + Topology::mc_send_strip(4))];
    assert!((mc - 0.501).abs() < 0.01);
    // main LR -> matrix 2 (even: follows matrix 1's type), L + R at half
    st.apply_line("/main/st/mix/01 OFF -oo +0 PRE 0", 1)
        .unwrap();
    st.apply_line("/main/st/mix/02 ON +0.0", 1).unwrap();
    pl.apply(&mut p);
    let m2 = &p.0[t.matrices[1].index()].state;
    for ch in 0..2 {
        let g = m2[&(
            block::MIX,
            param::SEND + Topology::mtx_send_main(tap::PRE, ch),
        )];
        assert!((g - 0.5).abs() < 1e-6);
    }
}

#[test]
fn fx_type_switch_orders_model_before_params_across_cycles() {
    let st = ParamStore::new();
    // budget 1: the type and each parameter land in different cycles
    let (mut pl, mut p, t) = console_pipeline(&st, 1);
    let fx = t.fx[0].index();
    let s = st.schema();
    assert_eq!(p.0[fx].model[&block::FX_EFFECT], 0); // HALL
    assert_eq!(pl.current_model(0), Some(0));
    p.0[fx].log.clear();
    st.apply_line("/fx/1 DLY", 1).unwrap();
    let dly = s.fx_types().iter().position(|t| t.token == "DLY").unwrap() as u16;
    let r = pl.apply(&mut p);
    assert!(r.saturated && r.changes == 1);
    // Model first, then the full DLY parameter set (defaults from the type table)
    assert_eq!(
        p.0[fx].log[0],
        ParamMsg::Model {
            block: block::FX_EFFECT,
            model: dly
        }
    );
    let npar = s.fx_types()[dly as usize].params.len();
    assert_eq!(p.0[fx].log.len(), 1 + npar);
    for _ in 0..100 {
        pl.apply(&mut p);
    }
    assert_eq!(pl.apply(&mut p).changes, 0);
    // final state equals the store, decoded under the active definitions
    let map = pl.map();
    for (k, id) in s.params_of(s.fx_par_node(1)).enumerate().take(npar) {
        let want = map.eng_value(st.def_index(id), st.get_raw(id));
        assert_eq!(
            p.0[fx].state[&(block::FX_EFFECT, TARGET_BASE + k as u16)],
            want,
            "par {k}"
        );
    }
    // a value set right after a type switch is not lost (mirror)
    st.apply_line("/fx/1 PIT", 1).unwrap();
    st.set_raw(pid(&st, "/fx/1/par/01"), 3, 1).unwrap();
    while pl.apply(&mut p).changes > 0 {}
    let d = st.def_index(pid(&st, "/fx/1/par/01"));
    assert_eq!(
        p.0[fx].state[&(block::FX_EFFECT, TARGET_BASE)],
        pl.map().eng_value(d, 3)
    );
    // slot 5 uses its own type list; the Model carries the type number
    st.apply_line("/fx/5 GEQ", 1).unwrap();
    while pl.apply(&mut p).changes > 0 {}
    let geq = s.fx_types().iter().position(|t| t.token == "GEQ").unwrap() as u16;
    assert_eq!(p.0[t.fx[4].index()].model[&block::FX_EFFECT], geq);
}

#[test]
fn console_map_binds_every_engine_parameter() {
    let (_, topo) = topology::build(64, 48_000.0, &mut Placeholders).unwrap();
    let map = bind_console(&topo).unwrap();
    let s = x32_model::Schema::get();
    // every field of every bound strip node is bound, except the documented X036/X038 leftovers
    let skip: [&str; 0] = [];
    let mut n = 0;
    for node in s.nodes() {
        let path = s.path(node);
        let strip = ["/ch/", "/auxin/", "/fxrtn/", "/bus/", "/main/", "/mtx/"]
            .iter()
            .any(|p| path.starts_with(p));
        let kind = path
            .rsplit('/')
            .find(|c| c.parse::<u32>().is_err())
            .unwrap_or("");
        let bound_kinds = [
            "preamp", "delay", "gate", "filter", "dyn", "eq", "insert", "mix",
        ];
        if !strip || !bound_kinds.contains(&kind) {
            continue;
        }
        for id in s.params_of(node) {
            let name = s.field_name(id);
            let send =
                path.matches("/mix/").count() == 1 && path.len() > path.find("/mix/").unwrap() + 5;
            if send && skip.contains(&name) {
                continue;
            }
            assert!(map.binding_of(id).is_some(), "{path}/{name} unbound");
            n += 1;
        }
    }
    assert!(n > 4000, "{n}");
    for slot in 1..=8 {
        assert!(map.binding_of(s.fx_type_param(slot)).is_some());
    }
    assert_eq!(map.num_bound(), map.bound().len());
    assert!(map
        .mix_field(s.lookup_param("/ch/01/mix/01/panFollow").unwrap())
        .is_some());
}
