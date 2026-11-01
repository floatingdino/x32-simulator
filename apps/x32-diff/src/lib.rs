//! Human-readable diff of two X32 scenes (`.scn`), in mixing terms.
//!
//! Forked from wing-simulator `apps/wing-diff` @ 957b406 (T063) and adapted to the X32 model.
//!
//! Both files are loaded through `x32-model` onto a power-on store ([`x32_model::power_on`]), so
//! the comparison is between parsed parameter values, never text: `+0.00` vs `0`, column
//! padding, line order and the console's `/-stat` surface tail (selected channel, fader bank,
//! ...) never show up. Snippets (`.snp`) and library presets (`.chn` onto Ch 01, `.efx` onto
//! FX 1, `.rou`) load the same way, on top of the power-on state.
//!
//! Every differing parameter is placed ([`describe`]) on a strip (`Ch 01 Kick`, `Bus 15 Verb`,
//! `Main LR`, `DCA 3`, `FX 1 Hall Reverb`, Outputs, Headamps, Console) and a [`Section`]
//! (preamp, gate, dyn, EQ band N, sends, fader/pan, routing, FX, ...), and its two values are
//! shown with units and, for numbers, a delta (`+1.5 dB`, `+0.50 oct`, `+20 ms`).
//!
//! Rules worth knowing:
//! - Strip labels use the B name; a rename reads `Ch 01 Kick In (was Kick)`.
//! - `/headamp/NNN` changes are filed under the channel whose input is routed from that
//!   headamp in B (`/config/routing/IN` or `PLAY`, user-in patch), else under Headamps.
//! - When an FX slot's type changes, its parameters belong to different effects, so they are
//!   collapsed into one "N parameters differ" item next to the type change. With the same type,
//!   each parameter is named from the FX type (`PreDelay`, `Decay`).
//! - `mix on` / DCA `on` is shown as `mute` (on = muted), as engineers read it.

pub mod describe;
pub mod render;

use std::collections::HashMap;
use std::path::Path;

use x32_model::{
    load_preset, load_scene, load_snippet, power_on, FileKind, FxType, LoadReport, ParamId,
    ParamStore, PresetTarget, RecallScope, SceneHeader, Schema, ORIGIN_LOCAL,
};

pub use render::{render_json, render_text};

/// A report section (`--only` keyword in brackets).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Scene header: name, notes, safes (`scene`).
    Scene,
    /// Strip name, icon, colour (`config`).
    Config,
    /// FX type and parameters (`fx`).
    Fx,
    /// Trim, polarity, low cut, delay, headamp gain and phantom (`preamp`).
    Preamp,
    /// Gate and its key filter (`gate`).
    Gate,
    /// Compressor/expander and its key filter (`dyn`).
    Dyn,
    /// Insert (`insert`).
    Insert,
    /// EQ on and bands (`eq`).
    Eq,
    /// Mute, fader, pan, mono level (`fader`).
    Fader,
    /// Bus/matrix sends (`sends`).
    Sends,
    /// Input source, LR/mono assign, FX source, outputs, console routing and patching
    /// (`routing`).
    Routing,
    /// DCA and mute group membership (`groups`).
    Groups,
    /// Automix group and weight (`automix`).
    Automix,
    /// Other console configuration: links, solo, talkback, oscillator, user controls (`console`).
    Console,
}

impl Section {
    pub const ALL: [Section; 14] = [
        Section::Scene,
        Section::Config,
        Section::Fx,
        Section::Preamp,
        Section::Gate,
        Section::Dyn,
        Section::Insert,
        Section::Eq,
        Section::Fader,
        Section::Sends,
        Section::Routing,
        Section::Groups,
        Section::Automix,
        Section::Console,
    ];

    /// `--only` / JSON keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Section::Scene => "scene",
            Section::Config => "config",
            Section::Preamp => "preamp",
            Section::Gate => "gate",
            Section::Dyn => "dyn",
            Section::Insert => "insert",
            Section::Eq => "eq",
            Section::Fader => "fader",
            Section::Sends => "sends",
            Section::Routing => "routing",
            Section::Groups => "groups",
            Section::Automix => "automix",
            Section::Fx => "fx",
            Section::Console => "console",
        }
    }

    /// Keyword or alias (case-insensitive).
    pub fn parse(s: &str) -> Option<Section> {
        let s = s.trim().to_ascii_lowercase();
        let alias = match s.as_str() {
            "name" | "names" => Some(Section::Config),
            "headamp" | "trim" => Some(Section::Preamp),
            "comp" | "dynamics" => Some(Section::Dyn),
            "mix" | "pan" | "mute" | "faders" => Some(Section::Fader),
            "send" => Some(Section::Sends),
            "output" | "outputs" | "patch" => Some(Section::Routing),
            "dca" | "group" => Some(Section::Groups),
            "effects" => Some(Section::Fx),
            _ => None,
        };
        alias.or_else(|| Section::ALL.into_iter().find(|x| x.keyword() == s))
    }

    /// Parse a comma-separated list.
    pub fn parse_list(s: &str) -> Result<Vec<Section>, String> {
        s.split(',')
            .filter(|t| !t.trim().is_empty())
            .map(|t| {
                Section::parse(t).ok_or_else(|| {
                    let all: Vec<_> = Section::ALL.iter().map(|x| x.keyword()).collect();
                    format!("unknown section '{}' (one of {})", t.trim(), all.join(", "))
                })
            })
            .collect()
    }
}

/// Diff options.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Report only these sections (empty: all).
    pub only: Vec<Section>,
    /// Glob patterns over OSC parameter paths to leave out (`*` any text, `?` one character;
    /// a pattern without a leading `/` matches anywhere in the path).
    pub ignore: Vec<String>,
}

impl Options {
    fn ignored(&self, path: &str) -> bool {
        self.ignore.iter().any(|g| glob_match(g, path))
    }
}

/// `*`/`?` glob over the whole text; a pattern not starting with `/` or `*` may match anywhere.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    fn m(p: &[u8], t: &[u8]) -> bool {
        // iterative matcher with single-star backtracking
        let (mut pi, mut ti) = (0, 0);
        let (mut star, mut mark) = (None, 0);
        while ti < t.len() {
            if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && p[pi] == b'*' {
                star = Some(pi);
                mark = ti;
                pi += 1;
            } else if let Some(s) = star {
                pi = s + 1;
                mark += 1;
                ti = mark;
            } else {
                return false;
            }
        }
        p[pi..].iter().all(|&c| c == b'*')
    }
    if pattern.starts_with('/') || pattern.starts_with('*') {
        m(pattern.as_bytes(), text.as_bytes())
    } else {
        m(format!("*{pattern}*").as_bytes(), text.as_bytes())
    }
}

/// A loaded file.
pub struct Loaded {
    /// File name as given.
    pub name: String,
    pub kind: FileKind,
    pub store: ParamStore,
    /// Scene header (scenes only).
    pub header: Option<SceneHeader>,
    pub report: LoadReport,
}

fn kind_word(k: FileKind) -> &'static str {
    match k {
        FileKind::Scene => "scene",
        FileKind::Snippet => "snippet",
        FileKind::Channel => "channel preset (on Ch 01)",
        FileKind::Effect => "effect preset (on FX 1)",
        FileKind::Routing => "routing preset",
        FileKind::Show => "show",
        FileKind::Bank => "bank",
    }
}

/// Load X32 file text (`name` is used for messages and the extension fallback).
pub fn load_text(name: &str, text: &str) -> Result<Loaded, String> {
    let ext = Path::new(name).extension().and_then(|e| e.to_str());
    let kind = FileKind::sniff(text)
        .or_else(|| ext.and_then(FileKind::from_extension))
        .ok_or_else(|| format!("{name}: not an X32 scene, snippet or preset"))?;
    let store = power_on();
    let full = RecallScope::full();
    let err = |e: x32_model::FileError| format!("{name}: {e}");
    let (header, report) = match kind {
        FileKind::Scene => {
            let (s, r) = load_scene(&store, text, &full, ORIGIN_LOCAL).map_err(err)?;
            (Some(s.header), r)
        }
        FileKind::Snippet => (
            None,
            load_snippet(&store, text, &full, ORIGIN_LOCAL)
                .map_err(err)?
                .1,
        ),
        FileKind::Channel | FileKind::Effect | FileKind::Routing => {
            let target = match kind {
                FileKind::Channel => PresetTarget::Channel("/ch/01"),
                FileKind::Effect => PresetTarget::Effect(1),
                _ => PresetTarget::Routing,
            };
            (
                None,
                load_preset(&store, text, target, None, ORIGIN_LOCAL)
                    .map_err(err)?
                    .1,
            )
        }
        FileKind::Show | FileKind::Bank => {
            return Err(format!(
                "{name}: {} files are not supported",
                kind_word(kind)
            ))
        }
    };
    Ok(Loaded {
        name: name.to_string(),
        kind,
        store,
        header,
        report,
    })
}

/// Load a file from disk.
pub fn load_file(path: &str) -> Result<Loaded, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    load_text(path, &String::from_utf8_lossy(&bytes))
}

/// A numeric change.
#[derive(Clone, Debug, PartialEq)]
pub struct Delta {
    /// `b - a` in `unit` (`oct` for frequencies).
    pub value: f64,
    pub unit: &'static str,
    /// `+1.5 dB`
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// One parameter changed.
    Changed,
    /// `count` FX parameters differ because the slot's FX type changed.
    FxParams,
}

/// One reported change.
#[derive(Clone, Debug)]
pub struct Item {
    /// OSC parameter path (`/ch/01/eq/2/g`), or the node for [`ItemKind::FxParams`].
    pub path: String,
    pub section: Section,
    /// Sub-group within the section (`EQ band 2`, `Send Bus 15 (Verb)`), may be empty.
    pub group: String,
    /// Parameter label (`gain`, `fader`, `PreDelay`).
    pub param: String,
    /// Display values with units.
    pub a: String,
    pub b: String,
    /// `.scn` tokens.
    pub a_token: String,
    pub b_token: String,
    pub delta: Option<Delta>,
    pub kind: ItemKind,
    pub count: usize,
}

impl Item {
    /// `EQ band 2 gain`
    pub fn title(&self) -> String {
        if self.group.is_empty() {
            self.param.clone()
        } else if self.param.is_empty() {
            self.group.clone()
        } else {
            format!("{} {}", self.group, self.param)
        }
    }
}

/// All changes on one strip (or console area).
#[derive(Clone, Debug)]
pub struct Strip {
    /// `ch/01`, `bus/15`, `main/st`, `dca/3`, `fx/1`, `outputs`, `headamps`, `console`, `scene`.
    pub key: String,
    /// `Ch 01 Kick`
    pub label: String,
    pub items: Vec<Item>,
}

/// About one input file.
#[derive(Clone, Debug)]
pub struct FileInfo {
    pub file: String,
    pub kind: String,
    /// Scene name from the header (scenes only).
    pub scene: Option<String>,
    /// Lines that were not understood or rejected while loading.
    pub unknown_lines: usize,
    pub rejected_lines: usize,
}

/// The diff.
#[derive(Clone, Debug)]
pub struct Report {
    pub a: FileInfo,
    pub b: FileInfo,
    pub strips: Vec<Strip>,
    /// Differing parameters left out by `--ignore`.
    pub ignored: usize,
    /// Differing parameters outside `--only`.
    pub filtered: usize,
}

impl Report {
    /// Number of reported items.
    pub fn changes(&self) -> usize {
        self.strips.iter().map(|s| s.items.len()).sum()
    }

    /// Whether the files differ in the reported scope (the exit code).
    pub fn differs(&self) -> bool {
        self.changes() > 0
    }

    pub fn strip(&self, key: &str) -> Option<&Strip> {
        self.strips.iter().find(|s| s.key == key)
    }
}

fn info(l: &Loaded) -> FileInfo {
    FileInfo {
        file: l.name.clone(),
        kind: kind_word(l.kind).to_string(),
        scene: l.header.as_ref().map(|h| h.name.clone()),
        unknown_lines: l.report.unknown.len(),
        rejected_lines: l.report.rejected.len(),
    }
}

/// Load and diff two files.
pub fn diff_files(a: &str, b: &str, opts: &Options) -> Result<Report, String> {
    Ok(diff(&load_file(a)?, &load_file(b)?, opts))
}

/// Diff two texts (tests, tools).
pub fn diff_texts(a: (&str, &str), b: (&str, &str), opts: &Options) -> Result<Report, String> {
    Ok(diff(&load_text(a.0, a.1)?, &load_text(b.0, b.1)?, opts))
}

fn str_of(l: &Loaded, p: ParamId) -> Option<String> {
    l.store.with_str(p, str::to_string)
}

fn fx_token(t: Option<&FxType>) -> &str {
    t.map_or("", |t| t.token)
}

struct Builder<'o> {
    opts: &'o Options,
    strips: Vec<Strip>,
    index: HashMap<String, usize>,
    ignored: usize,
    filtered: usize,
}

impl Builder<'_> {
    /// Whether an item for `path` in `section` is reported (counts what is dropped).
    fn admit(&mut self, path: &str, section: Section) -> bool {
        if self.opts.ignored(path) {
            self.ignored += 1;
            return false;
        }
        if !self.opts.only.is_empty() && !self.opts.only.contains(&section) {
            self.filtered += 1;
            return false;
        }
        true
    }

    fn strip(&mut self, key: &str, label: impl FnOnce() -> String) -> &mut Strip {
        let i = match self.index.get(key) {
            Some(&i) => i,
            None => {
                self.strips.push(Strip {
                    key: key.to_string(),
                    label: label(),
                    items: Vec::new(),
                });
                self.index.insert(key.to_string(), self.strips.len() - 1);
                self.strips.len() - 1
            }
        };
        &mut self.strips[i]
    }
}

/// Diff two loaded files.
pub fn diff(a: &Loaded, b: &Loaded, opts: &Options) -> Report {
    let s = Schema::get();
    let ctx = describe::Ctx::new(a, b);
    let mut out = Builder {
        opts,
        strips: Vec::new(),
        index: HashMap::new(),
        ignored: 0,
        filtered: 0,
    };

    // scene header
    if let (Some(ha), Some(hb)) = (&a.header, &b.header) {
        let fields = [
            ("name", &ha.name, &hb.name),
            ("notes", &ha.notes, &hb.notes),
        ];
        let safes = (ha.safes.to_string(), hb.safes.to_string());
        let mut rows: Vec<(&str, String, String)> = fields
            .iter()
            .filter(|(_, x, y)| x != y)
            .map(|(n, x, y)| (*n, format!("\"{x}\""), format!("\"{y}\"")))
            .collect();
        if safes.0 != safes.1 {
            rows.push(("safes", safes.0, safes.1));
        }
        for (n, x, y) in rows {
            let path = format!("/-show/scene/{n}");
            if out.admit(&path, Section::Scene) {
                out.strip("scene", || "Scene".into()).items.push(Item {
                    path,
                    section: Section::Scene,
                    group: String::new(),
                    param: n.to_string(),
                    a_token: x.clone(),
                    b_token: y.clone(),
                    a: x,
                    b: y,
                    delta: None,
                    kind: ItemKind::Changed,
                    count: 1,
                });
            }
        }
    }

    let fx_changed: Vec<bool> = (1..=8)
        .map(|slot| fx_token(a.store.fx_type(slot)) != fx_token(b.store.fx_type(slot)))
        .collect();
    let mut collapsed: HashMap<usize, usize> = HashMap::new();
    let mut path = String::new();

    for n in s.nodes().filter(|&n| s.in_scene(n)) {
        for p in s.params_of(n) {
            let differs = match (str_of(a, p), str_of(b, p)) {
                (Some(x), Some(y)) => x != y,
                _ => a.store.get_raw(p) != b.store.get_raw(p),
            };
            if !differs {
                continue;
            }
            path.clear();
            let _ = s.write_param_path(p, &mut path);
            let place = ctx.place(&path, p);
            if !out.admit(&path, place.section) {
                continue;
            }
            let slot = s.param(p).fx_slot as usize;
            let label = || ctx.strip_label(&place.strip);
            if slot != 0 && fx_changed[slot - 1] {
                // parameters of different FX types: one collapsed item per slot
                let st_key = place.strip.clone();
                out.strip(&st_key, label);
                let si = out.index[&st_key];
                let items = &mut out.strips[si].items;
                match collapsed.get(&slot) {
                    Some(&ii) => items[ii].count += 1,
                    None => {
                        items.push(Item {
                            path: s.path(n).to_string(),
                            section: Section::Fx,
                            group: String::new(),
                            param: "parameters".into(),
                            a: String::new(),
                            b: String::new(),
                            a_token: String::new(),
                            b_token: String::new(),
                            delta: None,
                            kind: ItemKind::FxParams,
                            count: 1,
                        });
                        collapsed.insert(slot, items.len() - 1);
                    }
                }
                continue;
            }
            let va = ctx.value(a, p, &path);
            let vb = ctx.value(b, p, &path);
            let delta = describe::delta(a, b, p, &path);
            let item = Item {
                path: path.clone(),
                section: place.section,
                group: place.group,
                param: place.param,
                a: va.display,
                b: vb.display,
                a_token: va.token,
                b_token: vb.token,
                delta,
                kind: ItemKind::Changed,
                count: 1,
            };
            out.strip(&place.strip, label).items.push(item);
        }
    }

    let mut strips = out.strips;
    for st in &mut strips {
        st.items.sort_by_key(|i| i.section); // stable: tree order within a section
    }
    strips.sort_by_key(|st| describe::strip_rank(&st.key));
    Report {
        a: info(a),
        b: info(b),
        strips,
        ignored: out.ignored,
        filtered: out.filtered,
    }
}
