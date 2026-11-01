//! Text and JSON rendering of a [`Report`].

use serde_json::{json, Value};

use crate::{FileInfo, Item, ItemKind, Report};

fn file_line(f: &FileInfo) -> String {
    let mut s = format!("{} ({}", f.file, f.kind);
    if let Some(n) = &f.scene {
        s.push_str(&format!(" \"{n}\""));
    }
    s.push(')');
    if f.unknown_lines + f.rejected_lines > 0 {
        s.push_str(&format!(
            " [{} unknown, {} rejected lines]",
            f.unknown_lines, f.rejected_lines
        ));
    }
    s
}

/// `EQ band 2 gain: -9.00 dB → -6.00 dB (+3.0 dB)`
pub fn item_line(i: &Item) -> String {
    match i.kind {
        ItemKind::FxParams => format!(
            "{} parameter{} differ (FX type changed)",
            i.count,
            if i.count == 1 { "" } else { "s" }
        ),
        ItemKind::Changed => {
            let mut s = format!("{}: {} \u{2192} {}", i.title(), i.a, i.b);
            if let Some(d) = &i.delta {
                s.push_str(&format!(" ({})", d.text));
            }
            s
        }
    }
}

fn footer(r: &Report) -> String {
    let n = r.changes();
    let mut s = format!(
        "{n} change{} on {} strip{}",
        if n == 1 { "" } else { "s" },
        r.strips.len(),
        if r.strips.len() == 1 { "" } else { "s" }
    );
    if r.ignored > 0 {
        s.push_str(&format!(", {} ignored by --ignore", r.ignored));
    }
    if r.filtered > 0 {
        s.push_str(&format!(", {} outside --only", r.filtered));
    }
    s
}

/// Human-readable report.
pub fn render_text(r: &Report) -> String {
    let mut o = format!("A: {}\nB: {}\n", file_line(&r.a), file_line(&r.b));
    if !r.differs() {
        o.push_str("\nNo differences.\n");
    }
    for s in &r.strips {
        o.push_str(&format!("\n{}\n", s.label));
        for i in &s.items {
            o.push_str(&format!("  {}\n", item_line(i)));
        }
    }
    o.push_str(&format!("\n{}\n", footer(r)));
    o
}

fn file_json(f: &FileInfo) -> Value {
    json!({
        "file": f.file,
        "kind": f.kind,
        "scene": f.scene,
        "unknown_lines": f.unknown_lines,
        "rejected_lines": f.rejected_lines,
    })
}

fn item_json(i: &Item) -> Value {
    match i.kind {
        ItemKind::FxParams => json!({
            "kind": "fx_params",
            "path": i.path,
            "section": i.section.keyword(),
            "count": i.count,
            "text": item_line(i),
        }),
        ItemKind::Changed => json!({
            "kind": "changed",
            "path": i.path,
            "section": i.section.keyword(),
            "group": i.group,
            "param": i.param,
            "a": i.a,
            "b": i.b,
            "a_token": i.a_token,
            "b_token": i.b_token,
            "delta": i.delta.as_ref().map(|d| json!({
                "value": d.value,
                "unit": d.unit,
                "text": d.text,
            })),
            "text": item_line(i),
        }),
    }
}

/// JSON report (one object, newline-terminated).
pub fn render_json(r: &Report) -> String {
    let strips: Vec<Value> = r
        .strips
        .iter()
        .map(|s| {
            json!({
                "strip": s.key,
                "label": s.label,
                "changes": s.items.iter().map(item_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    let doc = json!({
        "a": file_json(&r.a),
        "b": file_json(&r.b),
        "differs": r.differs(),
        "changes": r.changes(),
        "ignored": r.ignored,
        "filtered": r.filtered,
        "strips": strips,
    });
    let mut t = serde_json::to_string_pretty(&doc).unwrap_or_default();
    t.push('\n');
    t
}
