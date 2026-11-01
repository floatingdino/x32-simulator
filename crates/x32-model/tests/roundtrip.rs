//! Round trips for every node of the tree: value -> OSC float -> value and
//! text -> value -> text, for every parameter (every FX type for `/fx/N/par`).
//!
//! The fast tests cover every parameter at its edge/mid steps and every distinct definition at
//! every step; `every_param_every_step` (ignored, `make check-full`) walks every step of every
//! parameter through the store (ints with huge ranges are sampled to <= 4096 values).

use x32_model::{FieldDef, Kind, ParamId, ParamStore, Schema};

/// Steps to test for a definition: all, or `max` evenly spaced plus the edges.
fn steps(d: &FieldDef, max: usize) -> Vec<i32> {
    let (a, b) = d.range();
    let n = (b as i64 - a as i64 + 1) as usize;
    if n <= max {
        return (a..=b).collect();
    }
    let mut v: Vec<i32> = (0..max)
        .map(|k| (a as i64 + (b as i64 - a as i64) * k as i64 / (max as i64 - 1)) as i32)
        .collect();
    v.extend([a, a.saturating_add(1), b.saturating_sub(1), b]);
    if (a..=b).contains(&0) {
        v.push(0);
    }
    v.sort_unstable();
    v.dedup();
    v
}

fn edge_steps(d: &FieldDef) -> Vec<i32> {
    let (a, b) = d.range();
    let mid = ((a as i64 + b as i64) / 2) as i32;
    let mut v = vec![a, b, mid, a.saturating_add(1).min(b)];
    v.dedup();
    v
}

fn text(st: &ParamStore, p: ParamId) -> String {
    let mut s = String::new();
    st.format_value(p, &mut s).unwrap();
    s
}

/// Check one parameter at the given steps through the store. Returns the number of checks.
fn check_param(st: &ParamStore, p: ParamId, steps: &[i32]) -> usize {
    let d = st.def(p);
    let s = st.schema();
    let path = || {
        let mut b = String::new();
        s.write_param_path(p, &mut b).unwrap();
        b
    };
    match d.kind {
        Kind::Str { maxlen } => {
            for t in ["", "Kick", "a b", &"x".repeat(maxlen as usize)] {
                st.set_str(p, t, 0).unwrap();
                let txt = text(st, p);
                assert_eq!(txt, format!("\"{t}\""), "{}", path());
                st.set_token(p, &txt, 0).unwrap();
                assert_eq!(text(st, p), txt, "{}", path());
            }
            return 4;
        }
        Kind::Unused => {
            assert_eq!(text(st, p), "0", "{}", path());
            assert_eq!(st.get_osc_float(p), 0.0);
            return 1;
        }
        Kind::FxPar => panic!("unresolved FX parameter {}", path()),
        _ => {}
    }
    for &raw in steps {
        st.set_raw(p, raw, 0).unwrap();
        assert_eq!(st.get_raw(p), raw, "{}", path());
        // value -> OSC float -> value (floats; ints/enums/bitsets travel as ,i)
        if d.float().is_some() || raw.unsigned_abs() < 1 << 24 {
            let f = st.get_osc_float(p);
            let (a, b) = d.range();
            st.set_raw(p, if raw == a { b } else { a }, 0).unwrap();
            st.set_osc_float(p, f, 0).unwrap();
            assert_eq!(st.get_raw(p), raw, "{} osc {f}", path());
        }
        // text -> value -> text
        let t = text(st, p);
        st.set_raw(p, d.range().0, 0).unwrap();
        st.set_token(p, &t, 0).unwrap();
        assert_eq!(text(st, p), t, "{} step {raw}", path());
        if d.enum_values().is_empty() && d.float().is_none() {
            assert_eq!(st.get_raw(p), raw, "{}", path());
        }
    }
    steps.len()
}

/// Run `f` for every parameter; `/fx/N/par` once per FX type allowed in the slot.
fn for_every_param(st: &ParamStore, mut f: impl FnMut(&ParamStore, ParamId)) {
    let s = Schema::get();
    for n in s.nodes() {
        if s.node(n).fx_slot != 0 {
            continue;
        }
        for p in s.params_of(n) {
            f(st, p);
        }
    }
    for slot in 1..=8 {
        let ty = s.fx_type_param(slot);
        let types = st.def(ty).range().1;
        for t in 0..=types {
            st.set_raw(ty, t, 0).unwrap();
            assert_eq!(st.get_raw(ty), t);
            for p in s.params_of(s.fx_par_node(slot)) {
                f(st, p);
            }
        }
    }
}

#[test]
fn every_param_round_trips_at_edge_steps() {
    let st = ParamStore::new();
    let mut checks = 0;
    let mut params = 0;
    for_every_param(&st, |st, p| {
        checks += check_param(st, p, &edge_steps(st.def(p)));
        params += 1;
    });
    // 16,846 parameters minus 512 FX slots, plus 64 slots x (4 x 61 + 4 x 34) types
    assert_eq!(params, 16846 - 512 + 64 * (4 * 61 + 4 * 34));
    assert!(checks > 50_000);
}

#[test]
fn every_definition_round_trips_at_every_step() {
    let s = Schema::get();
    let mut n = 0;
    for i in 0..s.def_count() {
        let d = s.def_at(i as u16);
        if matches!(d.kind, Kind::Str { .. } | Kind::FxPar | Kind::Unused) {
            continue;
        }
        for raw in steps(d, 4096) {
            if let Some(f) = d.float() {
                assert_eq!(f.step_from_osc(f.osc_float(raw)), raw, "{d:?} {raw}");
            }
            let mut t = String::new();
            d.format(raw, &mut t).unwrap();
            let back = d.parse(&t).unwrap_or_else(|e| panic!("{d:?} {t:?}: {e}"));
            let mut t2 = String::new();
            d.format(back, &mut t2).unwrap();
            assert_eq!(t2, t, "{d:?} step {raw}");
            n += 1;
        }
    }
    assert!(n > 40_000, "{n}");
}

#[test]
#[ignore = "slow: run with make check-full"]
fn every_param_every_step() {
    let st = ParamStore::new();
    let mut checks = 0usize;
    for_every_param(&st, |st, p| {
        checks += check_param(st, p, &steps(st.def(p), 4096));
    });
    assert!(checks > 1_000_000, "{checks}");
}
