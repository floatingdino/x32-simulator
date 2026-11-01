//! The console show (X015): the `/-show/showfile` entries (500 cues, 100 scenes, 100 snippets),
//! `.shw` show files, snippet layouts from the filter masks, scene/snippet recall with scene
//! safes, "Safe Main Levels" and per-strip recall safes, and the `/-libs` entries of the three
//! libraries (100 channel, effect and routing presets).
//!
//! Sizes are the schema's (X003, from X32-Edit 4.4.1's tree): `/-show/showfile/cue/000-499`,
//! `scene/000-099`, `snippet/000-099`, `/-libs/{ch,fx,r}/001-100`. This module is pure model:
//! the bodies of scenes, snippets and presets live wherever the caller keeps them (the daemon's
//! state directory); here they are text.
//!
//! - **Show file** (`.shw`, X016): `#4.0#` then lines relative to `/-show/showfile/`: `show ...`,
//!   `cue/NNN ...` for every cue that exists ([`cue_exists`]: number != 0), `scene/NNN ...` and
//!   `snippet/NNN ...` for every entry with `hasdata`. [`save_show`] / [`load_show`] reproduce
//!   `fixtures/formats/sample.shw` byte for byte.
//! - **Snippet layout** ([`snippet_layout`]): which lines X32-Edit's `SnippetControl::saveBit`
//!   writes for the four masks, obtained by emulating it one filter bit at a time (all 107
//!   filters; `fixtures/formats/sample-all.snp` is the all-on result at power-on): first the
//!   console-wide event types in bit order (FX 1-8, solo, talkback, routing blocks, outputs,
//!   user routing), then for every selected strip (ch, auxin, fxrtn, bus, mtx, main st, main m,
//!   dca) the event types 0-12 in bit order, each as full node lines.
//! - **Cues** are kept sorted by number (`1.2.3` = 123) at positions 000.. without gaps:
//!   [`add_cue`] inserts, [`delete_cue`] closes the gap.
//! - **Recall** ([`recall_scene`], [`recall_snippet`]): the scene's safes come from its show
//!   entry (what X32-Edit edits), `/-prefs/safe_masterlevels` keeps the main faders, and
//!   [`StripSafes`] is the per-parameter guard of [`RecallScope::allow`]. Which strips the
//!   console's own channel safes cover is not known from hardware; the strip set here is the
//!   72 `/-stat/selidx` strips plus the 8 DCAs.

use std::fmt::Write as _;

use crate::files::{split, FileError, FileKind, LayoutLine, LoadReport, RecallScope, SceneSafes};
use crate::line::Tokens;
use crate::preset::LibraryHeader;
use crate::scene::{
    load_scene, load_snippet, Scene, SceneHeader, Snippet, SnippetHeader, FILE_VERSION,
};
use crate::schema::{Addr, ParamId};
use crate::store::{Origin, ParamStore};

/// Scene slots (`/-show/showfile/scene/000-099`).
pub const SCENES: usize = 100;
/// Snippet slots (`/-show/showfile/snippet/000-099`).
pub const SNIPPETS: usize = 100;
/// Cue positions (`/-show/showfile/cue/000-499`).
pub const CUES: usize = 500;
/// Slots of each library (`/-libs/{ch,fx,r}/001-100`).
pub const LIB_SLOTS: usize = 100;
/// Prefix of the show entries and of `.shw` lines.
pub const SHOWFILE: &str = "/-show/showfile/";

/// Default values of the show entries (X016 `x32-defaults-internal.scn`).
const CUE_EMPTY: &str = "0 \"\" 0 -1 -1 0 1 0 0";
const SCENE_EMPTY: &str = "\"\" \"\" %000000000 0";
const SNIPPET_EMPTY: &str = "\"\" 0 0 0 0 0";

/// `/-show/showfile/scene/NNN`.
pub fn scene_path(i: usize) -> String {
    format!("{SHOWFILE}scene/{i:03}")
}

/// `/-show/showfile/snippet/NNN`.
pub fn snippet_path(i: usize) -> String {
    format!("{SHOWFILE}snippet/{i:03}")
}

/// `/-show/showfile/cue/NNN`.
pub fn cue_path(i: usize) -> String {
    format!("{SHOWFILE}cue/{i:03}")
}

fn pid(store: &ParamStore, path: &str) -> ParamId {
    store
        .schema()
        .lookup_param(path)
        .unwrap_or_else(|| panic!("schema has no {path}"))
}

fn get_i(store: &ParamStore, path: &str) -> i32 {
    store.get_raw(pid(store, path))
}

fn get_s(store: &ParamStore, path: &str) -> String {
    store
        .with_str(pid(store, path), str::to_string)
        .unwrap_or_default()
}

fn set_i(store: &ParamStore, path: &str, v: i32, origin: Origin) {
    let _ = store.set_raw(pid(store, path), v, origin);
}

fn set_s(store: &ParamStore, path: &str, v: &str, origin: Origin) {
    let _ = store.set_str(pid(store, path), &v.replace('"', ""), origin);
}

/// Set a node from its `.scn` values text (`"" "" %000000000 0`).
fn set_values(store: &ParamStore, node: &str, values: &str, origin: Origin) {
    let _ = store.apply_line(&format!("{node} {values}"), origin);
}

/// Copy every field of node `from` to node `to` (same pattern).
fn copy_node(store: &ParamStore, from: &str, to: &str, origin: Origin) {
    let s = store.schema();
    let (Some(a), Some(b)) = (s.lookup_node(from), s.lookup_node(to)) else {
        return;
    };
    for (p, q) in s.params_of(a).zip(s.params_of(b)) {
        if s.static_def(p).osc_type() == crate::OscType::Str {
            let v = store.with_str(p, str::to_string).unwrap_or_default();
            let _ = store.set_str(q, &v, origin);
        } else {
            let _ = store.set_raw(q, store.get_raw(p), origin);
        }
    }
}

// ---- scene and snippet entries ---------------------------------------------------------------

/// The header of scene entry `i` (name, notes, safes, hasdata).
pub fn scene_entry(store: &ParamStore, i: usize) -> SceneHeader {
    let p = scene_path(i);
    let mut h = SceneHeader::new(
        &get_s(store, &format!("{p}/name")),
        &get_s(store, &format!("{p}/notes")),
    );
    h.safes = SceneSafes(get_i(store, &format!("{p}/safes")) as u16);
    h.hasdata = get_i(store, &format!("{p}/hasdata"));
    h
}

/// Write scene entry `i`.
pub fn set_scene_entry(store: &ParamStore, i: usize, h: &SceneHeader, origin: Origin) {
    let p = scene_path(i);
    set_s(store, &format!("{p}/name"), &h.name, origin);
    set_s(store, &format!("{p}/notes"), &h.notes, origin);
    set_i(
        store,
        &format!("{p}/safes"),
        (h.safes.0 & SceneSafes::MASK) as i32,
        origin,
    );
    set_i(store, &format!("{p}/hasdata"), h.hasdata, origin);
}

/// Reset scene entry `i` to empty.
pub fn clear_scene_entry(store: &ParamStore, i: usize, origin: Origin) {
    set_values(store, &scene_path(i), SCENE_EMPTY, origin);
}

/// The header of snippet entry `i` (name, masks, hasdata).
pub fn snippet_entry(store: &ParamStore, i: usize) -> SnippetHeader {
    let p = snippet_path(i);
    let g = |f: &str| get_i(store, &format!("{p}/{f}"));
    let mut h = SnippetHeader::new(&get_s(store, &format!("{p}/name")));
    h.eventtyp = g("eventtyp");
    h.channels = g("channels");
    h.auxbuses = g("auxbuses");
    h.maingrps = g("maingrps");
    h.hasdata = g("hasdata");
    h
}

/// Write snippet entry `i`.
pub fn set_snippet_entry(store: &ParamStore, i: usize, h: &SnippetHeader, origin: Origin) {
    let p = snippet_path(i);
    set_s(store, &format!("{p}/name"), &h.name, origin);
    for (f, v) in [
        ("eventtyp", h.eventtyp),
        ("channels", h.channels),
        ("auxbuses", h.auxbuses),
        ("maingrps", h.maingrps),
        ("hasdata", h.hasdata),
    ] {
        set_i(store, &format!("{p}/{f}"), v, origin);
    }
}

/// Reset snippet entry `i` to empty.
pub fn clear_snippet_entry(store: &ParamStore, i: usize, origin: Origin) {
    set_values(store, &snippet_path(i), SNIPPET_EMPTY, origin);
}

// ---- library entries -----------------------------------------------------------------------

/// `/-libs/<ch|fx|r>` of a library kind.
pub fn lib_dir(kind: FileKind) -> Option<&'static str> {
    Some(match kind {
        FileKind::Channel => "ch",
        FileKind::Effect => "fx",
        FileKind::Routing => "r",
        _ => return None,
    })
}

/// `/-libs/<ch|fx|r>/NNN` of library slot `i` (0-based; the node is `i + 1`).
pub fn lib_path(kind: FileKind, i: usize) -> String {
    format!("/-libs/{}/{:03}", lib_dir(kind).unwrap_or("ch"), i + 1)
}

/// The header of library entry `i` (0-based).
pub fn lib_entry(store: &ParamStore, kind: FileKind, i: usize) -> LibraryHeader {
    let p = lib_path(kind, i);
    let mut h = LibraryHeader::new(kind, i as i32 + 1, &get_s(store, &format!("{p}/name")));
    h.flags = get_i(store, &format!("{p}/flags")) as u32;
    h.hasdata = get_i(store, &format!("{p}/hasdata"));
    h
}

/// Write library entry `i` (0-based; `pos` is `i + 1`, as on the console).
pub fn set_lib_entry(
    store: &ParamStore,
    kind: FileKind,
    i: usize,
    h: &LibraryHeader,
    origin: Origin,
) {
    let p = lib_path(kind, i);
    set_i(store, &format!("{p}/pos"), i as i32 + 1, origin);
    set_s(store, &format!("{p}/name"), &h.name, origin);
    set_i(
        store,
        &format!("{p}/type"),
        kind.preset_type().unwrap_or(0) as i32,
        origin,
    );
    set_i(
        store,
        &format!("{p}/flags"),
        (h.flags & 0xffff) as i32,
        origin,
    );
    set_i(store, &format!("{p}/hasdata"), h.hasdata, origin);
}

/// Reset library entry `i` to empty.
pub fn clear_lib_entry(store: &ParamStore, kind: FileKind, i: usize, origin: Origin) {
    let mut h = LibraryHeader::new(kind, i as i32 + 1, "");
    h.flags = 0;
    h.hasdata = 0;
    set_lib_entry(store, kind, i, &h, origin);
}

// ---- cues ----------------------------------------------------------------------------------

/// A cue entry (`/-show/showfile/cue/NNN`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    /// Cue number: `1.2.3` is 123 (`major * 100 + minor * 10 + sub`).
    pub numb: i32,
    pub name: String,
    pub skip: bool,
    /// Scene to recall (-1: none).
    pub scene: i32,
    /// Snippet to recall (-1: none).
    pub snippet: i32,
    pub miditype: i32,
    pub midichan: i32,
    pub midipara1: i32,
    pub midipara2: i32,
}

impl Cue {
    /// A cue that recalls nothing.
    pub fn new(numb: i32, name: &str) -> Cue {
        Cue {
            numb,
            name: name.to_string(),
            skip: false,
            scene: -1,
            snippet: -1,
            miditype: 0,
            midichan: 1,
            midipara1: 0,
            midipara2: 0,
        }
    }

    /// `major.minor.sub` text of the number.
    pub fn number_text(&self) -> String {
        format!(
            "{}.{}.{}",
            self.numb / 100,
            self.numb / 10 % 10,
            self.numb % 10
        )
    }
}

/// Whether cue position `i` holds a cue (its number is not 0; X32-Edit's show writer and
/// `/showdump` list exactly these).
pub fn cue_exists(store: &ParamStore, i: usize) -> bool {
    i < CUES && get_i(store, &format!("{}/numb", cue_path(i))) != 0
}

/// Number of cues (positions 000.. up to the first empty one).
pub fn cue_count(store: &ParamStore) -> usize {
    (0..CUES).take_while(|&i| cue_exists(store, i)).count()
}

/// Read cue position `i`.
pub fn cue(store: &ParamStore, i: usize) -> Cue {
    let p = cue_path(i);
    let g = |f: &str| get_i(store, &format!("{p}/{f}"));
    Cue {
        numb: g("numb"),
        name: get_s(store, &format!("{p}/name")),
        skip: g("skip") != 0,
        scene: g("scene"),
        snippet: g("bit"),
        miditype: g("miditype"),
        midichan: g("midichan"),
        midipara1: g("midipara1"),
        midipara2: g("midipara2"),
    }
}

/// Write cue position `i`.
pub fn set_cue(store: &ParamStore, i: usize, c: &Cue, origin: Origin) {
    let p = cue_path(i);
    set_s(store, &format!("{p}/name"), &c.name, origin);
    for (f, v) in [
        ("numb", c.numb),
        ("skip", c.skip as i32),
        ("scene", c.scene),
        ("bit", c.snippet),
        ("miditype", c.miditype),
        ("midichan", c.midichan),
        ("midipara1", c.midipara1),
        ("midipara2", c.midipara2),
    ] {
        set_i(store, &format!("{p}/{f}"), v, origin);
    }
}

/// Add a cue numbered `numb` (1..=50000), keeping the list sorted by number. Returns its
/// position, or `None` when the number is out of range or taken, or the list is full.
pub fn add_cue(store: &ParamStore, numb: i32, name: &str, origin: Origin) -> Option<usize> {
    if !(1..=50_000).contains(&numb) {
        return None;
    }
    let n = cue_count(store);
    if n >= CUES || (0..n).any(|i| cue(store, i).numb == numb) {
        return None;
    }
    let at = (0..n).find(|&i| cue(store, i).numb > numb).unwrap_or(n);
    for i in (at..n).rev() {
        copy_node(store, &cue_path(i), &cue_path(i + 1), origin);
    }
    set_cue(store, at, &Cue::new(numb, name), origin);
    Some(at)
}

/// Delete the cue at position `i`, moving the later ones up. Returns whether it existed.
pub fn delete_cue(store: &ParamStore, i: usize, origin: Origin) -> bool {
    if !cue_exists(store, i) {
        return false;
    }
    let n = cue_count(store).max(i + 1);
    for k in i..n - 1 {
        copy_node(store, &cue_path(k + 1), &cue_path(k), origin);
    }
    set_values(store, &cue_path(n - 1), CUE_EMPTY, origin);
    true
}

// ---- show file -----------------------------------------------------------------------------

/// Reset every cue, scene and snippet entry (the show name and header stay).
pub fn clear_show(store: &ParamStore, origin: Origin) {
    for i in 0..CUES {
        set_values(store, &cue_path(i), CUE_EMPTY, origin);
    }
    for i in 0..SCENES {
        clear_scene_entry(store, i, origin);
    }
    for i in 0..SNIPPETS {
        clear_snippet_entry(store, i, origin);
    }
}

/// The current show as a `.shw` file (X32-Edit's `Preset::run` writer, X016).
pub fn save_show(store: &ParamStore) -> String {
    let s = store.schema();
    let mut out = format!("#{FILE_VERSION}#\n");
    let line = |path: &str, out: &mut String| {
        let Some(n) = s.lookup_node(path) else {
            return;
        };
        let mut l = String::new();
        if store.format_node_line(n, &mut l).is_ok() {
            out.push_str(l.strip_prefix(SHOWFILE).unwrap_or(&l));
            out.push('\n');
        }
    };
    line(&format!("{SHOWFILE}show"), &mut out);
    for i in (0..CUES).filter(|&i| cue_exists(store, i)) {
        line(&cue_path(i), &mut out);
    }
    for i in (0..SCENES).filter(|&i| scene_entry(store, i).hasdata != 0) {
        line(&scene_path(i), &mut out);
    }
    for i in (0..SNIPPETS).filter(|&i| snippet_entry(store, i).hasdata != 0) {
        line(&snippet_path(i), &mut out);
    }
    out
}

/// Load a `.shw` file: clear the show entries, then apply its lines (relative to
/// `/-show/showfile/`). Unknown or bad lines are reported.
pub fn load_show(store: &ParamStore, text: &str, origin: Origin) -> Result<LoadReport, FileError> {
    let (h, body) = split(text)?;
    if !h.fields.is_empty() {
        return Err(FileError::BadHeader("a show header has no fields".into()));
    }
    clear_show(store, origin);
    let mut report = LoadReport {
        version: h.version.clone(),
        ..Default::default()
    };
    for (no, line) in body {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        report.lines += 1;
        let abs = format!("{SHOWFILE}{}", line.trim_start_matches('/'));
        let path = Tokens::new(&abs).next().unwrap_or("");
        if store.lookup(path).is_none() {
            report.unknown.push(crate::files::FileLine {
                line_no: no,
                text: line.to_string(),
            });
            continue;
        }
        match store.apply_line(&abs, origin) {
            Ok(n) => report.values_applied += n,
            Err(error) => report.rejected.push(crate::files::RejectedLine {
                line_no: no,
                text: line.to_string(),
                error,
            }),
        }
    }
    Ok(report)
}

// ---- snippet layout from masks -------------------------------------------------------------

/// Console-wide event types (bit, node paths), in the writer's order.
fn global_lines(bit: u32) -> Vec<String> {
    let mut v = Vec::new();
    match bit {
        13..=16 => {
            let n = bit - 12;
            v.extend([
                format!("/fx/{n}"),
                format!("/fx/{n}/source"),
                format!("/fx/{n}/par"),
            ]);
        }
        17..=20 => {
            let n = bit - 12;
            v.extend([format!("/fx/{n}"), format!("/fx/{n}/par")]);
        }
        21 => v.push("/config/solo".into()),
        22 => v.extend(["/config/talk", "/config/talk/A", "/config/talk/B"].map(String::from)),
        23 => {
            for (blk, parts) in [
                ("IN", &["1-8", "9-16", "17-24", "25-32", "AUX"][..]),
                (
                    "AES50A",
                    &["1-8", "9-16", "17-24", "25-32", "33-40", "41-48"][..],
                ),
                (
                    "AES50B",
                    &["1-8", "9-16", "17-24", "25-32", "33-40", "41-48"][..],
                ),
                ("CARD", &["1-8", "9-16", "17-24", "25-32"][..]),
                ("OUT", &["1-4", "5-8", "9-12", "13-16"][..]),
            ] {
                v.extend(parts.iter().map(|p| format!("/config/routing/{blk}/{p}")));
            }
        }
        24 => {
            for i in 1..=16 {
                v.push(format!("/outputs/main/{i:02}"));
                v.push(format!("/outputs/main/{i:02}/delay"));
            }
            v.extend((1..=6).map(|i| format!("/outputs/aux/{i:02}")));
            for i in 1..=16 {
                v.push(format!("/outputs/p16/{i:02}"));
                v.push(format!("/outputs/p16/{i:02}/iQ"));
            }
            v.extend((1..=2).map(|i| format!("/outputs/aes/{i:02}")));
        }
        25 => v.push("/config/userrout/in".into()),
        26 => v.push("/config/userrout/out".into()),
        _ => {}
    }
    v
}

/// Strip kinds of the snippet selection, in the writer's order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StripKind {
    Ch,
    AuxIn,
    FxRtn,
    Bus,
    Mtx,
    MainSt,
    MainM,
    Dca,
}

/// Strip-relative node paths of event type `bit` (0-12) for a strip kind.
fn strip_lines(kind: StripKind, bit: u32) -> &'static [&'static str] {
    use StripKind::*;
    const EQ4: &[&str] = &["/eq", "/eq/1", "/eq/2", "/eq/3", "/eq/4"];
    const EQ6: &[&str] = &["/eq", "/eq/1", "/eq/2", "/eq/3", "/eq/4", "/eq/5", "/eq/6"];
    const MTX_SENDS: &[&str] = &[
        "/mix/01", "/mix/02", "/mix/03", "/mix/04", "/mix/05", "/mix/06",
    ];
    let input = matches!(kind, Ch | AuxIn | FxRtn);
    match bit {
        0 => match kind {
            Ch => &["/preamp", "/delay"],
            AuxIn | Mtx => &["/preamp"],
            _ => &[],
        },
        1 => &["/config"],
        2 => match kind {
            Dca => &[],
            _ if input => EQ4,
            _ => EQ6,
        },
        3 => match kind {
            Ch => &["/gate", "/gate/filter", "/dyn", "/dyn/filter"],
            Bus | Mtx | MainSt | MainM => &["/dyn", "/dyn/filter"],
            _ => &[],
        },
        4 => match kind {
            Ch | Bus | Mtx | MainSt | MainM => &["/insert"],
            _ => &[],
        },
        5 => match kind {
            Dca => &[],
            _ => &["/grp"],
        },
        6 => match kind {
            Dca => &["/fader"],
            Mtx | MainM => &["/mix/fader"],
            _ => &["/mix/fader", "/mix/pan"],
        },
        7 => match kind {
            Dca => &["/on"],
            _ => &["/mix/on"],
        },
        8 if input => &[
            "/mix/01", "/mix/02", "/mix/03", "/mix/04", "/mix/05", "/mix/06", "/mix/07", "/mix/08",
        ],
        9 if input => &["/mix/09", "/mix/10", "/mix/11", "/mix/12"],
        10 if input => &["/mix/13", "/mix/14", "/mix/15", "/mix/16"],
        11 if input || kind == Bus => &["/mix/st", "/mix/mono", "/mix/mlevel"],
        12 if matches!(kind, Bus | MainSt | MainM) => MTX_SENDS,
        _ => &[],
    }
}

/// The selected strips of a snippet header, in the writer's order.
fn selected_strips(h: &SnippetHeader) -> Vec<(StripKind, String)> {
    let (ch, aux, main) = (h.channels as u32, h.auxbuses as u32, h.maingrps as u32);
    let mut v = Vec::new();
    v.extend(
        (0..32)
            .filter(|b| ch >> b & 1 != 0)
            .map(|b| (StripKind::Ch, format!("/ch/{:02}", b + 1))),
    );
    v.extend(
        (0..8)
            .filter(|b| aux >> b & 1 != 0)
            .map(|b| (StripKind::AuxIn, format!("/auxin/{:02}", b + 1))),
    );
    v.extend(
        (8..16)
            .filter(|b| aux >> b & 1 != 0)
            .map(|b| (StripKind::FxRtn, format!("/fxrtn/{:02}", b - 7))),
    );
    v.extend(
        (16..32)
            .filter(|b| aux >> b & 1 != 0)
            .map(|b| (StripKind::Bus, format!("/bus/{:02}", b - 15))),
    );
    v.extend(
        (0..6)
            .filter(|b| main >> b & 1 != 0)
            .map(|b| (StripKind::Mtx, format!("/mtx/{:02}", b + 1))),
    );
    if main >> 6 & 1 != 0 {
        v.push((StripKind::MainSt, "/main/st".into()));
    }
    if main >> 7 & 1 != 0 {
        v.push((StripKind::MainM, "/main/m".into()));
    }
    v.extend(
        (8..16)
            .filter(|b| main >> b & 1 != 0)
            .map(|b| (StripKind::Dca, format!("/dca/{}", b - 7))),
    );
    v
}

/// The body layout X32-Edit writes for a snippet with these masks (full node lines). Empty when
/// nothing is selected ("Sorry, Snippet has no data!" in X32-Edit).
pub fn snippet_layout(store: &ParamStore, h: &SnippetHeader) -> Vec<LayoutLine> {
    let s = store.schema();
    let ev = h.eventtyp as u32;
    let mut out = Vec::new();
    let mut push = |path: String| {
        let values = match s.lookup(&path) {
            Some(Addr::Node(n)) => s.node(n).param_count as usize,
            Some(Addr::Param(_)) => 1,
            None => return,
        };
        out.push(LayoutLine::Values { path, values });
    };
    for bit in 13..27 {
        if ev >> bit & 1 != 0 {
            global_lines(bit).into_iter().for_each(&mut push);
        }
    }
    for (kind, strip) in selected_strips(h) {
        for bit in 0..13 {
            if ev >> bit & 1 != 0 {
                for rel in strip_lines(kind, bit) {
                    push(format!("{strip}{rel}"));
                }
            }
        }
    }
    out
}

/// A new snippet of the store's values with `h`'s masks.
pub fn new_snippet(store: &ParamStore, h: SnippetHeader) -> Snippet {
    let layout = snippet_layout(store, &h);
    Snippet { header: h, layout }
}

// ---- recall --------------------------------------------------------------------------------

/// Strips of the per-strip recall safes: index 0-71 as `/-stat/selidx` (ch 1-32, auxin 1-8,
/// fxrtn 1-8, bus 1-16, mtx 1-6, main st, main m), 72-79 DCA 1-8.
pub const STRIPS: usize = 80;

/// Node path of strip `i` (see [`STRIPS`]).
pub fn strip_path(i: usize) -> Option<String> {
    Some(match i {
        0..=31 => format!("/ch/{:02}", i + 1),
        32..=39 => format!("/auxin/{:02}", i - 31),
        40..=47 => format!("/fxrtn/{:02}", i - 39),
        48..=63 => format!("/bus/{:02}", i - 47),
        64..=69 => format!("/mtx/{:02}", i - 63),
        70 => "/main/st".into(),
        71 => "/main/m".into(),
        72..=79 => format!("/dca/{}", i - 71),
        _ => return None,
    })
}

/// Strip index of a node path (`/ch/05/mix` -> 4).
pub fn strip_of(path: &str) -> Option<usize> {
    let mut it = path.trim_start_matches('/').split('/');
    let (a, b) = (it.next()?, it.next()?);
    let n = |base: usize, max: usize| {
        b.parse::<usize>()
            .ok()
            .filter(|k| (1..=max).contains(k))
            .map(|k| base + k - 1)
    };
    match a {
        "ch" => n(0, 32),
        "auxin" => n(32, 8),
        "fxrtn" => n(40, 8),
        "bus" => n(48, 16),
        "mtx" => n(64, 6),
        "main" => match b {
            "st" => Some(70),
            "m" => Some(71),
            _ => None,
        },
        "dca" => n(72, 8),
        _ => None,
    }
}

/// Per-strip recall safes: a set bit keeps that strip's parameters on scene, snippet and cue
/// recall (bit = [`STRIPS`] index).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StripSafes(pub u128);

impl StripSafes {
    pub fn set(&mut self, strip: usize, safe: bool) {
        if strip < STRIPS {
            if safe {
                self.0 |= 1 << strip;
            } else {
                self.0 &= !(1 << strip);
            }
        }
    }

    pub fn is_safe(self, strip: usize) -> bool {
        strip < STRIPS && self.0 >> strip & 1 != 0
    }

    /// Whether the parameter at node path `path` is protected.
    pub fn protects(self, path: &str) -> bool {
        self.0 != 0 && strip_of(path).is_some_and(|i| self.is_safe(i))
    }

    /// The per-parameter guard for [`RecallScope::allow`].
    pub fn guard(self, store: &ParamStore) -> impl Fn(ParamId) -> bool + '_ {
        move |p| {
            let s = store.schema();
            !self.protects(s.path(s.param_node(p)))
        }
    }
}

/// Recall scene `text` stored in slot `i`: the safes of show entry `i` (falling back to the
/// file's own header when the entry has no data), the store's "Safe Main Levels" and `strips`.
pub fn recall_scene(
    store: &ParamStore,
    i: usize,
    text: &str,
    strips: StripSafes,
    origin: Origin,
) -> Result<(Scene, LoadReport), FileError> {
    let (h, _) = split(text)?;
    let file = SceneHeader::from_header(&h)?;
    let entry = scene_entry(store, i.min(SCENES - 1));
    let safes = if i < SCENES && entry.hasdata != 0 {
        entry.safes
    } else {
        file.safes
    };
    let guard = strips.guard(store);
    let mut scope = RecallScope::from_safes(safes).with_store_prefs(store);
    if strips.0 != 0 {
        scope.allow = Some(&guard);
    }
    load_scene(store, text, &scope, origin)
}

/// Recall a snippet with the store's "Safe Main Levels" and `strips` (scene safes do not apply:
/// the snippet's masks already say what it changes).
pub fn recall_snippet(
    store: &ParamStore,
    text: &str,
    strips: StripSafes,
    origin: Origin,
) -> Result<(Snippet, LoadReport), FileError> {
    let guard = strips.guard(store);
    let mut scope = RecallScope::full().with_store_prefs(store);
    if strips.0 != 0 {
        scope.allow = Some(&guard);
    }
    load_snippet(store, text, &scope, origin)
}

/// Replace the name (and for scenes the notes) in a file's header line, keeping the rest of the
/// file byte-identical. Works for scenes, snippets and library presets.
pub fn rename_in_file(text: &str, name: &str, notes: Option<&str>) -> Result<String, FileError> {
    let (h, _) = split(text)?;
    let header = match FileKind::sniff(text) {
        Some(FileKind::Scene) => {
            let mut s = SceneHeader::from_header(&h)?;
            s.name = name.to_string();
            if let Some(n) = notes {
                s.notes = n.to_string();
            }
            s.to_header()
        }
        Some(FileKind::Snippet) => {
            let mut s = SnippetHeader::from_header(&h)?;
            s.name = name.to_string();
            s.to_header()
        }
        Some(FileKind::Channel | FileKind::Effect | FileKind::Routing) => {
            let mut l = LibraryHeader::from_header(&h)?;
            l.name = name.to_string();
            l.to_header()
        }
        _ => {
            return Err(FileError::BadHeader(
                "not a scene, snippet or preset".into(),
            ))
        }
    };
    Ok(replace_header(text, &header.to_line()))
}

/// Set the position (and optionally the low scope byte) of a library preset's header.
pub fn reposition_preset(text: &str, pos: i32, scope: Option<u8>) -> Result<String, FileError> {
    let (h, _) = split(text)?;
    let mut l = LibraryHeader::from_header(&h)?;
    l.pos = pos;
    if let Some(s) = scope {
        l.flags = (l.flags & !0x3f) | (s as u32 & 0x3f);
    }
    Ok(replace_header(text, &l.to_header().to_line()))
}

fn replace_header(text: &str, line: &str) -> String {
    let rest = text.find('\n').map_or("", |i| &text[i..]);
    let mut out = String::with_capacity(text.len() + 8);
    let _ = write!(out, "{line}{rest}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{power_on, save_snippet};

    #[test]
    fn strips_round_trip() {
        for i in 0..STRIPS {
            let p = strip_path(i).unwrap();
            assert_eq!(strip_of(&p), Some(i), "{p}");
            assert_eq!(strip_of(&format!("{p}/mix/fader")), Some(i));
        }
        assert_eq!(strip_of("/ch/33"), None);
        assert_eq!(strip_of("/config/solo"), None);
        assert_eq!(strip_path(80), None);
        let mut s = StripSafes::default();
        s.set(4, true);
        s.set(71, true);
        assert!(s.protects("/ch/05/eq/1") && s.protects("/main/m/mix"));
        assert!(!s.protects("/ch/04/eq/1") && !s.protects("/fx/1/par"));
        s.set(4, false);
        assert!(!s.is_safe(4));
    }

    #[test]
    fn cue_numbers() {
        assert_eq!(Cue::new(1252, "").number_text(), "12.5.2");
        assert_eq!(Cue::new(100, "").number_text(), "1.0.0");
    }

    #[test]
    fn cues_stay_sorted() {
        let st = power_on();
        assert_eq!(cue_count(&st), 0);
        assert_eq!(add_cue(&st, 200, "B", 0), Some(0));
        assert_eq!(add_cue(&st, 100, "A", 0), Some(0));
        assert_eq!(add_cue(&st, 150, "AB", 0), Some(1));
        assert_eq!(add_cue(&st, 150, "dup", 0), None);
        assert_eq!(add_cue(&st, 0, "zero", 0), None);
        let names: Vec<_> = (0..cue_count(&st)).map(|i| cue(&st, i).name).collect();
        assert_eq!(names, ["A", "AB", "B"]);
        assert!(delete_cue(&st, 0, 0));
        let names: Vec<_> = (0..cue_count(&st)).map(|i| cue(&st, i).name).collect();
        assert_eq!(names, ["AB", "B"]);
        assert!(!cue_exists(&st, 2));
        assert!(!delete_cue(&st, 5, 0));
    }

    #[test]
    fn entries_round_trip() {
        let st = power_on();
        let mut h = SceneHeader::new("Verse", "loud");
        h.safes = SceneSafes(0b1_0000_0010);
        set_scene_entry(&st, 7, &h, 0);
        assert_eq!(scene_entry(&st, 7), h);
        clear_scene_entry(&st, 7, 0);
        assert_eq!(scene_entry(&st, 7).hasdata, 0);
        let mut s = SnippetHeader::new("Snip");
        s.eventtyp = 3;
        s.channels = -1;
        s.maingrps = 0xffff;
        set_snippet_entry(&st, 99, &s, 0);
        assert_eq!(snippet_entry(&st, 99), s);
        let mut l = LibraryHeader::new(FileKind::Effect, 100, "Hall");
        l.flags = 5;
        set_lib_entry(&st, FileKind::Effect, 99, &l, 0);
        assert_eq!(lib_entry(&st, FileKind::Effect, 99), l);
        clear_lib_entry(&st, FileKind::Effect, 99, 0);
        assert_eq!(lib_entry(&st, FileKind::Effect, 99).hasdata, 0);
    }

    #[test]
    fn snippet_masks_select_lines() {
        let st = power_on();
        let mut h = SnippetHeader::new("x");
        assert!(snippet_layout(&st, &h).is_empty());
        h.eventtyp = 1 << 7;
        h.maingrps = 1 << 8;
        let paths: Vec<_> = snippet_layout(&st, &h)
            .into_iter()
            .map(|l| match l {
                LayoutLine::Values { path, .. } => path,
                LayoutLine::Verbatim(t) => t,
            })
            .collect();
        assert_eq!(paths, ["/dca/1/on"]);
        let text = save_snippet(&st, &new_snippet(&st, h));
        assert!(text.ends_with("\n/dca/1/on ON\n"), "{text}");
    }

    #[test]
    fn rename_and_reposition() {
        let scn = format!("{:<127}\n/ch/01/mix ON\n", "#4.0# \"A\" \"n\" %000000001 1");
        let r = rename_in_file(&scn, "Bee", Some("m")).unwrap();
        assert!(r.starts_with("#4.0# \"Bee\" \"m\" %000000001 1 "));
        assert!(r.ends_with(" \n/ch/01/mix ON\n"));
        assert_eq!(r.find('\n'), Some(127));
        let chn = format!("{:<127}\n/eq ON\n", "#4.0# 3 \"K\" 0 %0011111100111111 1");
        let r = reposition_preset(&chn, 9, Some(0b10000)).unwrap();
        assert!(r.starts_with("#4.0# 9 \"K\" 0 %0011111100010000 1 "), "{r}");
        assert!(rename_in_file("#4.0#\nshow", "x", None).is_err());
    }
}
