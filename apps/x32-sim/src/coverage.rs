//! X03C parameter-binding coverage: every parameter of `data/schema/x32.json` (x32-model's
//! schema) classified by who consumes it in the shipped daemon, as the table in
//! `docs/milestones/v0.3.md` (between the `coverage:begin` / `coverage:end` markers).
//!
//! Classes, per parameter:
//! * **RT**: bound by `x32_engine::params::console_map::bind_console` (the store's RT consumer
//!   delivers it to a graph node / block / mix composer field);
//! * **routing**: `RoutingControl::affects` (the daemon's routing thread re-resolves the I/O
//!   tables, X023/X025);
//! * **link**: the control-side stereo-link mirror (`x32_blocks::assembly::link::LinkMirror`:
//!   link flags and `linkcfg` categories);
//! * **proto**: store-side behaviour in `x32_proto::Service` (solo switch bookkeeping);
//! * **no audio**: unbound, and the console's audio does not depend on it (names, colours, surface
//!   controls, remote-control-only settings) — each with its reason;
//! * **GAP**: unbound although the console's audio depends on it (follow-ups in the doc).
//!
//! An unbound parameter matching no rule fails the test, so a new schema field cannot slip
//! through unclassified. The test compares the generated table with the doc; run
//! `X03C_WRITE_COVERAGE=1 cargo test -p x32-sim --bin x32-sim coverage` to rewrite it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use x32_engine::params::console_map::bind_console;
use x32_engine::routing::RoutingControl;
use x32_model::{ParamId, Schema};

use crate::audio::AudioOptions;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Class {
    Rt,
    Routing,
    Link,
    Proto,
    NoAudio(&'static str),
    Gap(&'static str),
}

/// Why an unbound parameter needs no engine binding, or why it is a gap. `None`: unclassified.
fn rule(pattern: &str, field: &str) -> Option<Class> {
    use Class::*;
    let p = pattern;
    if p.ends_with("/config") && matches!(field, "name" | "icon" | "color") {
        return Some(NoAudio("label / colour"));
    }
    Some(match (p, field) {
        (
            "/config/chlink" | "/config/auxlink" | "/config/fxlink" | "/config/buslink"
            | "/config/mtxlink" | "/config/linkcfg",
            _,
        ) => Link,
        ("/config/solo", "exclusive" | "followsel" | "followsolo") => Proto,
        ("/config/solo", "masterctrl") => Gap("monitor level follows the master control [I]"),
        ("/config/solo", "mute") => Gap("monitor mute [I]"),
        ("/config/mono", "link") => Gap("M/C fader / mute follow main LR"),
        ("/config/talk/A" | "/config/talk/B", "latch") => NoAudio("talk button behaviour"),
        ("/config/tape", _) => Gap("USB player / recorder gain (no USB recorder modelled)"),
        (p, _) if p.starts_with("/config/userctrl") => NoAudio("surface assignable controls"),
        (p, _) if p.starts_with("/config/dp48") => NoAudio("DP48 personal mixer setup"),
        ("/outputs/p16/[01-16]/iQ", _) => NoAudio("Turbosound iQ speaker remote control"),
        ("/headamp/[000-127]", "phantom") => NoAudio("phantom power"),
        ("/ch/[09-32]/automix", _) => NoAudio("automix exists on ch 1-8 only (group fixed OFF)"),
        _ => return None,
    })
}

/// Notes on bound parameters whose block is still a placeholder.
fn note(pattern: &str, field: &str) -> Option<&'static str> {
    if pattern.starts_with("/fx/") && !pattern.ends_with("/source") {
        return Some("FX rack (X040); types without a model yet (X041a-l) pass dry");
    }
    if pattern.ends_with("/insert") && field == "sel" {
        return Some("FX 1-8 halves via the FX rack (X040); AUX 1-6 inserts pass through");
    }
    None
}

struct Row {
    pattern: &'static str,
    nodes: u32,
    fields: BTreeMap<Class, Vec<&'static str>>,
    notes: Vec<&'static str>,
}

fn classify() -> (Vec<Row>, BTreeMap<String, usize>, Vec<String>) {
    let s = Schema::get();
    let console = AudioOptions {
        workers: Some(0),
        rt: false,
        ..AudioOptions::default()
    }
    .build_console(48_000, None)
    .unwrap();
    let map = bind_console(console.topology()).unwrap();
    let routing = RoutingControl::affects_table();
    let is_link = |pat: &str| matches!(rule(pat, ""), Some(Class::Link));
    // every class a parameter has (the first one counts in the totals)
    let classes_of = |id: ParamId, pat: &str, field: &str| -> Vec<Class> {
        let mut c = Vec::new();
        if map.binding_of(id).is_some() {
            c.push(Class::Rt);
        }
        if routing[id.index()] {
            c.push(Class::Routing);
        }
        if is_link(pat) {
            c.push(Class::Link);
        }
        if c.is_empty() {
            c.extend(rule(pat, field));
        }
        c
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut idx: BTreeMap<u16, usize> = BTreeMap::new();
    let mut totals: BTreeMap<String, usize> = BTreeMap::new();
    let mut unclassified = Vec::new();
    for node in s.nodes() {
        let rec = s.node(node);
        let pat = s.pattern(node);
        if !pat.in_scene {
            continue;
        }
        let r = *idx.entry(rec.pattern).or_insert_with(|| {
            rows.push(Row {
                pattern: pat.pattern,
                nodes: pat.count,
                fields: BTreeMap::new(),
                notes: Vec::new(),
            });
            rows.len() - 1
        });
        for id in s.params_of(node) {
            let f = s.field_name(id);
            let cs = classes_of(id, pat.pattern, f);
            let Some(&c) = cs.first() else {
                unclassified.push(format!("{} {f}", s.path(node)));
                continue;
            };
            let key = match c {
                Class::Rt => "RT",
                Class::Routing => "routing",
                Class::Link => "link",
                Class::Proto => "proto",
                Class::NoAudio(_) => "no audio",
                Class::Gap(_) => "GAP",
            };
            *totals.entry(key.into()).or_default() += 1;
            *totals.entry("total".into()).or_default() += 1;
            let row = &mut rows[r];
            for c in cs {
                let v = row.fields.entry(c).or_default();
                if !v.contains(&f) {
                    v.push(f);
                }
            }
            if let Some(n) = note(pat.pattern, f) {
                if !row.notes.contains(&n) {
                    row.notes.push(n);
                }
            }
        }
    }
    (rows, totals, unclassified)
}

fn fields(v: &[&str]) -> String {
    // FX parameter slots: one entry
    if v.len() > 8 && v.iter().all(|f| f.bytes().all(|b| b.is_ascii_digit())) {
        return format!("`{}`..`{}` ({})", v[0], v[v.len() - 1], v.len());
    }
    v.iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn table() -> String {
    let (rows, totals, unclassified) = classify();
    assert!(
        unclassified.is_empty(),
        "unclassified unbound parameters (add a rule in coverage.rs): {unclassified:?}"
    );
    let mut t = String::new();
    let n = |k: &str| totals.get(k).copied().unwrap_or(0);
    let pct = |k: &str| 100.0 * n(k) as f64 / n("total") as f64;
    writeln!(
        t,
        "Scene parameters (`in_scene` patterns of `data/schema/x32.json`): **{}** in {} patterns. \
         RT engine **{}** ({:.1} %), routing **{}** ({:.1} %), link mirror **{}**, x32-proto **{}**, \
         no audio effect **{}** ({:.1} %), **GAP {}** ({:.2} %). Bound or deliberately inert: \
         **{:.1} %** of scene parameters.\n",
        n("total"),
        rows.len(),
        n("RT"),
        pct("RT"),
        n("routing"),
        pct("routing"),
        n("link"),
        n("proto"),
        n("no audio"),
        pct("no audio"),
        n("GAP"),
        pct("GAP"),
        100.0 - pct("GAP"),
    )
    .unwrap();
    writeln!(
        t,
        "| pattern | nodes | RT engine | routing / link / proto | no audio effect | GAP | note |"
    )
    .unwrap();
    writeln!(t, "|---|---|---|---|---|---|---|").unwrap();
    for r in &rows {
        let mut rt = String::new();
        let mut ctl = Vec::new();
        let mut inert = Vec::new();
        let mut gap = Vec::new();
        for (c, v) in &r.fields {
            match c {
                Class::Rt => rt = fields(v),
                Class::Routing => ctl.push(format!("routing: {}", fields(v))),
                Class::Link => ctl.push(format!("link: {}", fields(v))),
                Class::Proto => ctl.push(format!("proto: {}", fields(v))),
                Class::NoAudio(why) => inert.push(format!("{} ({why})", fields(v))),
                Class::Gap(why) => gap.push(format!("{} ({why})", fields(v))),
            }
        }
        writeln!(
            t,
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            r.pattern,
            r.nodes,
            rt,
            ctl.join("; "),
            inert.join("; "),
            gap.join("; "),
            r.notes.join("; ")
        )
        .unwrap();
    }
    t
}

const BEGIN: &str = "<!-- coverage:begin -->\n";
const END: &str = "<!-- coverage:end -->";

#[test]
fn parameter_binding_coverage_table_matches_doc() {
    let t = table();
    let doc = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/milestones/v0.3.md");
    let text = std::fs::read_to_string(&doc).unwrap_or_default();
    let (Some(a), Some(b)) = (text.find(BEGIN), text.find(END)) else {
        panic!("no coverage markers in {}", doc.display());
    };
    let cur = &text[a + BEGIN.len()..b];
    if cur != t {
        if std::env::var_os("X03C_WRITE_COVERAGE").is_some() {
            let new = format!("{}{BEGIN}{t}{}", &text[..a], &text[b..]);
            std::fs::write(&doc, new).unwrap();
        } else {
            panic!(
                "docs/milestones/v0.3.md coverage table is stale: rerun with X03C_WRITE_COVERAGE=1\n{t}"
            );
        }
    }
}
