//! Shared machinery of the X32 text files (`.scn`, `.snp`, `.chn`, `.efx`, `.rou`): file kinds,
//! the `#V.V#` header line, the scoped line applier with its load report, and scene safes.
//!
//! Every X32 file is one header line followed by `.scn`-style body lines
//! (`<path> <value> ...`, see [`crate::store::ParamStore::apply_line`]):
//!
//! | kind | header (X016, docs/research/x32-edit-schema.md §6) | body |
//! |---|---|---|
//! | scene `.scn` | `#4.0# "<name>" "<notes>" %<9-bit safes> <hasdata>` | absolute, tree order |
//! | snippet `.snp` | `#4.0# "<name>" <eventtyp> <channels> <auxbuses> <maingrps> <hasdata>` | absolute subset |
//! | channel `.chn` | `#4.0# <pos> "<name>" 0 %<16-bit scope> <hasdata>` | strip-relative (`/eq/1 ...`) + `/headamp/NNN` |
//! | effect `.efx` | `#4.0# <pos> "<name>" 1 %<algorithm> <hasdata>` (FX window: no header) | `type`, `source`, `par` |
//! | routing `.rou` | `#4.0# <pos> "<name>" 2 %<16-bit flags> <hasdata>` | absolute routing/outputs/userrout |
//!
//! X32-Edit writes every header as a 128-byte line (space-padded to 127 characters + `\n`,
//! [`HEADER_WIDTH`]). The 134 factory presets embedded in X32-Edit use the older `#2.0#` format
//! (short lines, FX flags in decimal, FX headers unpadded); they load and save back unchanged.
//!
//! The header line keeps its trailing-space padding ([`Header::width`]) so loaded files save back
//! byte-identically. Typed views live in [`crate::scene`] and [`crate::preset`]; new header formats
//! (X016: `.shw`, `.snp`, `.bnk`) plug in as further typed views over [`Header`].

use std::fmt;

use crate::line::Tokens;
use crate::schema::{Addr, ParamId};
use crate::store::{LineError, Origin, ParamStore};
use crate::value::{Kind, SetError};

/// Width X32-Edit pads `#4.0#` header lines to (the 128-byte header line, newline excluded).
pub const HEADER_WIDTH: usize = 127;

/// X32 file kinds (X32-Edit 4.4.1 file filters; there is no `.tsk`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// `.scn` (also `.001`..`.100` numbered scene exports).
    Scene,
    /// `.snp` snippet.
    Snippet,
    /// `.chn` channel library preset.
    Channel,
    /// `.efx` effect library preset.
    Effect,
    /// `.rou` routing library preset.
    Routing,
    /// `.shw` show (X015; not implemented here).
    Show,
    /// `.bnk` user-assign bank (not implemented here).
    Bank,
}

impl FileKind {
    /// File extension (without the dot).
    pub fn extension(self) -> &'static str {
        match self {
            FileKind::Scene => "scn",
            FileKind::Snippet => "snp",
            FileKind::Channel => "chn",
            FileKind::Effect => "efx",
            FileKind::Routing => "rou",
            FileKind::Show => "shw",
            FileKind::Bank => "bnk",
        }
    }

    /// Kind from a file extension (case-insensitive; `001`..`100` are scene exports).
    pub fn from_extension(ext: &str) -> Option<FileKind> {
        let e = ext.trim_start_matches('.').to_ascii_lowercase();
        Some(match e.as_str() {
            "scn" => FileKind::Scene,
            "snp" => FileKind::Snippet,
            "chn" => FileKind::Channel,
            "efx" => FileKind::Effect,
            "rou" => FileKind::Routing,
            "shw" => FileKind::Show,
            "bnk" => FileKind::Bank,
            n if n.len() == 3
                && n.bytes().all(|b| b.is_ascii_digit())
                && (1..=100).contains(&n.parse::<u32>().unwrap_or(0)) =>
            {
                FileKind::Scene
            }
            _ => return None,
        })
    }

    /// Library preset type number in a `#2.0#` header (0 channel, 1 effect, 2 routing).
    pub fn preset_type(self) -> Option<u32> {
        match self {
            FileKind::Channel => Some(0),
            FileKind::Effect => Some(1),
            FileKind::Routing => Some(2),
            _ => None,
        }
    }

    /// Guess the kind from a file's header line: `<pos> "<name>" <type> ...` is a library preset
    /// of that type, `"<name>" "<notes>" ...` a scene, `"<name>" <masks...>` a snippet. Files
    /// without a header (FX-window `.efx`, `.bnk`) give `None`.
    pub fn sniff(text: &str) -> Option<FileKind> {
        let h = Header::parse(text.lines().next()?).ok()?;
        let f = &h.fields;
        let quoted = |i: usize| f.get(i).is_some_and(|t| t.starts_with('"'));
        if quoted(0) {
            return Some(if quoted(1) {
                FileKind::Scene
            } else if f.len() >= 5 {
                FileKind::Snippet
            } else {
                return None;
            });
        }
        if f.is_empty() {
            return Some(FileKind::Show);
        }
        if quoted(1) {
            return match f.get(2).map(String::as_str) {
                Some("0") => Some(FileKind::Channel),
                Some("1") => Some(FileKind::Effect),
                Some("2") => Some(FileKind::Routing),
                _ => None,
            };
        }
        None
    }
}

/// Why a file could not be loaded (individual bad lines are reported, not errors).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// The file is empty or does not start with a `#V.V#` header.
    NoHeader,
    /// The header line does not have the fields of this file kind.
    BadHeader(String),
    /// A preset of another type (e.g. an `.efx` loaded as a channel preset).
    WrongKind { expected: FileKind, found: String },
    /// The load/save target does not exist (`/ch/99`, FX slot 9).
    BadTarget(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::NoHeader => f.write_str("missing #V.V# header line"),
            FileError::BadHeader(s) => write!(f, "bad header: {s}"),
            FileError::WrongKind { expected, found } => {
                write!(
                    f,
                    "not a .{} file (preset type {found})",
                    expected.extension()
                )
            }
            FileError::BadTarget(t) => write!(f, "bad target {t}"),
        }
    }
}

impl std::error::Error for FileError {}

/// A raw header line: `#<version># <field> <field> ...` plus trailing-space padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// `4.0`, `2.0`, ...
    pub version: String,
    /// The tokens after the version, verbatim (strings keep their quotes).
    pub fields: Vec<String>,
    /// Pad the line with spaces to this many characters (0 = no padding).
    pub width: usize,
}

impl Header {
    pub fn new(version: &str, fields: Vec<String>, width: usize) -> Self {
        Header {
            version: version.to_string(),
            fields,
            width,
        }
    }

    /// Parse a header line. Trailing spaces become [`Header::width`] so the line writes back
    /// unchanged.
    pub fn parse(line: &str) -> Result<Header, FileError> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut toks = Tokens::new(line);
        let first = toks.next().ok_or(FileError::NoHeader)?;
        let version = first
            .strip_prefix('#')
            .and_then(|v| v.strip_suffix('#'))
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .ok_or(FileError::NoHeader)?;
        let width = if line.ends_with(' ') { line.len() } else { 0 };
        Ok(Header {
            version: version.to_string(),
            fields: toks.map(str::to_string).collect(),
            width,
        })
    }

    /// The header line without its newline.
    pub fn to_line(&self) -> String {
        let mut s = format!("#{}#", self.version);
        for f in &self.fields {
            s.push(' ');
            s.push_str(f);
        }
        while s.len() < self.width {
            s.push(' ');
        }
        s
    }
}

/// Split a file into its header and numbered body lines (1-based line numbers of the file;
/// `\r\n` accepted; blank lines included).
pub fn split(text: &str) -> Result<(Header, impl Iterator<Item = (usize, &str)>), FileError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().enumerate();
    let (_, first) = lines.next().ok_or(FileError::NoHeader)?;
    let header = Header::parse(first)?;
    let body = lines.map(|(i, l)| (i + 1, l.strip_suffix('\r').unwrap_or(l)));
    Ok((header, body))
}

/// A body line kept verbatim (an unknown address).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLine {
    /// 1-based line number in the file.
    pub line_no: usize,
    pub text: String,
}

/// A body line that was rejected (or partly applied: values before `error.field` were set).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedLine {
    pub line_no: usize,
    pub text: String,
    pub error: LineError,
}

/// What loading a file did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// File format version from the header (`4.0`, `2.0`).
    pub version: String,
    /// Body lines read.
    pub lines: usize,
    /// Values set (unchanged values included).
    pub values_applied: usize,
    /// Values skipped because the recall scope protects them (scene safes, preset scope).
    pub values_protected: usize,
    /// Lines whose address the schema does not know; kept for saving (scenes) and reported.
    pub unknown: Vec<FileLine>,
    /// Lines with a bad value or too many values.
    pub rejected: Vec<RejectedLine>,
}

impl LoadReport {
    /// No unknown and no rejected lines.
    pub fn is_clean(&self) -> bool {
        self.unknown.is_empty() && self.rejected.is_empty()
    }

    pub(crate) fn new(version: &str) -> Self {
        LoadReport {
            version: version.to_string(),
            ..Default::default()
        }
    }
}

impl fmt::Display for LoadReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "v{}: {} lines, {} values applied, {} protected, {} unknown, {} rejected",
            self.version,
            self.lines,
            self.values_applied,
            self.values_protected,
            self.unknown.len(),
            self.rejected.len()
        )?;
        for u in &self.unknown {
            write!(f, "\n  line {}: unknown address: {}", u.line_no, u.text)?;
        }
        for r in &self.rejected {
            write!(f, "\n  line {}: {}: {}", r.line_no, r.error, r.text)?;
        }
        Ok(())
    }
}

/// Outcome of one applied line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    pub values: usize,
    pub protected: usize,
}

/// Apply one body line whose path has already been resolved to `addr`, setting only the
/// parameters `allow` accepts (the others count as protected). Mirrors
/// [`ParamStore::apply_line`]: values go to the node's fields in order, fewer values leave the
/// rest unchanged, values for FX parameters the active type does not use are validated and
/// ignored. Stops at the first bad value.
pub(crate) fn apply_tokens<'a>(
    store: &ParamStore,
    addr: Addr,
    values: impl Iterator<Item = &'a str>,
    origin: Origin,
    allow: &dyn Fn(ParamId) -> bool,
) -> Result<Applied, (Applied, LineError)> {
    let s = store.schema();
    let (first, count) = match addr {
        Addr::Param(p) => (p, 1usize),
        Addr::Node(n) => {
            let r = s.node(n);
            (ParamId(r.first_param), r.param_count as usize)
        }
    };
    let mut out = Applied::default();
    for (k, tok) in values.enumerate() {
        if k >= count {
            return Err((out, LineError::TooManyValues));
        }
        let p = ParamId(first.0 + k as u16);
        if !allow(p) {
            out.protected += 1;
            continue;
        }
        let r = match store.set_token(p, tok, origin) {
            Ok(_) => Ok(()),
            Err(SetError::Inactive) => store.def(p).parse(tok).map(|_| ()),
            Err(SetError::BadValue) => match lenient_enum(store.def(p).kind, tok) {
                Some(raw) => store.set_raw(p, raw, origin).map(|_| ()),
                None => Err(SetError::BadValue),
            },
            Err(e) => Err(e),
        };
        match r {
            Ok(()) => out.values += 1,
            Err(err) => return Err((out, LineError::Value { field: k, err })),
        }
    }
    Ok(out)
}

/// Enum tokens X32-Edit's file parser accepts besides the exact spelling (X016, emulated
/// `processLine`; the `#2.0#` factory presets use them): the enum index (`Freeze 0`) and
/// `OFF`/`ON` for any 2-valued enum.
fn lenient_enum(kind: Kind, tok: &str) -> Option<i32> {
    let Kind::Enum(values) = kind else {
        return None;
    };
    if let Ok(i) = tok.parse::<i32>() {
        return (0..values.len() as i32).contains(&i).then_some(i);
    }
    match (values.len(), tok) {
        (2, "OFF") => Some(0),
        (2, "ON") => Some(1),
        _ => None,
    }
}

/// Apply `line` (absolute path) with `allow`, recording the outcome in `report`. Returns the
/// resolved address, or `None` for an unknown address (recorded in `report.unknown`).
pub(crate) fn apply_reported(
    store: &ParamStore,
    line_no: usize,
    line: &str,
    path: &str,
    origin: Origin,
    allow: &dyn Fn(ParamId) -> bool,
    report: &mut LoadReport,
) -> Option<Addr> {
    report.lines += 1;
    let mut toks = Tokens::new(line);
    toks.next();
    let Some(addr) = store.lookup(path) else {
        report.unknown.push(FileLine {
            line_no,
            text: line.to_string(),
        });
        return None;
    };
    let (a, err) = match apply_tokens(store, addr, toks, origin, allow) {
        Ok(a) => (a, None),
        Err((a, e)) => (a, Some(e)),
    };
    report.values_applied += a.values;
    report.values_protected += a.protected;
    if let Some(error) = err {
        report.rejected.push(RejectedLine {
            line_no,
            text: line.to_string(),
            error,
        });
    }
    Some(addr)
}

// ---- line layouts (presets, snippets) -------------------------------------------------------

/// One line of a preset or snippet body, kept so the file saves back in its own layout (which
/// lines, in which order, how many values each: `#2.0#` presets have short lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutLine {
    /// `<path> <first `values` values>`; `path` as written in the file (relative or absolute).
    Values { path: String, values: usize },
    /// An unknown (or blank) line, written back verbatim.
    Verbatim(String),
}

/// Maps a layout path to `(absolute path, path to write)`; `None` drops the line on save.
pub(crate) type Resolve<'a> = &'a dyn Fn(&str) -> Option<(String, String)>;

/// Apply body lines through `resolve`, recording the layout.
pub(crate) fn load_layout<'t>(
    store: &ParamStore,
    body: impl Iterator<Item = (usize, &'t str)>,
    resolve: Resolve<'_>,
    origin: Origin,
    allow: &dyn Fn(ParamId) -> bool,
    report: &mut LoadReport,
) -> Vec<LayoutLine> {
    let mut layout = Vec::new();
    for (no, line) in body {
        if line.trim().is_empty() {
            layout.push(LayoutLine::Verbatim(line.to_string()));
            continue;
        }
        let mut toks = Tokens::new(line);
        let path = toks.next().unwrap_or("");
        let resolved = resolve(path).and_then(|(abs, _)| store.lookup(&abs).map(|a| (abs, a)));
        let Some((abs, addr)) = resolved else {
            report.lines += 1;
            report.unknown.push(FileLine {
                line_no: no,
                text: line.to_string(),
            });
            layout.push(LayoutLine::Verbatim(line.to_string()));
            continue;
        };
        let rest = &line[line.find(path).unwrap_or(0) + path.len()..];
        let abs_line = format!("{abs}{rest}");
        apply_reported(store, no, &abs_line, &abs, origin, allow, report);
        let fields = match addr {
            Addr::Param(_) => 1,
            Addr::Node(n) => store.schema().node(n).param_count as usize,
        };
        layout.push(LayoutLine::Values {
            path: path.to_string(),
            values: toks.count().min(fields),
        });
    }
    layout
}

/// Write the values of `addr` (the first `n` for a node) as ` <v> <v>...`.
pub(crate) fn write_values(store: &ParamStore, addr: Addr, n: usize, out: &mut String) {
    let ids: Box<dyn Iterator<Item = ParamId>> = match addr {
        Addr::Param(p) => Box::new(std::iter::once(p)),
        Addr::Node(nd) => Box::new(store.schema().params_of(nd)),
    };
    for p in ids.take(n) {
        out.push(' ');
        // writing to a String cannot fail
        let _ = store.format_value(p, out);
    }
}

/// Write a layout's lines (each ending in `\n`).
pub(crate) fn write_layout(
    store: &ParamStore,
    layout: &[LayoutLine],
    resolve: Resolve<'_>,
    out: &mut String,
) {
    for l in layout {
        match l {
            LayoutLine::Verbatim(t) => out.push_str(t),
            LayoutLine::Values { path, values } => {
                let Some((abs, written)) = resolve(path) else {
                    continue;
                };
                let Some(addr) = store.lookup(&abs) else {
                    continue;
                };
                out.push_str(&written);
                write_values(store, addr, *values, out);
            }
        }
        out.push('\n');
    }
}

// ---- scene safes / recall scope -----------------------------------------------------------

/// The 9-bit scene safes of a scene header and `/-show/showfile/scene/NNN/safes`: a set bit
/// protects that parameter group from being recalled.
///
/// Bit meanings come from X32-Edit 4.4.1's scene list (`SceneControl`): columns `Rou Out HA Con
/// Ch Bus FX TB` (button texts "Routing I/O", "Out Patch/User", "Preamp (HA)", "Configuration",
/// "Chan Process", "Buses", "Effects", "Talkback"); `safesClicked(row, col)` toggles bit
/// `0x100 >> (col - 4)`. Bit 0 has no column in X32-Edit and protects nothing here. Which nodes
/// each group covers is our reading of the labels ([`SceneSafes::group_of`]); it is not taken
/// from the console firmware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SceneSafes(pub u16);

impl SceneSafes {
    /// `/config/routing...` (input/AES50/card/output/playback routing).
    pub const ROUTING: u16 = 1 << 8;
    /// `/outputs/...` and `/config/userrout/...` (output patch, user in/out).
    pub const OUT_PATCH: u16 = 1 << 7;
    /// `/headamp/...` (gain, phantom).
    pub const PREAMP: u16 = 1 << 6;
    /// Remaining `/config/...` (links, mute groups, solo, osc, user controls, DCA names...).
    pub const CONFIG: u16 = 1 << 5;
    /// `/ch`, `/auxin`, `/fxrtn` strips.
    pub const CHANNELS: u16 = 1 << 4;
    /// `/bus`, `/mtx`, `/main`, `/dca`.
    pub const BUSES: u16 = 1 << 3;
    /// `/fx/...`.
    pub const EFFECTS: u16 = 1 << 2;
    /// `/config/talk...`.
    pub const TALKBACK: u16 = 1 << 1;
    /// Mask of the 9 header bits.
    pub const MASK: u16 = 0x1ff;
    /// Groups with their X32-Edit column labels, in column order.
    pub const GROUPS: [(u16, &'static str); 8] = [
        (Self::ROUTING, "Routing I/O"),
        (Self::OUT_PATCH, "Out Patch/User"),
        (Self::PREAMP, "Preamp (HA)"),
        (Self::CONFIG, "Configuration"),
        (Self::CHANNELS, "Chan Process"),
        (Self::BUSES, "Buses"),
        (Self::EFFECTS, "Effects"),
        (Self::TALKBACK, "Talkback"),
    ];

    pub fn contains(self, bits: u16) -> bool {
        self.0 & bits == bits
    }

    /// The safes group a scene node path belongs to (`None`: `/-...` trees, never protected).
    pub fn group_of(path: &str) -> Option<u16> {
        let top = |p: &str| path == p || path.starts_with(p) && path[p.len()..].starts_with('/');
        Some(if top("/config/routing") {
            Self::ROUTING
        } else if top("/config/userrout") || top("/outputs") {
            Self::OUT_PATCH
        } else if top("/headamp") {
            Self::PREAMP
        } else if top("/config/talk") {
            Self::TALKBACK
        } else if top("/config") {
            Self::CONFIG
        } else if top("/ch") || top("/auxin") || top("/fxrtn") {
            Self::CHANNELS
        } else if top("/bus") || top("/mtx") || top("/main") || top("/dca") {
            Self::BUSES
        } else if top("/fx") {
            Self::EFFECTS
        } else {
            return None;
        })
    }

    /// Whether these safes protect the node at `path`.
    pub fn protects(self, path: &str) -> bool {
        Self::group_of(path).is_some_and(|g| self.0 & g != 0)
    }
}

impl fmt::Display for SceneSafes {
    /// `%` and 9 binary digits, as in the header.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "%{:09b}", self.0 & Self::MASK)
    }
}

/// What a scene or snippet recall may change (partial recall).
///
/// Built from the scene's header safes ([`RecallScope::from_safes`]); the console-wide extras
/// are explicit fields so the show layer (X015: `/-prefs/safe_masterlevels`, channel safes,
/// `/-show` recall settings) can fill them in.
#[derive(Clone, Copy)]
pub struct RecallScope<'a> {
    /// Protected groups.
    pub safes: SceneSafes,
    /// `/-prefs/safe_masterlevels` ("Safe Main Levels"): keep `/main/st` and `/main/m` faders.
    pub safe_master_levels: bool,
    /// Apply `/-...` lines (the `/-stat` surface-state tail). X32-Edit applies them.
    pub surface_state: bool,
    /// Extra per-parameter guard: return false to protect a parameter (channel safes...).
    pub allow: Option<&'a (dyn Fn(ParamId) -> bool + 'a)>,
}

impl fmt::Debug for RecallScope<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecallScope")
            .field("safes", &self.safes)
            .field("safe_master_levels", &self.safe_master_levels)
            .field("surface_state", &self.surface_state)
            .field("allow", &self.allow.is_some())
            .finish()
    }
}

impl Default for RecallScope<'_> {
    fn default() -> Self {
        Self::full()
    }
}

impl<'a> RecallScope<'a> {
    /// Recall everything (file import, init scene).
    pub fn full() -> Self {
        RecallScope {
            safes: SceneSafes(0),
            safe_master_levels: false,
            surface_state: true,
            allow: None,
        }
    }

    /// Recall everything the safes do not protect.
    pub fn from_safes(safes: SceneSafes) -> Self {
        RecallScope {
            safes,
            ..Self::full()
        }
    }

    /// Also honour the store's `/-prefs/safe_masterlevels`.
    pub fn with_store_prefs(mut self, store: &ParamStore) -> Self {
        if let Some(p) = store.schema().lookup_param("/-prefs/safe_masterlevels") {
            self.safe_master_levels = store.get_raw(p) != 0;
        }
        self
    }

    /// Whether a parameter may be recalled.
    pub fn allows(&self, store: &ParamStore, p: ParamId) -> bool {
        let s = store.schema();
        let node = s.path(s.param_node(p));
        if node.starts_with("/-") {
            if !self.surface_state {
                return false;
            }
        } else if self.safes.protects(node) {
            return false;
        }
        if self.safe_master_levels
            && (node == "/main/st/mix" || node == "/main/m/mix")
            && s.field_name(p) == "fader"
        {
            return false;
        }
        self.allow.is_none_or(|f| f(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_parse_write() {
        let l = "#4.0# \"Rivers\" \"\" %000000000 1     ";
        let h = Header::parse(l).unwrap();
        assert_eq!(h.version, "4.0");
        assert_eq!(h.fields, ["\"Rivers\"", "\"\"", "%000000000", "1"]);
        assert_eq!(h.width, l.len());
        assert_eq!(h.to_line(), l);
        let h = Header::parse("#2.0# 78 \"Sound Stage\" 1 5 1").unwrap();
        assert_eq!(h.width, 0);
        assert_eq!(h.fields[1], "\"Sound Stage\"");
        assert_eq!(h.to_line(), "#2.0# 78 \"Sound Stage\" 1 5 1");
        assert_eq!(Header::parse("/ch/01/mix ON"), Err(FileError::NoHeader));
        assert_eq!(Header::parse(""), Err(FileError::NoHeader));
    }

    #[test]
    fn kinds() {
        assert_eq!(FileKind::from_extension(".SCN"), Some(FileKind::Scene));
        assert_eq!(FileKind::from_extension("042"), Some(FileKind::Scene));
        assert_eq!(FileKind::from_extension("000"), None);
        assert_eq!(FileKind::from_extension("efx"), Some(FileKind::Effect));
        assert_eq!(FileKind::from_extension("tsk"), None);
        assert_eq!(
            FileKind::sniff("#4.0# \"a\" \"\" %0 1\n"),
            Some(FileKind::Scene)
        );
        assert_eq!(
            FileKind::sniff("#2.0# 4 \"Kick\" 0 %0011111100111100 1\n/eq ON\n"),
            Some(FileKind::Channel)
        );
        assert_eq!(
            FileKind::sniff("#2.0# 4 \"x\" 2 %0 1"),
            Some(FileKind::Routing)
        );
        assert_eq!(FileKind::sniff("hello"), None);
        assert_eq!(
            FileKind::sniff("#4.0# \"s\" 3 3 0 0 1"),
            Some(FileKind::Snippet)
        );
        assert_eq!(FileKind::sniff("#4.0#\nshow"), Some(FileKind::Show));
        assert_eq!(FileKind::sniff("type HALL\n"), None);
    }

    #[test]
    fn lenient_enums() {
        let st = ParamStore::new();
        let mut r = LoadReport::default();
        let all = |_| true;
        // /ch/01/mix/on is OFF/ON; /ch/01/gate/mode by index
        apply_reported(&st, 1, "/ch/01/gate ON 2", "/ch/01/gate", 0, &all, &mut r);
        assert!(r.is_clean(), "{r}");
        let p = st.schema().lookup_param("/ch/01/gate/mode").unwrap();
        assert_eq!(st.get_raw(p), 2);
        apply_reported(&st, 2, "/ch/01/gate MAYBE", "/ch/01/gate", 0, &all, &mut r);
        assert_eq!(r.rejected.len(), 1);
        assert_eq!(lenient_enum(Kind::Enum(&["A", "B", "C"]), "ON"), None);
        assert_eq!(lenient_enum(Kind::Enum(&["LO", "HI"]), "ON"), Some(1));
    }

    #[test]
    fn safes_groups() {
        let s = SceneSafes(SceneSafes::ROUTING | SceneSafes::TALKBACK);
        assert!(s.protects("/config/routing/IN"));
        assert!(s.protects("/config/routing"));
        assert!(s.protects("/config/talk/A"));
        assert!(!s.protects("/config/chlink"));
        assert!(!s.protects("/config/routingx"));
        assert!(!s.protects("/-stat/selidx"));
        assert_eq!(
            SceneSafes::group_of("/main/st/mix"),
            Some(SceneSafes::BUSES)
        );
        assert_eq!(
            SceneSafes::group_of("/fxrtn/01/mix"),
            Some(SceneSafes::CHANNELS)
        );
        assert_eq!(SceneSafes::group_of("/fx/1/par"), Some(SceneSafes::EFFECTS));
        assert_eq!(
            SceneSafes::group_of("/outputs/main/01"),
            Some(SceneSafes::OUT_PATCH)
        );
        assert_eq!(
            SceneSafes::group_of("/headamp/000"),
            Some(SceneSafes::PREAMP)
        );
        assert_eq!(SceneSafes(0b101).to_string(), "%000000101");
    }
}
