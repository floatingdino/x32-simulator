//! [`RoutingControl`]: reads the routing-relevant state from the X32 [`ParamStore`] (X010),
//! resolves it into a [`RoutingTable`] and publishes it to the RT routers (control thread).

use x32_model::{NodeId, ParamId, ParamStore, Schema};

use crate::topology::{StripRef, Topology, AUX_INS, CHANNELS, FX_RETURNS};

use super::addr::{mute_strip, MUTE_STRIPS};
use super::table::{InBlocks, OutCfg, RoutSwitch, RoutingConfig, RoutingTable};
use super::RoutingSender;
use crate::mix::MuteState;

/// Every parameter id the routing depends on, looked up once.
struct Ids {
    switch: ParamId,
    rec: [ParamId; 5],
    play: [ParamId; 5],
    aes50: [[ParamId; 6]; 2],
    card: [ParamId; 4],
    local_out: [ParamId; 4],
    user_in: [ParamId; 32],
    user_out: [ParamId; 48],
    ch_source: [ParamId; CHANNELS],
    aux_source: [ParamId; AUX_INS],
    out_main: [[ParamId; 3]; 16],
    out_aux: [[ParamId; 3]; 6],
    out_p16: [[ParamId; 3]; 16],
    out_aes: [[ParamId; 3]; 2],
    out_rec: [[ParamId; 2]; 2],
    talk_source: ParamId,
    mute_groups: [ParamId; 6],
    /// `/config/mono/link` (M/C follows main LR's mute, X065).
    mono_link: ParamId,
    dca_on: [ParamId; 8],
    /// Per mute strip: `mix/on`, `grp/dca`, `grp/mute`.
    strip_mute: [[ParamId; 3]; MUTE_STRIPS],
}

fn node(s: &Schema, path: &str) -> NodeId {
    s.lookup_node(path)
        .unwrap_or_else(|| panic!("schema node {path}"))
}

/// The first `N` parameters of node `path`.
fn fields<const N: usize>(s: &Schema, path: &str) -> [ParamId; N] {
    let mut it = s.params_of(node(s, path));
    std::array::from_fn(|_| it.next().unwrap_or_else(|| panic!("{path}: fields")))
}

/// Field `k` of node `path`.
fn field(s: &Schema, path: &str, k: usize) -> ParamId {
    s.params_of(node(s, path))
        .nth(k)
        .unwrap_or_else(|| panic!("{path}: field {k}"))
}

fn strip_path(s: StripRef) -> String {
    match s {
        StripRef::Ch(i) => format!("/ch/{:02}", i + 1),
        StripRef::AuxIn(i) => format!("/auxin/{:02}", i + 1),
        StripRef::FxRtn(i) => format!("/fxrtn/{:02}", i + 1),
        StripRef::Bus(i) => format!("/bus/{:02}", i + 1),
        StripRef::Main => "/main/st".into(),
        StripRef::Mc => "/main/m".into(),
        StripRef::Mtx(i) => format!("/mtx/{:02}", i + 1),
    }
}

impl Ids {
    fn new(s: &Schema) -> Self {
        let n2 = |k: usize| format!("{:02}", k + 1);
        let outs = |kind: &str, k: usize| fields::<3>(s, &format!("/outputs/{kind}/{}", n2(k)));
        Ids {
            switch: field(s, "/config/routing", 0),
            rec: fields(s, "/config/routing/IN"),
            play: fields(s, "/config/routing/PLAY"),
            aes50: [
                fields(s, "/config/routing/AES50A"),
                fields(s, "/config/routing/AES50B"),
            ],
            card: fields(s, "/config/routing/CARD"),
            local_out: fields(s, "/config/routing/OUT"),
            user_in: fields(s, "/config/userrout/in"),
            user_out: fields(s, "/config/userrout/out"),
            ch_source: std::array::from_fn(|k| field(s, &format!("/ch/{}/config", n2(k)), 3)),
            aux_source: std::array::from_fn(|k| field(s, &format!("/auxin/{}/config", n2(k)), 3)),
            out_main: std::array::from_fn(|k| outs("main", k)),
            out_aux: std::array::from_fn(|k| outs("aux", k)),
            out_p16: std::array::from_fn(|k| outs("p16", k)),
            out_aes: std::array::from_fn(|k| outs("aes", k)),
            out_rec: std::array::from_fn(|k| fields(s, &format!("/outputs/rec/{}", n2(k)))),
            talk_source: field(s, "/config/talk", 1),
            mute_groups: fields(s, "/config/mute"),
            mono_link: field(s, "/config/mono", 1),
            dca_on: std::array::from_fn(|k| field(s, &format!("/dca/{}", k + 1), 0)),
            strip_mute: std::array::from_fn(|i| {
                let p = strip_path(mute_strip(i));
                let [dca, mute] = fields::<2>(s, &format!("{p}/grp"));
                [field(s, &format!("{p}/mix"), 0), dca, mute]
            }),
        }
    }

    fn all(&self) -> Vec<ParamId> {
        let mut v = vec![self.switch, self.talk_source];
        v.extend(self.rec.iter().chain(&self.play));
        v.extend(self.aes50.iter().flatten());
        v.extend(self.card.iter().chain(&self.local_out));
        v.extend(self.user_in.iter().chain(&self.user_out));
        v.extend(self.ch_source.iter().chain(&self.aux_source));
        for o in [
            &self.out_main[..],
            &self.out_aux,
            &self.out_p16,
            &self.out_aes,
        ] {
            v.extend(o.iter().flatten());
        }
        v.extend(self.out_rec.iter().flatten());
        v.extend(self.mute_groups.iter().chain(&self.dca_on));
        v.push(self.mono_link);
        v.extend(self.strip_mute.iter().flatten());
        v
    }
}

/// Control-side routing state: reads [`RoutingConfig`] from a [`ParamStore`], resolves it
/// against the console [`Topology`] and publishes changed tables to the RT routers.
///
/// Call [`RoutingControl::refresh`] after the store changed (scene load, OSC sets) or
/// periodically; it is cheap when nothing routing-related changed. [`RoutingControl::affects`]
/// tells whether a parameter change needs a refresh.
pub struct RoutingControl {
    ids: Ids,
    affects: Box<[bool]>,
    topo: Topology,
    sender: RoutingSender,
    last: Option<RoutingConfig>,
    soundcheck: bool,
    soundcheck_strips: usize,
}

impl RoutingControl {
    /// Attach to the routers fed by `sender` (from [`crate::Console::take_routing`]) of the
    /// console built as `topo`. Nothing is published until [`RoutingControl::refresh`].
    pub fn new(topo: Topology, sender: RoutingSender) -> Self {
        let ids = Ids::new(Schema::get());
        let affects = Self::affects_table_of(&ids);
        Self {
            ids,
            affects,
            topo,
            sender,
            last: None,
            soundcheck: false,
            soundcheck_strips: 0,
        }
    }

    fn affects_table_of(ids: &Ids) -> Box<[bool]> {
        let mut affects = vec![false; Schema::get().param_count()].into_boxed_slice();
        for id in ids.all() {
            affects[id.index()] = true;
        }
        affects
    }

    /// [`RoutingControl::affects`] for every parameter, indexed by [`ParamId::index`], without a
    /// console (e.g. for a store hook registered before any console exists).
    pub fn affects_table() -> Box<[bool]> {
        Self::affects_table_of(&Ids::new(Schema::get()))
    }

    /// Switch virtual soundcheck ([`super::soundcheck`]) on or off. Takes effect at the next
    /// [`RoutingControl::refresh`] (which then always republishes). Never touches the store.
    pub fn set_soundcheck(&mut self, on: bool) {
        if on != self.soundcheck {
            self.soundcheck = on;
            self.last = None;
        }
    }

    /// Whether virtual soundcheck is on.
    pub fn soundcheck(&self) -> bool {
        self.soundcheck
    }

    /// Input strips the last refresh fed from card in because of virtual soundcheck.
    pub fn soundcheck_strips(&self) -> usize {
        self.soundcheck_strips
    }

    /// The routing config of the last refresh.
    pub fn last_config(&self) -> Option<&RoutingConfig> {
        self.last.as_ref()
    }

    /// Whether a change of parameter `id` can change the routing.
    pub fn affects(&self, id: ParamId) -> bool {
        self.affects.get(id.index()).copied().unwrap_or(false)
    }

    /// The current routing state of `store`.
    pub fn config(&self, store: &ParamStore) -> RoutingConfig {
        let ids = &self.ids;
        let g = |id: ParamId| store.get_raw(id);
        let u8s = |a: &[ParamId]| -> Vec<u8> { a.iter().map(|&i| g(i) as u8).collect() };
        let blocks = |a: &[ParamId; 5]| {
            let v = u8s(a);
            InBlocks {
                blocks: [v[0], v[1], v[2], v[3]],
                aux: v[4],
            }
        };
        let out = |f: &[ParamId]| OutCfg {
            src: g(f[0]),
            pos: g(f[1]),
            invert: f.get(2).is_some_and(|&i| g(i) != 0),
        };
        let mute = mute_state(ids, store);
        RoutingConfig {
            switch: if g(ids.switch) == 1 {
                RoutSwitch::Play
            } else {
                RoutSwitch::Rec
            },
            rec: blocks(&ids.rec),
            play: blocks(&ids.play),
            aes50: ids.aes50.map(|a| a.map(|i| g(i) as u8)),
            card: ids.card.map(|i| g(i) as u8),
            local_out: ids.local_out.map(|i| g(i) as u8),
            user_in: ids.user_in.map(g),
            user_out: ids.user_out.map(g),
            ch_source: ids.ch_source.map(g),
            aux_source: ids.aux_source.map(g),
            out_main: ids.out_main.map(|f| out(&f)),
            out_aux: ids.out_aux.map(|f| out(&f)),
            out_p16: ids.out_p16.map(|f| out(&f)),
            out_aes: ids.out_aes.map(|f| out(&f)),
            out_rec: ids.out_rec.map(|f| out(&f)),
            talk_ext: g(ids.talk_source) == 1,
            muted: mute.all_muted(),
        }
    }

    /// Resolve the store's routing and publish it if it changed since the last refresh (or on
    /// the first call). Also frees tables the routers have retired. Returns whether a table was
    /// published. Control thread (allocates).
    pub fn refresh(&mut self, store: &ParamStore) -> bool {
        self.sender.collect();
        let cfg = self.config(store);
        if self.last.as_ref() == Some(&cfg) {
            return false;
        }
        let mut table = RoutingTable::resolve(&cfg, &self.topo);
        self.soundcheck_strips = if self.soundcheck {
            super::soundcheck::apply(&cfg, &mut table)
        } else {
            0
        };
        self.last = Some(cfg);
        if *self.sender.latest() == table {
            return false;
        }
        self.sender.publish(table);
        true
    }

    /// The most recently published table.
    pub fn table(&self) -> &RoutingTable {
        self.sender.latest()
    }

    /// The publisher (e.g. to check [`crate::swap::TableSender::settled`]).
    pub fn sender(&mut self) -> &mut RoutingSender {
        &mut self.sender
    }
}

/// The shared effective-mute inputs ([`crate::mix::MuteState`], the same computation the mix
/// composer uses for `POST` and sends) read from `store`.
fn mute_state(ids: &Ids, store: &ParamStore) -> MuteState {
    let g = |id: ParamId| store.get_raw(id);
    let mut m = MuteState {
        mc_link: g(ids.mono_link) != 0,
        ..MuteState::default()
    };
    for (k, &i) in ids.mute_groups.iter().enumerate() {
        m.groups |= ((g(i) != 0) as u8) << k;
    }
    for (k, &i) in ids.dca_on.iter().enumerate() {
        m.dca_muted |= ((g(i) == 0) as u8) << k;
    }
    for (i, &[on, dca, mute]) in ids.strip_mute.iter().enumerate() {
        m.on[i] = g(on) != 0;
        m.dca[i] = g(dca) as u8;
        m.mgrp[i] = g(mute) as u8;
    }
    m
}

/// Input strips the mute table covers (compile-time layout check).
const _: () = assert!(MUTE_STRIPS == CHANNELS + AUX_INS + FX_RETURNS + 16 + 2 + 6);
