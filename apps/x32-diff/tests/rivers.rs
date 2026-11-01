//! `fixtures/Rivers.scn` against programmatically modified copies (X053 acceptance).

use std::process::Command;

use x32_diff::{diff_texts, render_json, render_text, ItemKind, Options, Report, Section};
use x32_model::{load_scene, power_on, save_scene, RecallScope};

const RIVERS: &str = include_str!("../../../fixtures/Rivers.scn");

/// Rivers.scn with `lines` applied through the model and saved by the scene writer.
fn modified(lines: &[&str]) -> String {
    let st = power_on();
    let (scene, report) = load_scene(&st, RIVERS, &RecallScope::full(), 0).unwrap();
    assert!(report.rejected.is_empty(), "{report}");
    for l in lines {
        st.apply_line(l, 0).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    save_scene(&st, &scene)
}

fn diff_opts(b: &str, o: &Options) -> Report {
    diff_texts(("Rivers.scn", RIVERS), ("b.scn", b), o).unwrap()
}

fn diff(b: &str) -> Report {
    diff_opts(b, &Options::default())
}

/// The report's lines for one strip (`label` then the item lines).
fn strip_text(r: &Report, key: &str) -> String {
    let s = r
        .strip(key)
        .unwrap_or_else(|| panic!("no strip {key}:\n{}", render_text(r)));
    let mut t = format!("{}\n", s.label);
    for i in &s.items {
        t.push_str(&format!("  {}\n", x32_diff::render::item_line(i)));
    }
    t
}

#[test]
fn identical_and_formatting_only() {
    let r = diff(RIVERS);
    assert!(!r.differs());
    assert!(render_text(&r).contains("No differences."));

    // the scene writer's re-save, re-spaced numbers, other number spellings, a different
    // console surface tail (/-stat) and a shorter header pad: no mixing difference
    let resaved = modified(&[]);
    let reformatted = resaved
        .replace(
            "/ch/01/mix ON  +1.4 ON +0 OFF   -oo",
            "/ch/01/mix ON +1.40 ON 0 OFF -oo",
        )
        .replace(
            "/ch/01/eq/1 LShv 116.4 -2.50 1.1",
            "/ch/01/eq/1  LShv  116.40 -2.5 1.10",
        )
        .replace(
            "/ch/01/eq/3 PEQ 463.5 +0.00 4.5",
            "/ch/01/eq/3 PEQ 463.5 0 4.5",
        );
    assert_ne!(reformatted, resaved, "the edits must apply");
    let reformatted = format!(
        "#4.0# \"Rivers\" \"\" %000000000 1\n{}/-stat/selidx Ch01\n/-stat/eqband 1\n",
        reformatted.split_once('\n').unwrap().1
    );
    let r = diff(&reformatted);
    assert_eq!(r.changes(), 0, "{}", render_text(&r));
    assert_eq!(r.a.unknown_lines + r.b.rejected_lines, 0);
}

#[test]
fn fader_move() {
    let r = diff(&modified(&[
        "/ch/01/mix/fader +3.0",
        "/main/st/mix/fader -2.0",
    ]));
    assert_eq!(
        strip_text(&r, "ch/01"),
        "Ch 01 Kick\n  fader: +1.4 dB \u{2192} +3.0 dB (+1.6 dB)\n"
    );
    assert_eq!(
        strip_text(&r, "main/st"),
        "Main LR\n  fader: +0.7 dB \u{2192} -2.0 dB (-2.7 dB)\n"
    );
    assert_eq!(r.changes(), 2);
}

#[test]
fn eq_change() {
    let r = diff(&modified(&[
        "/ch/01/eq/2/g -6",
        "/ch/01/eq/2/f 210",
        "/ch/01/eq/4/type PEQ",
    ]));
    let t = strip_text(&r, "ch/01");
    assert_eq!(
        t,
        "Ch 01 Kick\n\
         \x20 EQ band 2 freq: 105.0 Hz \u{2192} 209.4 Hz (+1.00 oct)\n\
         \x20 EQ band 2 gain: -9.00 dB \u{2192} -6.00 dB (+3.00 dB)\n\
         \x20 EQ band 4 type: HCut \u{2192} PEQ\n"
    );
    let gain = &r.strip("ch/01").unwrap().items[1];
    assert_eq!(gain.section, Section::Eq);
    assert_eq!(
        (gain.a_token.as_str(), gain.b_token.as_str()),
        ("-9.00", "-6.00")
    );
    let d = gain.delta.as_ref().unwrap();
    assert_eq!((d.value, d.unit), (3.0, "dB"));
}

#[test]
fn fx_type_change_and_fx_params() {
    let r = diff(&modified(&["/fx/1/type HALL", "/fx/2/par/01 80"]));
    let fx1 = r.strip("fx/1").unwrap();
    assert_eq!(fx1.label, "FX 1 Hall Reverb (was Room Reverb)");
    assert_eq!(
        x32_diff::render::item_line(&fx1.items[0]),
        "type: Room Reverb (ROOM) \u{2192} Hall Reverb (HALL)"
    );
    assert_eq!(fx1.items[1].kind, ItemKind::FxParams);
    assert!(fx1.items[1].count > 0);
    assert_eq!(fx1.items.len(), 2, "parameters are collapsed");
    // same type: the parameter is named from the FX type, with its unit and delta
    assert_eq!(
        strip_text(&r, "fx/2"),
        "FX 2 Hall Reverb\n  PreDelay: 60 ms \u{2192} 80 ms (+20 ms)\n"
    );
}

#[test]
fn routing_change() {
    let r = diff(&modified(&[
        "/ch/01/config/source 2",
        "/ch/01/mix/st OFF",
        "/outputs/main/01/src 5",
        "/config/routing/IN/1-8 AN1-8",
    ]));
    assert_eq!(
        strip_text(&r, "ch/01"),
        "Ch 01 Kick\n  input source: In 01 \u{2192} In 02\n  LR assign: on \u{2192} off\n"
    );
    let outs = strip_text(&r, "outputs");
    assert!(
        outs.starts_with("Outputs\n  Out Main 01 source: "),
        "{outs}"
    );
    assert!(outs.contains("\u{2192} Bus 02"), "{outs}");
    let console = strip_text(&r, "console");
    assert!(
        console.contains("routing IN 1-8: B1-8 \u{2192} AN1-8"),
        "{console}"
    );
    assert!(r
        .strips
        .iter()
        .flat_map(|s| &s.items)
        .all(|i| i.section == Section::Routing));
}

#[test]
fn renamed_channel() {
    let r = diff(&modified(&["/ch/01/config/name \"Kick In\""]));
    assert_eq!(
        strip_text(&r, "ch/01"),
        "Ch 01 Kick In (was Kick)\n  name: \"Kick\" \u{2192} \"Kick In\"\n"
    );
    assert_eq!(r.strip("ch/01").unwrap().items[0].section, Section::Config);
}

#[test]
fn sends_mute_groups_and_headamp() {
    let r = diff(&modified(&[
        "/ch/02/mix/15/level -10",
        "/ch/02/mix/on OFF",
        "/ch/02/grp/dca %00000011",
        "/headamp/081/gain +20.0",
    ]));
    let t = strip_text(&r, "ch/02");
    assert!(t.starts_with("Ch 02 Sn T\n"), "{t}");
    // Ch 02's input is AES50-B 2 in Rivers (IN B1-8): its headamp is filed under the channel
    assert!(
        t.contains("  Preamp headamp gain (AES50-B 02): +15.0 dB \u{2192} +20.0 dB (+5.0 dB)\n"),
        "{t}"
    );
    assert!(t.contains("  mute: off \u{2192} on\n"), "{t}");
    assert!(t.contains("  Send Bus 15 (InstVerb) level: "), "{t}");
    assert!(t.contains("  DCA groups: DCA 1 \u{2192} DCA 1, 2\n"), "{t}");
}

#[test]
fn only_and_ignore() {
    let b = modified(&[
        "/ch/01/mix/fader +3.0",
        "/ch/01/eq/2/g -6",
        "/ch/01/config/color GN",
        "/fx/1/type HALL",
    ]);
    let all = diff(&b);
    let eq = diff_opts(
        &b,
        &Options {
            only: Section::parse_list("eq,fx").unwrap(),
            ignore: vec![],
        },
    );
    assert_eq!(eq.strip("ch/01").unwrap().items.len(), 1);
    assert!(eq.strip("fx/1").is_some());
    assert_eq!(eq.filtered, 2);
    let ign = diff_opts(
        &b,
        &Options {
            only: vec![],
            ignore: vec!["*/config/color".into(), "/fx/*".into()],
        },
    );
    assert_eq!(
        ign.ignored,
        1 + 1 + all.strip("fx/1").unwrap().items[1].count
    );
    assert_eq!(ign.changes(), 2);
    assert!(Section::parse_list("eq,bogus").is_err());
    assert_eq!(
        Section::parse_list("mix,headamp").unwrap(),
        [Section::Fader, Section::Preamp]
    );
}

#[test]
fn json_report() {
    let r = diff(&modified(&["/ch/01/mix/fader +3.0", "/fx/1/type HALL"]));
    let v: serde_json::Value = serde_json::from_str(&render_json(&r)).unwrap();
    assert_eq!(v["differs"], true);
    assert_eq!(v["a"]["scene"], "Rivers");
    let ch = &v["strips"][0];
    assert_eq!(ch["strip"], "ch/01");
    assert_eq!(ch["label"], "Ch 01 Kick");
    let c = &ch["changes"][0];
    assert_eq!(c["path"], "/ch/01/mix/fader");
    assert_eq!(c["section"], "fader");
    assert_eq!(c["a"], "+1.4 dB");
    assert_eq!(c["b_token"], "+3.0");
    assert_eq!(c["delta"]["unit"], "dB");
    let fx = &v["strips"][1];
    assert_eq!(fx["changes"][0]["b"], "Hall Reverb (HALL)");
    assert_eq!(fx["changes"][1]["kind"], "fx_params");
}

#[test]
fn cli_exit_codes() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("x32-diff-cli");
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.scn");
    let b = dir.join("b.scn");
    std::fs::write(&a, RIVERS).unwrap();
    std::fs::write(&b, modified(&["/ch/01/mix/fader +3.0"])).unwrap();
    let run = |args: &[&std::ffi::OsStr]| {
        Command::new(env!("CARGO_BIN_EXE_x32-diff"))
            .args(args)
            .output()
            .unwrap()
    };
    let same = run(&[a.as_os_str(), a.as_os_str()]);
    assert_eq!(same.status.code(), Some(0));
    let diff = run(&[a.as_os_str(), b.as_os_str()]);
    assert_eq!(diff.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&diff.stdout).contains("Ch 01 Kick\n  fader: "));
    let json = run(&[a.as_os_str(), b.as_os_str(), "--json".as_ref()]);
    assert_eq!(json.status.code(), Some(1));
    assert!(serde_json::from_slice::<serde_json::Value>(&json.stdout).is_ok());
    let only = run(&[
        a.as_os_str(),
        b.as_os_str(),
        "--only".as_ref(),
        "eq".as_ref(),
    ]);
    assert_eq!(
        only.status.code(),
        Some(0),
        "fader change is outside --only eq"
    );
    let ign = run(&[
        a.as_os_str(),
        b.as_os_str(),
        "--ignore".as_ref(),
        "*/mix/fader".as_ref(),
    ]);
    assert_eq!(ign.status.code(), Some(0));
    let missing = run(&[a.as_os_str(), dir.join("nope.scn").as_os_str()]);
    assert_eq!(missing.status.code(), Some(2));
    let bad = run(&[
        a.as_os_str(),
        b.as_os_str(),
        "--only".as_ref(),
        "nope".as_ref(),
    ]);
    assert_eq!(bad.status.code(), Some(2));
}
