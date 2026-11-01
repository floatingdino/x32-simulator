//! `fixtures/Rivers.scn` (a real X32 scene) through the line codec: every body line applies
//! cleanly and formats back byte-identically, and formatting the scene nodes in tree order
//! reproduces the body exactly (X32-Edit's `Cnode::getAllParams` order). The scene file
//! load/save itself (header, `/-stat` tail, presets) is X011.

use x32_model::{Addr, ParamStore};

fn rivers() -> String {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/Rivers.scn");
    std::fs::read_to_string(p).expect("fixtures/Rivers.scn")
}

#[test]
fn rivers_lines_round_trip_byte_identical() {
    let text = rivers();
    let st = ParamStore::new();
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    assert!(header.starts_with("#4.0#"));
    let body: Vec<&str> = lines.filter(|l| !l.trim().is_empty()).collect();
    for l in &body {
        let n = st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
        assert!(n > 0, "{l}");
    }
    let mut out = String::new();
    let mut fx_par_lines = 0;
    for l in &body {
        let path = l.split(' ').next().unwrap();
        out.clear();
        match st.lookup(path).unwrap() {
            Addr::Node(n) => st.format_node_line(n, &mut out).unwrap(),
            Addr::Param(p) => st.format_param_line(p, &mut out).unwrap(),
        }
        assert_eq!(&out, l);
        fx_par_lines += path.ends_with("/par") as usize;
    }
    assert_eq!(fx_par_lines, 8);

    // the scene writer: every in-scene node in tree order
    let s = st.schema();
    let mut written = Vec::new();
    for n in s.nodes().filter(|&n| s.in_scene(n)) {
        let mut l = String::new();
        st.format_node_line(n, &mut l).unwrap();
        written.push(l);
    }
    let scene_body: Vec<&str> = body
        .iter()
        .copied()
        .filter(|l| !l.starts_with("/-"))
        .collect();
    assert_eq!(written.len(), 2117);
    assert_eq!(written, scene_body);
}
