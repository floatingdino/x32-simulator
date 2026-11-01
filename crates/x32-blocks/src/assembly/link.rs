//! Stereo-link parameter mirroring (X035, control side): while a pair is linked
//! (`/config/chlink`, `auxlink`, `fxlink`, `buslink`, `mtxlink`) the console keeps both strips'
//! parameters equal, so an edit of one side (X32-Edit, OSC, recall) also sets the other and every
//! client sees both. Linking a pair copies the odd strip's settings to the even one.
//!
//! What is mirrored (field paths below the strip prefix):
//!
//! | strips | always | `/config/linkcfg` field |
//! |---|---|---|
//! | ch | `mix/{st,mono,mlevel}`, sends `mix/NN/*` (not `pan`), `insert/{on,pos}`, `grp/*`, `automix/*` | `hadly`: `preamp/{trim,hpon,hpslope,hpf}`, `delay/*`; `eq`: `eq/*`; `dyn`: `gate/*`, `dyn/*`; `fdrmute`: `mix/{fader,on}` |
//! | aux in, FX return, bus, matrix | every processing / mix parameter | - |
//!
//! Never mirrored: `config/*` (name, icon, colour, source), `preamp/invert`, `mix/pan` and send
//! `pan` (balance per side \[I]), `insert/sel` (each side uses its own FX half). Headamp gains of a
//! linked pair's sources (`hadly`) are not mirrored (the headamp is a property of the source;
//! follow-up). Which fields the console really links outside the `linkcfg` categories is \[I]
//! (hardware check, X062).
//!
//! The mirror is a store hook ([`x32_model::Hook`]) that runs on the setting thread (never on the
//! audio thread): register it with [`LinkMirror::install`] before sharing the store, then
//! [`LinkMirror::attach`] the shared store. Mirrored sets use [`ORIGIN_LOCAL`] so every client is
//! told. Re-entrancy terminates: the echo of a mirrored set finds the value unchanged.

use std::sync::{Arc, OnceLock, Weak};

use x32_model::store::ORIGIN_LOCAL;
use x32_model::{Change, ParamId, ParamStore, Schema};

const NONE: u16 = u16::MAX;

#[derive(Clone, Copy, Debug)]
struct Entry {
    partner: u16,
    /// The pair's link flag.
    flag: u16,
    /// `linkcfg` field gating it (`NONE`: always while linked).
    cfg: u16,
    /// This is the odd (left) strip of the pair.
    odd: bool,
}

struct Table {
    entries: Box<[Option<Entry>]>,
    /// Link flags and `linkcfg` fields (a switch to ON copies odd -> even).
    switches: Box<[bool]>,
}

/// Handle of an installed mirror (see the module docs).
#[derive(Clone)]
pub struct LinkMirror {
    table: Arc<Table>,
    store: Arc<OnceLock<Weak<ParamStore>>>,
}

/// Strip families with odd/even linking: (path prefix, count, link node).
const FAMILIES: [(&str, usize, &str); 5] = [
    ("/ch/", 32, "/config/chlink"),
    ("/auxin/", 8, "/config/auxlink"),
    ("/fxrtn/", 8, "/config/fxlink"),
    ("/bus/", 16, "/config/buslink"),
    ("/mtx/", 6, "/config/mtxlink"),
];

/// Which `linkcfg` field gates `rest` (the path below `/ch/NN/`): `Some(None)` = always,
/// `Some(Some(f))` = while `linkcfg/f` is ON, `None` = never mirrored.
fn ch_class(rest: &str) -> Option<Option<&'static str>> {
    let top = rest.split('/').next().unwrap_or("");
    Some(match top {
        "preamp" => match rest {
            "preamp/invert" => return None,
            _ => Some("hadly"),
        },
        "delay" => Some("hadly"),
        "eq" => Some("eq"),
        "gate" | "dyn" => Some("dyn"),
        "mix" => match rest {
            "mix/fader" | "mix/on" => Some("fdrmute"),
            "mix/pan" => return None,
            r if r.ends_with("/pan") => return None,
            _ => None,
        },
        "insert" => match rest {
            "insert/sel" => return None,
            _ => None,
        },
        "grp" | "automix" => None,
        _ => return None,
    })
}

/// Other families: everything below the strip except config, polarity, pans and insert source.
fn other_class(rest: &str) -> bool {
    !(rest.starts_with("config/")
        || rest == "preamp/invert"
        || rest == "insert/sel"
        || rest == "mix/pan"
        || (rest.starts_with("mix/") && rest.ends_with("/pan")))
}

impl Table {
    fn build(s: &Schema) -> Self {
        let n = s.param_count();
        let mut entries = vec![None; n];
        let mut switches = vec![false; n];
        let cfg = |f: &str| {
            s.lookup_param(&format!("/config/linkcfg/{f}"))
                .map_or(NONE, |p| p.0)
        };
        for f in ["hadly", "eq", "dyn", "fdrmute"] {
            if let Some(p) = s.lookup_param(&format!("/config/linkcfg/{f}")) {
                switches[p.index()] = true;
            }
        }
        let mut path = String::new();
        for (i, slot) in entries.iter_mut().enumerate() {
            let id = ParamId(i as u16);
            path.clear();
            if s.write_param_path(id, &mut path).is_err() {
                continue;
            }
            for (prefix, count, link) in FAMILIES {
                let Some(tail) = path.strip_prefix(prefix) else {
                    continue;
                };
                let Some((num, rest)) = tail.split_once('/') else {
                    continue;
                };
                let Ok(k) = num.parse::<usize>() else {
                    continue;
                };
                if k == 0 || k > count {
                    continue;
                }
                let gate = if prefix == "/ch/" {
                    match ch_class(rest) {
                        Some(g) => g.map_or(NONE, cfg),
                        None => continue,
                    }
                } else if other_class(rest) {
                    NONE
                } else {
                    continue;
                };
                let k0 = k - 1;
                let (odd, partner) = (k0 % 2 == 0, (k0 ^ 1) + 1);
                let width = num.len();
                let ppath = format!("{prefix}{partner:0width$}/{rest}");
                let pair = k0 / 2;
                let fpath = format!("{link}/{}-{}", 2 * pair + 1, 2 * pair + 2);
                let (Some(p), Some(flag)) = (s.lookup_param(&ppath), s.lookup_param(&fpath)) else {
                    continue;
                };
                switches[flag.index()] = true;
                *slot = Some(Entry {
                    partner: p.0,
                    flag: flag.0,
                    cfg: gate,
                    odd,
                });
            }
        }
        Self {
            entries: entries.into(),
            switches: switches.into(),
        }
    }

    fn active(&self, st: &ParamStore, e: &Entry) -> bool {
        st.get_raw(ParamId(e.flag)) != 0 && (e.cfg == NONE || st.get_raw(ParamId(e.cfg)) != 0)
    }

    fn on_change(&self, st: &ParamStore, c: &Change) {
        let i = c.param as usize;
        if let Some(Some(e)) = self.entries.get(i) {
            if self.active(st, e) {
                let p = ParamId(e.partner);
                if st.get_raw(p) != c.raw {
                    let _ = st.set_raw(p, c.raw, ORIGIN_LOCAL);
                }
            }
        } else if self.switches.get(i).copied().unwrap_or(false) && c.raw != 0 {
            // a pair was linked (or a linkcfg category switched on): copy odd -> even
            for (k, e) in self.entries.iter().enumerate() {
                let Some(e) = e else { continue };
                if e.odd && (e.flag == c.param || e.cfg == c.param) && self.active(st, e) {
                    let raw = st.get_raw(ParamId(k as u16));
                    let p = ParamId(e.partner);
                    if st.get_raw(p) != raw {
                        let _ = st.set_raw(p, raw, ORIGIN_LOCAL);
                    }
                }
            }
        }
    }
}

impl LinkMirror {
    /// Register the mirror hook on `store` (before it is shared). Builds the mirror table
    /// (control thread, allocates).
    pub fn install(store: &mut ParamStore) -> Self {
        let table = Arc::new(Table::build(store.schema()));
        let cell: Arc<OnceLock<Weak<ParamStore>>> = Arc::new(OnceLock::new());
        let (t, c) = (table.clone(), cell.clone());
        store.add_hook(Box::new(move |ch: &Change| {
            if let Some(st) = c.get().and_then(Weak::upgrade) {
                t.on_change(&st, ch);
            }
        }));
        Self { table, store: cell }
    }

    /// Start mirroring on the shared `store` (the one the hook was installed on).
    pub fn attach(&self, store: &Arc<ParamStore>) {
        let _ = self.store.set(Arc::downgrade(store));
    }

    /// The parameter mirrored with `id` (when its pair is linked), if any.
    pub fn partner(&self, id: ParamId) -> Option<ParamId> {
        self.table
            .entries
            .get(id.index())
            .copied()
            .flatten()
            .map(|e| ParamId(e.partner))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &ParamStore, p: &str) -> ParamId {
        s.schema().lookup_param(p).unwrap_or_else(|| panic!("{p}"))
    }

    #[test]
    fn mirrors_linked_pairs_by_linkcfg() {
        let mut st = ParamStore::new();
        let m = LinkMirror::install(&mut st);
        let st = Arc::new(st);
        m.attach(&st);
        let g1 = id(&st, "/ch/01/eq/2/g");
        let g2 = id(&st, "/ch/02/eq/2/g");
        assert_eq!(m.partner(g1), Some(g2));
        assert_eq!(m.partner(id(&st, "/ch/01/mix/pan")), None);
        assert_eq!(m.partner(id(&st, "/ch/01/preamp/invert")), None);
        assert_eq!(m.partner(id(&st, "/ch/01/config/name")), None);
        assert_eq!(
            m.partner(id(&st, "/mtx/06/eq/1/f")),
            Some(id(&st, "/mtx/05/eq/1/f"))
        );
        // unlinked: independent
        st.set_raw(g1, 10, 0).unwrap();
        assert_ne!(st.get_raw(g2), 10);
        // link 1-2: odd copied to even, then edits of either side mirror
        st.apply_line("/config/linkcfg ON ON ON ON", 0).unwrap();
        st.set_raw(id(&st, "/config/chlink/1-2"), 1, 0).unwrap();
        assert_eq!(st.get_raw(g2), 10);
        st.set_raw(g2, 20, 7).unwrap();
        assert_eq!(st.get_raw(g1), 20);
        let thr = id(&st, "/ch/02/dyn/thr");
        st.set_raw(id(&st, "/ch/01/dyn/thr"), 33, 7).unwrap();
        assert_eq!(st.get_raw(thr), 33);
        // pan and polarity stay per side
        st.set_raw(id(&st, "/ch/01/mix/pan"), 5, 7).unwrap();
        assert_ne!(st.get_raw(id(&st, "/ch/02/mix/pan")), 5);
        // linkcfg eq OFF: EQ independent, dynamics still linked
        st.set_raw(id(&st, "/config/linkcfg/eq"), 0, 0).unwrap();
        st.set_raw(g1, 5, 7).unwrap();
        assert_eq!(st.get_raw(g2), 20);
        st.set_raw(id(&st, "/ch/01/dyn/thr"), 44, 7).unwrap();
        assert_eq!(st.get_raw(thr), 44);
        // other families follow their own link flags
        let a1 = id(&st, "/auxin/03/mix/fader");
        let a2 = id(&st, "/auxin/04/mix/fader");
        st.set_raw(id(&st, "/config/auxlink/3-4"), 1, 0).unwrap();
        st.set_raw(a1, 500, 7).unwrap();
        assert_eq!(st.get_raw(a2), 500);
    }
}
