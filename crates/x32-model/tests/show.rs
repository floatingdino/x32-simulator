//! X015 show layer against X32-Edit's writers (X016 samples): `.shw` load/save is byte-identical,
//! snippets built from filter masks match `SnippetControl::saveBit` output (`sample.snp` with two
//! filter bits, `sample-all.snp` with all 107 filters on, both emulated), and recall honours
//! scene safes, "Safe Main Levels" and strip safes.

use std::path::{Path, PathBuf};

use x32_model::scene::{save_scene, save_snippet, SceneHeader, SnippetHeader};
use x32_model::show::*;
use x32_model::*;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(root().join("fixtures/formats").join(name)).expect(name)
}

fn p(st: &ParamStore, path: &str) -> ParamId {
    st.schema().lookup_param(path).unwrap()
}

#[test]
fn show_file_round_trip() {
    let text = fixture("sample.shw");
    let st = power_on();
    let r = load_show(&st, &text, 0).unwrap();
    assert!(r.is_clean(), "{r}");
    assert_eq!(save_show(&st), text);
    assert_eq!(cue_count(&st), 2);
    assert_eq!(cue(&st, 1).name, "Verse");
    assert_eq!(cue(&st, 1).snippet, 1);
    let s = scene_entry(&st, 0);
    assert_eq!(
        (s.name.as_str(), s.safes.0, s.hasdata),
        ("Sample", 0b101, 1)
    );
    // loading clears what the file does not have
    set_scene_entry(&st, 50, &SceneHeader::new("stale", ""), 0);
    load_show(&st, &text, 0).unwrap();
    assert_eq!(scene_entry(&st, 50).hasdata, 0);
    // the power-on show is just the header line
    assert_eq!(
        save_show(&power_on()),
        "#4.0#\nshow \"MyShow\" 0 0 0 0 0 0 0 0 0 0 \"X32-Edit 4.00\"\n"
    );
}

#[test]
fn snippet_from_masks_matches_x32_edit() {
    // sample.snp: event types 0+1 for channels 1+2, after X32-Edit's edits of ch 1/2 config
    let st = power_on();
    st.apply_line("/ch/01/config \"Kick\" 1 RD 1", 0).unwrap();
    st.apply_line("/ch/02/config \"Snare\" 1 YE 2", 0).unwrap();
    let mut h = SnippetHeader::new("Ch1-2 cfg");
    (h.eventtyp, h.channels) = (3, 3);
    assert_eq!(
        save_snippet(&st, &new_snippet(&st, h)),
        fixture("sample.snp")
    );
    // all filters on, power-on state
    let st = power_on();
    let mut h = SnippetHeader::new("All");
    (h.eventtyp, h.channels, h.auxbuses, h.maingrps) = ((1 << 27) - 1, -1, -1, 0xffff);
    assert_eq!(
        save_snippet(&st, &new_snippet(&st, h)),
        fixture("sample-all.snp")
    );
}

#[test]
fn recall_honours_safes() {
    let st = power_on();
    st.apply_line("/ch/01/mix/fader -10", 0).unwrap();
    st.apply_line("/fx/2/par 1", 0).unwrap();
    st.apply_line("/main/st/mix/fader -5", 0).unwrap();
    let text = save_scene(&st, &Scene::new("A", ""));
    let snap = |st: &ParamStore, path: &str| {
        let mut s = String::new();
        st.format_value(p(st, path), &mut s).unwrap();
        s
    };
    let changed = power_on();
    // entry 3 protects effects; Safe Main Levels on; strip ch 1 safe
    let mut e = SceneHeader::new("A", "");
    e.safes = SceneSafes(SceneSafes::EFFECTS);
    set_scene_entry(&changed, 3, &e, 0);
    changed
        .apply_line("/-prefs/safe_masterlevels ON", 0)
        .unwrap();
    let mut strips = StripSafes::default();
    strips.set(0, true);
    let (_, r) = recall_scene(&changed, 3, &text, strips, 0).unwrap();
    assert!(r.values_protected > 0);
    assert_eq!(
        snap(&changed, "/ch/01/mix/fader"),
        snap(&power_on(), "/ch/01/mix/fader")
    );
    assert_eq!(
        snap(&changed, "/fx/2/par/01"),
        snap(&power_on(), "/fx/2/par/01")
    );
    assert_eq!(
        snap(&changed, "/main/st/mix/fader"),
        snap(&power_on(), "/main/st/mix/fader")
    );
    // without safes everything comes back (the console's default prefs have Safe Main Levels on)
    let fresh = power_on();
    fresh
        .apply_line("/-prefs/safe_masterlevels OFF", 0)
        .unwrap();
    recall_scene(&fresh, 4, &text, StripSafes::default(), 0).unwrap();
    for path in ["/ch/01/mix/fader", "/fx/2/par/01", "/main/st/mix/fader"] {
        assert_eq!(snap(&fresh, path), snap(&st, path), "{path}");
    }
    // snippet recall: strip safes apply
    let mut h = SnippetHeader::new("s");
    (h.eventtyp, h.channels) = (1 << 6, 0b11);
    st.apply_line("/ch/02/mix/fader -20", 0).unwrap();
    let snp = save_snippet(&st, &new_snippet(&st, h));
    let t = power_on();
    recall_snippet(&t, &snp, strips, 0).unwrap();
    assert_eq!(
        snap(&t, "/ch/01/mix/fader"),
        snap(&power_on(), "/ch/01/mix/fader")
    );
    assert_eq!(snap(&t, "/ch/02/mix/fader"), snap(&st, "/ch/02/mix/fader"));
}
