//! X32 files (X011): `fixtures/Rivers.scn` and every X016 sample in `fixtures/formats/` load
//! and save back byte-identically; unknown lines are preserved and reported; scene safes limit
//! recall; X32-Edit's 134 embedded factory presets round-trip when a local X32-Edit.app is
//! available (`X32_EDIT_BIN`, or `fixtures/extracted/X32-Edit.app` in this or a parent checkout;
//! never committed).

use std::path::{Path, PathBuf};

use x32_model::files::LayoutLine;
use x32_model::preset::default_layout;
use x32_model::scene::DEFAULTS_SCN;
use x32_model::*;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(root().join("fixtures").join(name)).expect(name)
}

fn p(st: &ParamStore, path: &str) -> ParamId {
    st.schema()
        .lookup_param(path)
        .unwrap_or_else(|| panic!("{path}"))
}

fn text_of(st: &ParamStore, path: &str) -> String {
    let mut s = String::new();
    st.format_value(p(st, path), &mut s).unwrap();
    s
}

#[test]
fn rivers_round_trip_byte_identical() {
    let text = fixture("Rivers.scn");
    for st in [ParamStore::new(), power_on()] {
        let (scene, report) = load_scene(&st, &text, &RecallScope::full(), 1).unwrap();
        assert!(report.is_clean(), "{report}");
        assert_eq!(report.lines, 2123);
        assert_eq!(scene.header.name, "Rivers");
        assert_eq!(scene.header.width, 127);
        // the console's /-stat tail is kept as extras after the last /headamp line
        assert_eq!(scene.extras.len(), 6);
        assert_eq!(scene.extras[0].after.as_deref(), Some("/headamp/127"));
        assert_eq!(save_scene(&st, &scene), text);
    }
    // a new scene from the loaded store is what X32-Edit's writer produces: no /-stat tail
    let st = ParamStore::new();
    load_scene(&st, &text, &RecallScope::full(), 1).unwrap();
    let mut s = Scene::new("Rivers", "");
    let out = save_scene(&st, &s);
    assert_eq!(out.lines().count(), 2118);
    assert!(text.starts_with(&out));
    s.header.safes = SceneSafes(SceneSafes::ROUTING);
    assert!(save_scene(&st, &s).starts_with("#4.0# \"Rivers\" \"\" %100000000 1 "));
}

#[test]
fn unknown_lines_preserved_and_reported() {
    let text = fixture("Rivers.scn");
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(1, "/future/thing 1 2 3");
    lines.insert(500, "/ch/01/newblock ON 3");
    lines.push("/zzz \"tail\"");
    let mut edited = lines.join("\n");
    edited.push('\n');
    let st = ParamStore::new();
    let (scene, report) = load_scene(&st, &edited, &RecallScope::full(), 0).unwrap();
    assert_eq!(report.unknown.len(), 3, "{report}");
    assert_eq!(report.unknown[0].line_no, 2);
    assert_eq!(report.unknown[1].text, "/ch/01/newblock ON 3");
    assert!(report.rejected.is_empty());
    assert_eq!(save_scene(&st, &scene), edited);
    // a bad value is rejected and reported; the rest of the scene still loads
    let bad = text.replacen("/ch/01/mix ON", "/ch/01/mix MAYBE", 1);
    let (_, r) = load_scene(&ParamStore::new(), &bad, &RecallScope::full(), 0).unwrap();
    assert_eq!(r.rejected.len(), 1);
    assert_eq!(r.unknown.len(), 0);
    assert!(r.to_string().contains("invalid value"));
}

#[test]
fn scene_safes_partial_recall() {
    let text = fixture("Rivers.scn");
    let st = power_on();
    let before_fx = st.fx_type(1).unwrap().token;
    let before_name = st.with_str(p(&st, "/ch/01/config/name"), |s| s.to_string());
    let before_route = text_of(&st, "/config/routing/IN/1-8");
    let before_main = st.get_raw(p(&st, "/main/st/mix/fader"));
    let scope = RecallScope {
        safe_master_levels: true,
        ..RecallScope::from_safes(SceneSafes(SceneSafes::EFFECTS | SceneSafes::CHANNELS))
    };
    let (_, r) = load_scene(&st, &text, &scope, 0).unwrap();
    assert!(r.values_protected > 0 && r.is_clean(), "{r}");
    assert_eq!(st.fx_type(1).unwrap().token, before_fx);
    assert_eq!(
        st.with_str(p(&st, "/ch/01/config/name"), |s| s.to_string()),
        before_name
    );
    assert_eq!(st.get_raw(p(&st, "/main/st/mix/fader")), before_main);
    // unprotected groups are recalled
    let full = ParamStore::new();
    load_scene(&full, &text, &RecallScope::full(), 0).unwrap();
    assert_eq!(
        text_of(&st, "/bus/01/mix/fader"),
        text_of(&full, "/bus/01/mix/fader")
    );
    let _ = before_route;
    // the file's own header safes (+ /-prefs/safe_masterlevels)
    let h = text.lines().next().unwrap();
    let guarded = text.replacen(
        h,
        &format!("{:<127}", "#4.0# \"Rivers\" \"\" %000000100 1"),
        1,
    );
    let st2 = power_on();
    let (sc, _) = load_scene_with_safes(&st2, &guarded, 0).unwrap();
    assert_eq!(sc.header.safes.0, SceneSafes::EFFECTS);
    assert_eq!(st2.fx_type(1).unwrap().token, before_fx);
    // a per-parameter guard (channel safes)
    let ch5 = |q: ParamId| {
        !st.schema()
            .path(st.schema().param_node(q))
            .starts_with("/ch/05/")
    };
    let st3 = power_on();
    let keep = text_of(&st3, "/ch/05/mix/fader");
    let scope = RecallScope {
        allow: Some(&ch5),
        ..RecallScope::full()
    };
    load_scene(&st3, &text, &scope, 0).unwrap();
    assert_eq!(text_of(&st3, "/ch/05/mix/fader"), keep);
}

// ---- fixtures/formats (X016 samples) -----------------------------------------------------

#[test]
fn sample_scene_and_defaults() {
    for text in [fixture("formats/sample.scn"), DEFAULTS_SCN.to_string()] {
        let st = ParamStore::new();
        let (scene, r) = load_scene(&st, &text, &RecallScope::full(), 0).unwrap();
        assert!(r.is_clean(), "{r}");
        assert!(scene.extras.is_empty());
        assert_eq!(save_scene(&st, &scene), text);
    }
    let h = SceneHeader::from_header(
        &Header::parse(fixture("formats/sample.scn").lines().next().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        (h.name.as_str(), h.notes.as_str()),
        ("Sample", "x32files.py")
    );
    assert_eq!(h.safes, SceneSafes(0b101));
}

#[test]
fn sample_snippet() {
    let text = fixture("formats/sample.snp");
    assert_eq!(FileKind::sniff(&text), Some(FileKind::Snippet));
    let st = power_on();
    let (sn, r) = load_snippet(&st, &text, &RecallScope::full(), 0).unwrap();
    assert!(r.is_clean(), "{r}");
    assert_eq!((sn.header.eventtyp, sn.header.channels), (3, 3));
    assert_eq!(
        st.with_str(p(&st, "/ch/02/config/name"), |s| s.to_string())
            .unwrap(),
        "Snare"
    );
    assert_eq!(save_snippet(&st, &sn), text);
}

#[test]
fn sample_presets() {
    let cases: [(&str, PresetTarget); 4] = [
        ("formats/sample.chn", PresetTarget::Channel("/ch/01")),
        ("formats/sample.efx", PresetTarget::Effect(2)),
        ("formats/sample-fxwindow.efx", PresetTarget::Effect(2)),
        ("formats/sample.rou", PresetTarget::Routing),
    ];
    for (name, target) in cases {
        let text = fixture(name);
        // into a fresh power-on store: the loaded values save back unchanged
        let st = power_on();
        let (preset, r) = load_preset(&st, &text, target, Some(ChannelScope::ALL), 0).unwrap();
        assert!(r.is_clean(), "{name}: {r}");
        assert_eq!(save_preset(&st, target, &preset).unwrap(), text, "{name}");
        // X32-Edit's layout for a new preset is the sample's layout
        assert_eq!(
            default_layout(&st, target).unwrap(),
            preset.layout,
            "{name}: default layout"
        );
        let fresh = new_preset(&st, target, preset.header.clone()).unwrap();
        assert_eq!(save_preset(&st, target, &fresh).unwrap(), text, "{name}");
    }
    // the channel preset carries the strip's headamp; recalled onto ch 02 it goes to ch 02's
    let st = power_on();
    let src = p(&st, "/ch/02/config/source");
    st.set_raw(src, 7, 0).unwrap();
    let chn = fixture("formats/sample.chn");
    let (pr, r) = load_preset(&st, &chn, PresetTarget::Channel("/ch/02"), None, 0).unwrap();
    assert!(r.is_clean(), "{r}");
    let out = save_preset(&st, PresetTarget::Channel("/ch/02"), &pr).unwrap();
    assert!(out.ends_with("/headamp/006 +0.0 OFF\n"), "{out}");
    // the header's default scope (%..00111100: gate, dyn, eq, sends) leaves config alone
    assert_eq!(
        st.with_str(p(&st, "/ch/02/config/name"), |s| s.to_string())
            .unwrap(),
        ""
    );
    assert_eq!(text_of(&st, "/ch/02/eq/1/f"), "79.6");
    // efx header flags follow the slot's FX algorithm
    let efx = save_preset(&st, PresetTarget::Effect(1), &{
        let (pr, _) = load_preset(
            &st,
            &fixture("formats/sample.efx"),
            PresetTarget::Effect(2),
            None,
            0,
        )
        .unwrap();
        pr
    })
    .unwrap();
    let alg = st.fx_type(1).unwrap().algorithm;
    assert!(
        efx.starts_with(&format!("#4.0# 6 \"Hall\" 1 %{alg:016b} 1")),
        "{efx}"
    );
}

#[test]
fn headerless_samples_sniff() {
    assert_eq!(
        FileKind::sniff(&fixture("formats/sample.shw")),
        Some(FileKind::Show)
    );
    assert_eq!(FileKind::sniff(&fixture("formats/sample.bnk")), None);
    assert_eq!(
        FileKind::sniff(&fixture("formats/sample-fxwindow.efx")),
        None
    );
    assert_eq!(
        FileKind::sniff(&fixture("formats/sample.rou")),
        Some(FileKind::Routing)
    );
}

// ---- factory presets (local X32-Edit.app only) --------------------------------------------

fn x32_edit_bin() -> Option<Vec<u8>> {
    let rel = "fixtures/extracted/X32-Edit.app/Contents/MacOS/X32-Edit";
    let mut cands: Vec<PathBuf> = std::env::var_os("X32_EDIT_BIN")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let mut d = Some(root());
    for _ in 0..6 {
        let Some(dir) = d else { break };
        cands.push(dir.join(rel));
        d = dir.join("..").canonicalize().ok();
    }
    cands.into_iter().find_map(|c| std::fs::read(c).ok())
}

/// The `#2.0#` presets embedded in X32-Edit (deduplicated across the universal binary's slices).
fn factory_presets(bin: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(k) = bin[i..].windows(5).position(|w| w == b"#2.0#") {
        let start = i + k;
        let end = bin[start..]
            .iter()
            .position(|&b| b == 0)
            .map_or(bin.len(), |e| start + e);
        let chunk = &bin[start..end];
        let last_nl = chunk.iter().rposition(|&b| b == b'\n').map_or(0, |e| e + 1);
        if let Ok(s) = std::str::from_utf8(&chunk[..last_nl]) {
            if !out.iter().any(|o| o == s) {
                out.push(s.to_string());
            }
        }
        i = end.max(start + 5);
    }
    out
}

#[test]
fn factory_presets_round_trip() {
    let Some(bin) = x32_edit_bin() else {
        eprintln!("skipped: no local X32-Edit.app (set X32_EDIT_BIN)");
        return;
    };
    let presets = factory_presets(&bin);
    assert_eq!(presets.len(), 134);
    let (mut identical, mut tolerated) = (0, 0);
    for text in &presets {
        let kind = FileKind::sniff(text).unwrap();
        let target = match kind {
            FileKind::Channel if text.contains("\n/eq/5 ") => PresetTarget::Channel("/bus/01"),
            FileKind::Channel => PresetTarget::Channel("/ch/01"),
            FileKind::Effect => PresetTarget::Effect(1),
            _ => PresetTarget::Routing,
        };
        let st = power_on();
        let (pr, r) = load_preset(&st, text, target, Some(ChannelScope::ALL), 0).unwrap();
        assert!(r.is_clean(), "{}\n{r}", text.lines().next().unwrap());
        assert!(pr.layout.iter().all(|l| match l {
            LayoutLine::Values { .. } => true,
            LayoutLine::Verbatim(t) => t.trim().is_empty(),
        }));
        let out = save_preset(&st, target, &pr).unwrap();
        if &out == text {
            identical += 1;
        } else {
            // only tokens the parser tolerates but 4.4.1 never prints may differ: same line
            // count and value count, and the re-saved file is a fixed point
            tolerated += 1;
            assert_eq!(
                out.lines().count(),
                text.lines().count(),
                "{out}\n---\n{text}"
            );
            for (a, b) in out.lines().zip(text.lines()) {
                assert_eq!(Tokens::new(a).count(), Tokens::new(b).count(), "{a} / {b}");
            }
            let st2 = power_on();
            let (pr2, _) = load_preset(&st2, &out, target, Some(ChannelScope::ALL), 0).unwrap();
            assert_eq!(save_preset(&st2, target, &pr2).unwrap(), out);
        }
    }
    eprintln!("factory presets: {identical} byte-identical, {tolerated} normalised");
    // 129/134 at the time of writing (5 use `Freeze 0`-style or off-step tokens)
    assert!(
        identical >= 125,
        "{identical} identical, {tolerated} normalised"
    );
}
