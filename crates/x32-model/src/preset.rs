//! Library presets: channel (`.chn`), effect (`.efx`, also the headerless FX-window export) and
//! routing (`.rou`).
//!
//! Header (X016): `#4.0# <pos> "<name>" <type> %<16-bit flags> <hasdata>`, 128-byte line; type
//! 0 channel, 1 effect, 2 routing. The effect flags are the slot's FX algorithm id
//! (`fxalg_sequence[slot][type]`, [`crate::FxType::algorithm`]); [`save_preset`] recomputes them.
//! X32-Edit's 134 embedded factory presets are `#2.0#` with short lines and decimal FX flags.
//!
//! Bodies:
//! - channel: strip-relative `/config "<name>" <icon> <color>` (no source), `/delay`,
//!   `/preamp`, `/gate`, `/gate/filter`, `/dyn`, `/dyn/filter`, `/eq`, `/eq/N`, `/mix`,
//!   `/mix/NN`, then the absolute `/headamp/NNN` of the strip's source;
//! - effect: `type <TYPE>`, `source <L> <R>` (slots 1-4), `par <64 values>`, relative to
//!   `/fx/N` without a slash;
//! - routing: absolute `/config/routing`, its blocks, `/outputs/...`, `/config/userrout/in|out`.
//!
//! A loaded preset keeps its [`LayoutLine`] layout, so it saves back in the same lines and value
//! counts (byte-identical for X32-Edit's files and for the factory presets, except tokens the
//! parser tolerates but 4.4.1 never prints). New presets use [`default_layout`].
//!
//! Channel recall scope ([`ChannelScope`], console `/load libchan` scope bits): 0 preamp (HA),
//! 1 config, 2 gate, 3 dyn, 4 EQ, 5 sends. A preset's default scope is the low byte of its header
//! flags (the factory presets differ only there; their high byte is always `%00111111` but one).
//! The section a line belongs to is our reading of those labels.
//!
//! The strip's headamp is `/headamp/<source-1>` for sources `In01`-`In32` (source 1..=32), the
//! local inputs as X32-Edit's sample writes them; other sources have no headamp line.

use crate::files::{
    load_layout, split, write_layout, FileError, FileKind, Header, LayoutLine, LoadReport,
    HEADER_WIDTH,
};
use crate::line::{unquote, Tokens};
use crate::scene::{parse_mask, FILE_VERSION};
use crate::schema::{ParamId, FX_SLOTS};
use crate::store::{Origin, ParamStore};

/// Header of a library preset (`/-libs/{ch,fx,r}/NNN`: pos, name, type, flags, hasdata).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryHeader {
    pub version: String,
    /// Library position 1..=100.
    pub pos: i32,
    pub name: String,
    pub kind: FileKind,
    /// Channel/routing scope bits, effect algorithm id.
    pub flags: u32,
    /// Flags written as `%` + 16 binary digits (4.x) or decimal (`#2.0#` effects).
    pub flags_binary: bool,
    pub hasdata: i32,
    pub width: usize,
}

impl LibraryHeader {
    pub fn new(kind: FileKind, pos: i32, name: &str) -> Self {
        LibraryHeader {
            version: FILE_VERSION.to_string(),
            pos,
            name: name.to_string(),
            kind,
            flags: if kind == FileKind::Channel {
                0b0011_1111_0011_1111
            } else {
                0
            },
            flags_binary: true,
            hasdata: 1,
            width: HEADER_WIDTH,
        }
    }

    pub fn from_header(h: &Header) -> Result<Self, FileError> {
        let [pos, name, ty, flags, hasdata] = h.fields.as_slice() else {
            return Err(FileError::BadHeader(format!(
                "library header needs 5 fields, has {}",
                h.fields.len()
            )));
        };
        let kind = match ty.as_str() {
            "0" => FileKind::Channel,
            "1" => FileKind::Effect,
            "2" => FileKind::Routing,
            t => return Err(FileError::BadHeader(format!("preset type {t}"))),
        };
        let (flags, flags_binary) = parse_mask(flags, "flags")?;
        let int = |t: &str, what: &str| {
            t.parse::<i32>()
                .map_err(|_| FileError::BadHeader(format!("{what}: {t}")))
        };
        Ok(LibraryHeader {
            version: h.version.clone(),
            pos: int(pos, "pos")?,
            name: unquote(name).to_string(),
            kind,
            flags,
            flags_binary,
            hasdata: int(hasdata, "hasdata")?,
            width: h.width,
        })
    }

    pub fn to_header(&self) -> Header {
        let flags = if self.flags_binary {
            format!("%{:016b}", self.flags & 0xffff)
        } else {
            self.flags.to_string()
        };
        Header::new(
            &self.version,
            vec![
                self.pos.to_string(),
                format!("\"{}\"", self.name.replace('"', "")),
                self.kind.preset_type().unwrap_or(0).to_string(),
                flags,
                self.hasdata.to_string(),
            ],
            self.width,
        )
    }
}

/// Channel preset recall scope bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChannelScope(pub u8);

impl ChannelScope {
    pub const PREAMP: u8 = 1 << 0;
    pub const CONFIG: u8 = 1 << 1;
    pub const GATE: u8 = 1 << 2;
    pub const DYN: u8 = 1 << 3;
    pub const EQ: u8 = 1 << 4;
    pub const SENDS: u8 = 1 << 5;
    pub const ALL: ChannelScope = ChannelScope(0x3f);

    /// The default scope stored in a channel preset header (low byte of the flags).
    pub fn from_flags(flags: u32) -> Self {
        ChannelScope((flags & 0x3f) as u8)
    }

    /// Section bit of a strip-relative node path (`/eq/1` -> EQ); `/headamp` is PREAMP.
    pub fn section(rel: &str) -> Option<u8> {
        let first = rel.trim_start_matches('/').split('/').next()?;
        Some(match first {
            "preamp" | "headamp" => Self::PREAMP,
            "config" | "delay" | "insert" | "grp" | "automix" => Self::CONFIG,
            "gate" => Self::GATE,
            "dyn" => Self::DYN,
            "eq" => Self::EQ,
            "mix" => Self::SENDS,
            _ => return None,
        })
    }
}

/// Where a preset is recalled to / saved from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetTarget<'a> {
    /// A strip node path: `/ch/05`, `/auxin/01`, `/bus/03`, `/main/st`.
    Channel(&'a str),
    /// FX slot `1..=8`.
    Effect(usize),
    Routing,
}

impl PresetTarget<'_> {
    pub fn kind(&self) -> FileKind {
        match self {
            PresetTarget::Channel(_) => FileKind::Channel,
            PresetTarget::Effect(_) => FileKind::Effect,
            PresetTarget::Routing => FileKind::Routing,
        }
    }

    fn check(&self, store: &ParamStore) -> Result<(), FileError> {
        let ok = match *self {
            PresetTarget::Channel(s) => {
                store.schema().lookup_node(&format!("{s}/config")).is_some()
            }
            PresetTarget::Effect(n) => (1..=FX_SLOTS).contains(&n),
            PresetTarget::Routing => true,
        };
        ok.then_some(())
            .ok_or_else(|| FileError::BadTarget(format!("{self:?}")))
    }

    /// `(absolute, written)` path of a body path; `for_save` drops a headamp line the strip
    /// does not have.
    fn resolve(&self, store: &ParamStore, path: &str, for_save: bool) -> Option<(String, String)> {
        match *self {
            PresetTarget::Channel(strip) => {
                if path.starts_with("/headamp/") {
                    return match headamp_of(store, strip) {
                        Some(h) => Some((h.clone(), h)),
                        None if for_save => None,
                        None => Some((path.to_string(), path.to_string())),
                    };
                }
                Some((format!("{strip}{path}"), path.to_string()))
            }
            PresetTarget::Effect(slot) => Some((format!("/fx/{slot}/{path}"), path.to_string())),
            PresetTarget::Routing => Some((path.to_string(), path.to_string())),
        }
    }
}

/// `/headamp/NNN` of a strip whose source is a local input (`In01`-`In32`).
pub fn headamp_of(store: &ParamStore, strip: &str) -> Option<String> {
    let p = store
        .schema()
        .lookup_param(&format!("{strip}/config/source"))?;
    let src = store.get_raw(p);
    (1..=32)
        .contains(&src)
        .then(|| format!("/headamp/{:03}", src - 1))
}

/// `/headamp/NNN` index (0-127: local, AES50-A, AES50-B) of routed input `k` (1..=32) under the
/// store's input routing (`/config/routing`, user in patch); `None` for card inputs or no source.
pub fn input_headamp(st: &ParamStore, k: usize) -> Option<u16> {
    let s = st.schema();
    let raw = |path: &str| s.lookup_param(path).map(|p| st.get_raw(p));
    let block = ["1-8", "9-16", "17-24", "25-32"].get((k - 1) / 8)?;
    let set = if raw("/config/routing/routswitch")? == 1 {
        "PLAY"
    } else {
        "IN"
    };
    let p = s.lookup_param(&format!("/config/routing/{set}/{block}"))?;
    let token = st
        .def(p)
        .enum_values()
        .get(st.get_raw(p) as usize)?
        .to_string();
    let off = ((k - 1) % 8) as u16;
    let start = |rest: &str| -> Option<u16> { rest.split('-').next()?.parse::<u16>().ok() };
    if let Some(r) = token.strip_prefix("AN") {
        return Some(start(r)? - 1 + off);
    }
    if let Some(r) = token.strip_prefix("UIN") {
        let u = start(r)? + off;
        let v = raw(&format!("/config/userrout/in/{u:02}"))?;
        return match v {
            1..=32 => Some(v as u16 - 1),
            33..=80 => Some(32 + (v - 33) as u16),
            81..=128 => Some(80 + (v - 81) as u16),
            _ => None,
        };
    }
    if token.starts_with("CARD") {
        return None;
    }
    if let Some(r) = token.strip_prefix('A') {
        return Some(32 + start(r)? - 1 + off);
    }
    if let Some(r) = token.strip_prefix('B') {
        return Some(80 + start(r)? - 1 + off);
    }
    None
}

/// A preset: header (`None` for the headerless FX-window `.efx`) and body layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub header: Option<LibraryHeader>,
    pub layout: Vec<LayoutLine>,
}

/// Load a preset into `store` at `target`. Channel presets recall `scope` (default: the
/// header's scope); a `/headamp` line goes to the target strip's own headamp, or is skipped
/// (protected) when the strip has none. Effect presets may have no header (FX window export).
pub fn load_preset(
    store: &ParamStore,
    text: &str,
    target: PresetTarget<'_>,
    scope: Option<ChannelScope>,
    origin: Origin,
) -> Result<(Preset, LoadReport), FileError> {
    target.check(store)?;
    let headerless = matches!(target, PresetTarget::Effect(_))
        && text.lines().next().is_some_and(|l| !l.starts_with('#'));
    let (header, version, body): (_, _, Vec<(usize, &str)>) = if headerless {
        let body = text
            .lines()
            .enumerate()
            .map(|(i, l)| (i + 1, l.strip_suffix('\r').unwrap_or(l)))
            .collect();
        (None, String::new(), body)
    } else {
        let (h, body) = split(text)?;
        let lh = LibraryHeader::from_header(&h)?;
        if lh.kind != target.kind() {
            return Err(FileError::WrongKind {
                expected: target.kind(),
                found: lh.kind.extension().to_string(),
            });
        }
        (Some(lh), h.version, body.collect())
    };
    let scope = scope.unwrap_or_else(|| match &header {
        Some(h) => ChannelScope::from_flags(h.flags),
        None => ChannelScope::ALL,
    });
    let s = store.schema();
    let (strip, own_headamp) = match target {
        PresetTarget::Channel(st) => (Some(st), headamp_of(store, st)),
        _ => (None, None),
    };
    let allow = |p: ParamId| {
        let Some(strip) = strip else {
            return true;
        };
        let node = s.path(s.param_node(p));
        if node.starts_with("/headamp/") {
            return own_headamp.as_deref() == Some(node) && scope.0 & ChannelScope::PREAMP != 0;
        }
        match node.strip_prefix(strip) {
            Some(rel) => ChannelScope::section(rel).is_none_or(|b| scope.0 & b != 0),
            None => true,
        }
    };
    let mut report = LoadReport::new(&version);
    let resolve = |p: &str| target.resolve(store, p, false);
    let layout = load_layout(
        store,
        body.into_iter(),
        &resolve,
        origin,
        &allow,
        &mut report,
    );
    Ok((Preset { header, layout }, report))
}

/// Write `store`'s values at `target` as a preset in `preset`'s layout. Effect flags are set to
/// the slot's current FX algorithm, as X32-Edit computes them.
pub fn save_preset(
    store: &ParamStore,
    target: PresetTarget<'_>,
    preset: &Preset,
) -> Result<String, FileError> {
    target.check(store)?;
    let mut out = String::new();
    if let Some(h) = &preset.header {
        let mut h = h.clone();
        h.kind = target.kind();
        if let PresetTarget::Effect(slot) = target {
            h.flags = store.fx_type(slot).map_or(0, |t| t.algorithm as u32);
        }
        out.push_str(&h.to_header().to_line());
        out.push('\n');
    }
    let resolve = |p: &str| target.resolve(store, p, true);
    write_layout(store, &preset.layout, &resolve, &mut out);
    Ok(out)
}

/// The layout X32-Edit 4.4.1 writes for a new preset at `target`.
pub fn default_layout(
    store: &ParamStore,
    target: PresetTarget<'_>,
) -> Result<Vec<LayoutLine>, FileError> {
    target.check(store)?;
    let s = store.schema();
    let line = |path: String, values: usize| LayoutLine::Values { path, values };
    let full = |n| s.node(n).param_count as usize;
    let mut v = Vec::new();
    match target {
        PresetTarget::Channel(strip) => {
            let pre = format!("{strip}/");
            for n in s.nodes() {
                let Some(rel) = s.path(n).strip_prefix(&pre) else {
                    continue;
                };
                let first = rel.split('/').next().unwrap_or("");
                if !["config", "delay", "preamp", "gate", "dyn", "eq", "mix"].contains(&first) {
                    continue;
                }
                // /config is written without its source field
                let k = if rel == "config" { 3 } else { full(n) };
                v.push(line(format!("/{rel}"), k));
            }
            if headamp_of(store, strip).is_some() {
                v.push(line("/headamp/000".to_string(), 2));
            }
        }
        PresetTarget::Effect(slot) => {
            v.push(line("type".to_string(), 1));
            if let Some(n) = s.lookup_node(&format!("/fx/{slot}/source")) {
                v.push(line("source".to_string(), full(n)));
            }
            v.push(line("par".to_string(), 64));
        }
        PresetTarget::Routing => {
            let under = |p: &str, root: &str| {
                p == root || p.starts_with(root) && p[root.len()..].starts_with('/')
            };
            // /outputs/rec (the recorder taps) is not part of a routing preset
            for root in [
                "/config/routing",
                "/outputs/main",
                "/outputs/aux",
                "/outputs/p16",
                "/outputs/aes",
            ] {
                for n in s.nodes().filter(|&n| under(s.path(n), root)) {
                    v.push(line(s.path(n).to_string(), full(n)));
                }
            }
            for p in ["/config/userrout/in", "/config/userrout/out"] {
                if let Some(n) = s.lookup_node(p) {
                    v.push(line(p.to_string(), full(n)));
                }
            }
        }
    }
    Ok(v)
}

/// A new preset of `store`'s values at `target` in X32-Edit's layout (`header: None` gives the
/// FX-window `.efx` export).
pub fn new_preset(
    store: &ParamStore,
    target: PresetTarget<'_>,
    header: Option<LibraryHeader>,
) -> Result<Preset, FileError> {
    Ok(Preset {
        header,
        layout: default_layout(store, target)?,
    })
}

/// Parse the address part of a body line (for callers inspecting a layout).
pub fn line_path(line: &str) -> Option<&str> {
    Tokens::new(line).next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        for l in [
            format!("{:<127}", "#4.0# 5 \"Kick\" 0 %0011111100111100 1"),
            "#2.0# 78 \"Sound Stage\" 1 5 1".to_string(),
        ] {
            let h = LibraryHeader::from_header(&Header::parse(&l).unwrap()).unwrap();
            assert_eq!(h.to_header().to_line(), l);
        }
        assert!(
            LibraryHeader::from_header(&Header::parse("#4.0# 1 \"x\" 7 0 1").unwrap()).is_err()
        );
    }

    #[test]
    fn scope_sections() {
        assert_eq!(ChannelScope::section("/eq/1"), Some(ChannelScope::EQ));
        assert_eq!(ChannelScope::section("/mix/03"), Some(ChannelScope::SENDS));
        assert_eq!(
            ChannelScope::section("/gate/filter"),
            Some(ChannelScope::GATE)
        );
        assert_eq!(ChannelScope::section("/delay"), Some(ChannelScope::CONFIG));
        assert_eq!(ChannelScope::from_flags(0b0011_1111_0001_0100).0, 0b10100);
    }

    #[test]
    fn channel_scope_limits_recall() {
        let st = ParamStore::new();
        let text = format!(
            "{:<127}\n/config \"Bass\" 1 MG\n/eq/1 PEQ 1k00 +6.00 2.0\n/gate ON\n",
            "#4.0# 1 \"Bass\" 0 %0011111100010000 1"
        );
        let (_, r) = load_preset(&st, &text, PresetTarget::Channel("/ch/03"), None, 0).unwrap();
        assert!(r.is_clean(), "{r}");
        let p = |s: &str| st.schema().lookup_param(s).unwrap();
        // flags low byte = EQ only
        assert_eq!(r.values_protected, 4);
        assert_eq!(
            st.with_str(p("/ch/03/config/name"), |s| s.is_empty()),
            Some(true)
        );
        let mut t = String::new();
        st.format_value(p("/ch/03/eq/1/g"), &mut t).unwrap();
        assert_eq!(t, "+6.00");
        // explicit full scope
        load_preset(
            &st,
            &text,
            PresetTarget::Channel("/ch/03"),
            Some(ChannelScope::ALL),
            0,
        )
        .unwrap();
        assert_eq!(
            st.with_str(p("/ch/03/config/name"), |s| s.to_string())
                .unwrap(),
            "Bass"
        );
        // wrong kind / bad target
        assert!(matches!(
            load_preset(&st, &text, PresetTarget::Routing, None, 0),
            Err(FileError::WrongKind { .. })
        ));
        assert!(matches!(
            load_preset(&st, &text, PresetTarget::Channel("/ch/99"), None, 0),
            Err(FileError::BadTarget(_))
        ));
    }
}
