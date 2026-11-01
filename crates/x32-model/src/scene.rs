//! Scene (`.scn`) and snippet (`.snp`) load/save, and the console power-on state.
//!
//! A scene is the 128-byte header `#4.0# "<name>" "<notes>" %<safes> <hasdata>` (the values of
//! `/-show/showfile/scene/NNN`, padded to 127 characters) followed by every scene node in tree
//! order, as X32-Edit's `Cnode::getAllParams` writes it ([`save_scene`]). X32-Edit's writer stops
//! there; a scene saved by the console (`fixtures/Rivers.scn`) also has a `/-stat` tail
//! (`selidx`, `chfaderbank`, ...). Lines the canonical writer does not produce (that tail,
//! other `/-...` lines, unknown addresses) are kept in [`Scene::extras`] with the line they
//! followed and written back there, so a loaded scene saves byte-identically; unknown lines are
//! also reported. Recall honours a [`RecallScope`] (header safes, safe main levels, ...).
//!
//! A snippet is `#4.0# "<name>" <eventtyp> <channels> <auxbuses> <maingrps> <hasdata>` plus a
//! subset of absolute lines (single-parameter lines are common). It loads and saves in its own
//! [`LayoutLine`] layout; a new snippet's layout comes from its masks
//! ([`crate::show::snippet_layout`]).
//!
//! Power-on state: [`power_on`] / [`reset_to_power_on`] load X016's
//! `data/schema/x32-defaults.scn` and `x32-defaults-internal.scn` (the `/-...` trees) on top of
//! the all-step-0 [`ParamStore::new`].

use std::collections::HashMap;

use crate::files::{
    apply_reported, load_layout, split, write_layout, FileError, Header, LayoutLine, LoadReport,
    RecallScope, SceneSafes, HEADER_WIDTH,
};
use crate::line::{unquote, Tokens};
use crate::schema::{Addr, ParamId};
use crate::store::{Origin, ParamStore, ORIGIN_LOCAL};

/// Version X32-Edit 4.4.1 writes in every header.
pub const FILE_VERSION: &str = "4.0";

/// X32 power-on scene (X016: X32-Edit's embedded init config for model X32, written by its
/// scene writer).
pub const DEFAULTS_SCN: &str = include_str!("../../../data/schema/x32-defaults.scn");
/// Power-on values of the `/-...` trees (`/-prefs`, `/-stat`, ...; no header).
pub const DEFAULTS_INTERNAL_SCN: &str =
    include_str!("../../../data/schema/x32-defaults-internal.scn");

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', ""))
}

fn parse_int(tok: &str, what: &str) -> Result<i64, FileError> {
    tok.parse()
        .map_err(|_| FileError::BadHeader(format!("{what}: {tok}")))
}

/// Parse `%0101` or a decimal number.
pub(crate) fn parse_mask(tok: &str, what: &str) -> Result<(u32, bool), FileError> {
    match tok.strip_prefix('%') {
        Some(b) => u32::from_str_radix(b, 2)
            .map(|v| (v, true))
            .map_err(|_| FileError::BadHeader(format!("{what}: {tok}"))),
        None => parse_int(tok, what).map(|v| (v as u32, false)),
    }
}

// ---- scene ---------------------------------------------------------------------------------

/// A scene header (`/-show/showfile/scene/NNN`: name, notes, safes, hasdata).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneHeader {
    pub version: String,
    pub name: String,
    pub notes: String,
    pub safes: SceneSafes,
    pub hasdata: i32,
    /// Header line width (spaces pad up to it).
    pub width: usize,
}

impl SceneHeader {
    pub fn new(name: &str, notes: &str) -> Self {
        SceneHeader {
            version: FILE_VERSION.to_string(),
            name: name.to_string(),
            notes: notes.to_string(),
            safes: SceneSafes(0),
            hasdata: 1,
            width: HEADER_WIDTH,
        }
    }

    pub fn from_header(h: &Header) -> Result<Self, FileError> {
        let [name, notes, safes, hasdata] = h.fields.as_slice() else {
            return Err(FileError::BadHeader(format!(
                "scene header needs 4 fields, has {}",
                h.fields.len()
            )));
        };
        Ok(SceneHeader {
            version: h.version.clone(),
            name: unquote(name).to_string(),
            notes: unquote(notes).to_string(),
            safes: SceneSafes(parse_mask(safes, "safes")?.0 as u16),
            hasdata: parse_int(hasdata, "hasdata")? as i32,
            width: h.width,
        })
    }

    pub fn to_header(&self) -> Header {
        Header::new(
            &self.version,
            vec![
                quote(&self.name),
                quote(&self.notes),
                self.safes.to_string(),
                self.hasdata.to_string(),
            ],
            self.width,
        )
    }

    /// The recall scope of these safes.
    pub fn scope(&self) -> RecallScope<'static> {
        RecallScope::from_safes(self.safes)
    }
}

/// A line kept beside the canonical scene body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtraLine {
    /// Unknown address (or a blank line): written back verbatim.
    Unknown(String),
    /// A known line the scene writer does not produce (`/-stat/selidx`): written from the store.
    Known(Addr),
}

/// An extra line and the canonical line it followed (`None`: right after the header).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extra {
    pub after: Option<String>,
    pub line: ExtraLine,
}

/// What a loaded scene needs to be saved again (the parameter values live in the store).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scene {
    pub header: SceneHeader,
    pub extras: Vec<Extra>,
}

impl Scene {
    pub fn new(name: &str, notes: &str) -> Self {
        Scene {
            header: SceneHeader::new(name, notes),
            extras: Vec::new(),
        }
    }
}

/// The path the scene writer emits for a canonical address (a scene node), else `None`.
fn canonical_path(store: &ParamStore, addr: Addr) -> Option<&'static str> {
    let s = store.schema();
    let n = match addr {
        Addr::Node(n) => n,
        Addr::Param(p) => s.param_node(p),
    };
    // the schema is 'static (Schema::get)
    let s: &'static crate::schema::Schema = s;
    s.in_scene(n).then(|| s.path(n))
}

/// Load a scene into `store`, recalling what `scope` allows (use
/// `RecallScope::from_safes(header.safes)` to honour the file's own safes, see
/// [`load_scene_with_safes`]). Unknown and rejected lines are reported, never fatal.
pub fn load_scene(
    store: &ParamStore,
    text: &str,
    scope: &RecallScope<'_>,
    origin: Origin,
) -> Result<(Scene, LoadReport), FileError> {
    let (h, body) = split(text)?;
    let header = SceneHeader::from_header(&h)?;
    let mut report = LoadReport::new(&h.version);
    let allow = |p: ParamId| scope.allows(store, p);
    let mut extras = Vec::new();
    let mut last: Option<&'static str> = None;
    for (no, line) in body {
        if line.trim().is_empty() {
            // kept (not reported) so the file saves back unchanged
            extras.push(Extra {
                after: last.map(str::to_string),
                line: ExtraLine::Unknown(line.to_string()),
            });
            continue;
        }
        let path = Tokens::new(line).next().unwrap_or("");
        let addr = apply_reported(store, no, line, path, origin, &allow, &mut report);
        let extra = match addr {
            None => ExtraLine::Unknown(line.to_string()),
            Some(a) => match canonical_path(store, a) {
                Some(p) => {
                    last = Some(p);
                    continue;
                }
                None => ExtraLine::Known(a),
            },
        };
        extras.push(Extra {
            after: last.map(str::to_string),
            line: extra,
        });
    }
    Ok((Scene { header, extras }, report))
}

/// [`load_scene`] with the scope of the file's own header safes (plus the store's
/// `/-prefs/safe_masterlevels`), as the console recalls a stored scene.
pub fn load_scene_with_safes(
    store: &ParamStore,
    text: &str,
    origin: Origin,
) -> Result<(Scene, LoadReport), FileError> {
    let (h, _) = split(text)?;
    let header = SceneHeader::from_header(&h)?;
    let scope = header.scope().with_store_prefs(store);
    load_scene(store, text, &scope, origin)
}

fn write_extra(store: &ParamStore, e: &Extra, out: &mut String) {
    match &e.line {
        ExtraLine::Unknown(t) => out.push_str(t),
        ExtraLine::Known(Addr::Node(n)) => {
            let _ = store.format_node_line(*n, out);
        }
        ExtraLine::Known(Addr::Param(p)) => {
            let _ = store.format_param_line(*p, out);
        }
    }
    out.push('\n');
}

type Anchors<'a> = HashMap<Option<&'a str>, Vec<&'a Extra>>;

fn flush<'a>(store: &ParamStore, map: &mut Anchors<'a>, key: Option<&'a str>, out: &mut String) {
    if let Some(v) = map.remove(&key) {
        for e in v {
            write_extra(store, e, out);
        }
    }
}

/// Write the store as a scene: header, every scene node in tree order (X32-Edit's writer), with
/// the scene's extras at their places. A loaded scene saves back byte-identically.
pub fn save_scene(store: &ParamStore, scene: &Scene) -> String {
    let s = store.schema();
    let mut out = String::with_capacity(70_000);
    out.push_str(&scene.header.to_header().to_line());
    out.push('\n');
    let mut by_anchor: Anchors = HashMap::new();
    for e in &scene.extras {
        by_anchor.entry(e.after.as_deref()).or_default().push(e);
    }
    flush(store, &mut by_anchor, None, &mut out);
    for n in s.nodes().filter(|&n| s.in_scene(n)) {
        let _ = store.format_node_line(n, &mut out);
        out.push('\n');
        flush(store, &mut by_anchor, Some(s.path(n)), &mut out);
    }
    // anchors that no longer exist: append in file order
    for e in &scene.extras {
        if by_anchor.contains_key(&e.after.as_deref()) {
            write_extra(store, e, &mut out);
        }
    }
    out
}

// ---- snippet -------------------------------------------------------------------------------

/// A snippet header (`/-show/showfile/snippet/NNN`): name, the four filter masks, hasdata.
///
/// Mask bits (X016): `eventtyp` 0 preamp+delay, 1 config, 2 eq, 3 gate+dyn, 4 insert, 5 grp,
/// 6 fader+pan, 7 mute, 8-10 sends 1-8/9-12/13-16, 11 st/mono/mlevel, 12 bus/matrix sends,
/// 13-20 FX 1-8, 21 solo config, 22 talkback, 23 routing, 24 outputs, 25/26 userrout in/out;
/// `channels` bit k = `/ch/k+1`; `auxbuses` 0-7 auxin, 8-15 fxrtn, 16-31 bus; `maingrps` 0-5
/// mtx, 6 main/st, 7 main/m, 8-15 dca.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetHeader {
    pub version: String,
    pub name: String,
    pub eventtyp: i32,
    pub channels: i32,
    pub auxbuses: i32,
    pub maingrps: i32,
    pub hasdata: i32,
    pub width: usize,
}

impl SnippetHeader {
    pub fn new(name: &str) -> Self {
        SnippetHeader {
            version: FILE_VERSION.to_string(),
            name: name.to_string(),
            eventtyp: 0,
            channels: 0,
            auxbuses: 0,
            maingrps: 0,
            hasdata: 1,
            width: HEADER_WIDTH,
        }
    }

    pub fn from_header(h: &Header) -> Result<Self, FileError> {
        let [name, ev, ch, aux, main, hasdata] = h.fields.as_slice() else {
            return Err(FileError::BadHeader(format!(
                "snippet header needs 6 fields, has {}",
                h.fields.len()
            )));
        };
        Ok(SnippetHeader {
            version: h.version.clone(),
            name: unquote(name).to_string(),
            eventtyp: parse_int(ev, "eventtyp")? as i32,
            channels: parse_int(ch, "channels")? as i32,
            auxbuses: parse_int(aux, "auxbuses")? as i32,
            maingrps: parse_int(main, "maingrps")? as i32,
            hasdata: parse_int(hasdata, "hasdata")? as i32,
            width: h.width,
        })
    }

    pub fn to_header(&self) -> Header {
        Header::new(
            &self.version,
            vec![
                quote(&self.name),
                self.eventtyp.to_string(),
                self.channels.to_string(),
                self.auxbuses.to_string(),
                self.maingrps.to_string(),
                self.hasdata.to_string(),
            ],
            self.width,
        )
    }
}

/// A snippet: header and body layout (the values live in the store).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub header: SnippetHeader,
    pub layout: Vec<LayoutLine>,
}

fn absolute(p: &str) -> Option<(String, String)> {
    Some((p.to_string(), p.to_string()))
}

/// Load a snippet into `store` (absolute lines, recalled within `scope`).
pub fn load_snippet(
    store: &ParamStore,
    text: &str,
    scope: &RecallScope<'_>,
    origin: Origin,
) -> Result<(Snippet, LoadReport), FileError> {
    let (h, body) = split(text)?;
    let header = SnippetHeader::from_header(&h)?;
    let mut report = LoadReport::new(&h.version);
    let allow = |p: ParamId| scope.allows(store, p);
    let layout = load_layout(store, body, &absolute, origin, &allow, &mut report);
    Ok((Snippet { header, layout }, report))
}

/// Write a snippet from the store in its layout.
pub fn save_snippet(store: &ParamStore, snippet: &Snippet) -> String {
    let mut out = snippet.header.to_header().to_line();
    out.push('\n');
    write_layout(store, &snippet.layout, &absolute, &mut out);
    out
}

// ---- power-on state ------------------------------------------------------------------------

/// Apply the power-on scene and the `/-...` power-on values (full scope). Returns the reports
/// of both files.
pub fn load_power_on_defaults(store: &ParamStore, origin: Origin) -> (LoadReport, LoadReport) {
    let full = RecallScope::full();
    let (_, a) = load_scene(store, DEFAULTS_SCN, &full, origin).expect("embedded defaults scene");
    let mut b = LoadReport::new(FILE_VERSION);
    let allow = |p: ParamId| full.allows(store, p);
    for (i, line) in DEFAULTS_INTERNAL_SCN.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let path = Tokens::new(line).next().unwrap_or("");
        apply_reported(store, i + 1, line, path, origin, &allow, &mut b);
    }
    (a, b)
}

/// A store at the X32 power-on state. The loaded values are queued like any change, so the
/// RT consumer's first drain delivers the power-on state.
pub fn power_on() -> ParamStore {
    let st = ParamStore::new();
    load_power_on_defaults(&st, ORIGIN_LOCAL);
    st
}

/// Reset every parameter to the power-on state (changes are notified).
pub fn reset_to_power_on(store: &ParamStore) {
    store.reset_to_defaults();
    load_power_on_defaults(store, ORIGIN_LOCAL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_header_round_trip() {
        let h = SceneHeader::new("Show", "a note");
        let line = h.to_header().to_line();
        assert_eq!(line.len(), 127);
        assert!(line.starts_with("#4.0# \"Show\" \"a note\" %000000000 1 "));
        let back = SceneHeader::from_header(&Header::parse(&line).unwrap()).unwrap();
        assert_eq!(back, h);
        assert!(SceneHeader::from_header(&Header::parse("#4.0# \"x\"").unwrap()).is_err());
    }

    #[test]
    fn snippet_header_round_trip() {
        let line = format!("{:<127}", "#4.0# \"Ch1-2 cfg\" 3 3 0 -2147483648 1");
        let h = SnippetHeader::from_header(&Header::parse(&line).unwrap()).unwrap();
        assert_eq!((h.eventtyp, h.channels, h.maingrps), (3, 3, i32::MIN));
        assert_eq!(h.to_header().to_line(), line);
    }

    #[test]
    fn power_on_state() {
        let st = power_on();
        let (a, b) = load_power_on_defaults(&st, 0);
        assert!(a.is_clean(), "{a}");
        // /-prefs/iQ and /-prefs/key are console-only (not in X32-Edit's tree)
        assert!(b.rejected.is_empty(), "{b}");
        assert!(st.take_rt_consumer().is_some());
        let p = |s: &str| st.schema().lookup_param(s).unwrap();
        assert_eq!(st.fx_type(1).unwrap().token, "VRM");
        assert_eq!(
            st.with_str(p("/bus/01/config/name"), |s| s.to_string())
                .unwrap(),
            "MixBus 1"
        );
        let mut t = String::new();
        st.format_value(p("/dca/1/fader"), &mut t).unwrap();
        assert_eq!(t, "  0.0");
        // saving the power-on store reproduces the defaults file
        assert_eq!(save_scene(&st, &Scene::new("", "")), DEFAULTS_SCN);
    }
}
