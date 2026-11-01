//! A/B scene compare (X052): two mix versions held side by side and switched instantly while
//! playback runs, each savable as a console-compatible `.scn`. Same idea as wing-simulator
//! wing-sim `ab.rs` (T062), rebuilt on the X32 model.
//!
//! * Each slot (A, B) keeps its own complete parameter store (power-on state + the scene) plus
//!   the [`Scene`] it was loaded from (header, the console's `/-stat` tail and any unknown lines,
//!   kept in place by the X011 writer).
//! * The live store follows the **active** slot. Switching (`ab a|b|toggle`) first captures the
//!   live state into the slot being left (so edits made from X32-Edit, MIDI or show recalls
//!   while on A stay in A), then sets every scene parameter of the target that differs from the
//!   live value, through the store: only real changes are queued, the engine's parameter
//!   pipeline delivers them within two blocks with block-ramped fader/send gains (X03A), and
//!   OSC clients see the new values (origin [`ORIGIN_LOCAL`]). Values are copied as raw steps,
//!   never re-parsed from text, so toggling back and forth is exact.
//! * Safes (`ab safes on`, default): a switch honours the target scene's header safes, the
//!   console's "Safe Main Levels" and the per-strip safes (as a scene recall does); protected
//!   parameters are left live and are not captured into the slot either, so each slot keeps its
//!   own values for them. `ab safes off` switches everything.
//! * `ab save a|b <path>` writes the slot with the X32-Edit scene writer: a file loaded and
//!   saved without edits is byte-identical; only scene nodes plus the file's own extra lines are
//!   written, never simulator-only state (virtual soundcheck lives in the routing table, not in
//!   the store; `/-prefs`, `/-show` and `/-libs` are not scene nodes).
//! * `ab diff` is the x32-diff report (A -> B) as JSON `{"differs","changes","text"}`.
//!
//! Control commands (`ab <op>`, see [`AbCommand::parse`]):
//!
//! ```text
//! ab | ab status            -> JSON AbReport
//! ab load a|b <path.scn>    -> load a file into the slot (the live mix too if it is active)
//! ab capture a|b [name]     -> the live mix becomes the slot (which becomes active)
//! ab a | ab b | ab toggle   -> switch the live mix
//! ab off                    -> leave A/B (live mix unchanged, slots kept)
//! ab save a|b <path.scn>    -> write the slot as a console scene (absolute path)
//! ab diff [sections]        -> x32-diff A -> B (`--only` section keywords, comma list)
//! ab safes on|off           -> honour scene/strip safes when switching
//! ```
//!
//! Runs on the daemon's main thread (control socket); nothing here touches the audio threads.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use x32_model::scene::save_scene;
use x32_model::show::StripSafes;
use x32_model::{
    load_scene, power_on, Origin, ParamId, ParamStore, RecallScope, Scene, SceneHeader,
    ORIGIN_LOCAL, SCENE_EXT,
};

/// Slot index: 0 = A, 1 = B.
pub type Side = usize;

fn side_name(s: Side) -> &'static str {
    if s == 0 {
        "A"
    } else {
        "B"
    }
}

fn parse_side(t: &str) -> Result<Side, String> {
    match t {
        "a" | "A" => Ok(0),
        "b" | "B" => Ok(1),
        _ => Err(format!("expected a or b, not {t:?}")),
    }
}

/// A parsed `ab` control command.
#[derive(Debug, Clone, PartialEq)]
pub enum AbCommand {
    Status,
    Load(Side, PathBuf),
    Capture(Side, Option<String>),
    Select(Side),
    Toggle,
    Off,
    Save(Side, PathBuf),
    /// Section keywords for `--only` (empty: all).
    Diff(String),
    Safes(bool),
}

impl AbCommand {
    /// Parse the argument of `ab` (`load a /x/y.scn`, `toggle`, ...).
    pub fn parse(arg: &str) -> Result<Self, String> {
        let arg = arg.trim();
        let (op, rest) = match arg.split_once(char::is_whitespace) {
            Some((o, r)) => (o, r.trim()),
            None => (arg, ""),
        };
        let side_and = |what: &str| -> Result<(Side, &str), String> {
            let (s, r) = match rest.split_once(char::is_whitespace) {
                Some((s, r)) => (s, r.trim()),
                None => (rest, ""),
            };
            if s.is_empty() {
                return Err(format!("ab {what} needs a or b"));
            }
            Ok((parse_side(s)?, r))
        };
        let path = |what: &str, r: &str| -> Result<PathBuf, String> {
            if r.is_empty() {
                Err(format!("ab {what} needs a file path"))
            } else {
                Ok(PathBuf::from(r))
            }
        };
        let none = |c: AbCommand| {
            if rest.is_empty() {
                Ok(c)
            } else {
                Err(format!("ab {op} takes no argument"))
            }
        };
        match op {
            "" | "status" => none(AbCommand::Status),
            "a" | "A" => none(AbCommand::Select(0)),
            "b" | "B" => none(AbCommand::Select(1)),
            "toggle" => none(AbCommand::Toggle),
            "off" => none(AbCommand::Off),
            "load" => {
                let (s, r) = side_and(op)?;
                Ok(AbCommand::Load(s, path(op, r)?))
            }
            "save" => {
                let (s, r) = side_and(op)?;
                Ok(AbCommand::Save(s, path(op, r)?))
            }
            "capture" => {
                let (s, r) = side_and(op)?;
                Ok(AbCommand::Capture(
                    s,
                    (!r.is_empty()).then(|| r.to_string()),
                ))
            }
            "diff" => Ok(AbCommand::Diff(rest.to_string())),
            "safes" => match rest {
                "on" => Ok(AbCommand::Safes(true)),
                "off" => Ok(AbCommand::Safes(false)),
                r => Err(format!("ab safes takes on or off, not {r:?}")),
            },
            o => Err(format!(
                "unknown ab operation {o:?} (status, load, capture, a, b, toggle, off, save, \
                 diff, safes)"
            )),
        }
    }
}

/// One slot (`status.json` `ab.a` / `ab.b`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SlotReport {
    /// Scene name (header).
    pub name: String,
    /// File the slot was loaded from or last saved to (`None`: captured, never saved).
    pub path: Option<String>,
    /// `file` (loaded) or `live` (captured).
    pub source: String,
    /// Lines of the loaded file the model did not recognise (kept verbatim on save).
    pub unknown_lines: usize,
}

/// A/B state (`status.json` `ab`, X052).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AbReport {
    /// `A`, `B` or `None` (A/B not engaged: the live mix belongs to no slot).
    pub active: Option<String>,
    /// Switches honour scene header safes, Safe Main Levels and strip safes.
    pub safes: bool,
    pub a: Option<SlotReport>,
    pub b: Option<SlotReport>,
}

struct Slot {
    /// The slot's complete console state (no hooks, no consumer).
    store: ParamStore,
    /// Header and extra lines for saving.
    scene: Scene,
    path: Option<PathBuf>,
    captured: bool,
    unknown: usize,
}

impl Slot {
    fn report(&self) -> SlotReport {
        SlotReport {
            name: self.scene.header.name.clone(),
            path: self.path.as_ref().map(|p| p.display().to_string()),
            source: if self.captured { "live" } else { "file" }.into(),
            unknown_lines: self.unknown,
        }
    }

    fn text(&self) -> String {
        save_scene(&self.store, &self.scene)
    }
}

/// Copy the scene parameters `allow` accepts from `src` to `dst` as raw steps / strings (tree
/// order, so an FX type is set before its parameters). Returns the number of changed values.
pub fn copy_scene_params(
    src: &ParamStore,
    dst: &ParamStore,
    allow: &dyn Fn(ParamId) -> bool,
    origin: Origin,
) -> usize {
    let s = src.schema();
    let mut changed = 0;
    for n in s.nodes().filter(|&n| s.in_scene(n)) {
        for p in s.params_of(n) {
            if !allow(p) {
                continue;
            }
            let r = match src.with_str(p, str::to_string) {
                Some(t) => dst.set_str(p, &t, origin),
                // unused FX parameters (Inactive/NotParam) are skipped
                None => dst.set_raw(p, src.get_raw(p), origin),
            };
            changed += usize::from(r.unwrap_or(false));
        }
    }
    changed
}

/// The A/B compare (owned by the daemon; executes `ab` commands).
pub struct AbCompare {
    live: Arc<ParamStore>,
    slots: [Option<Slot>; 2],
    active: Option<Side>,
    safes: bool,
}

impl AbCompare {
    pub fn new(live: Arc<ParamStore>) -> Self {
        AbCompare {
            live,
            slots: [None, None],
            active: None,
            safes: true,
        }
    }

    pub fn report(&self) -> AbReport {
        AbReport {
            active: self.active.map(|s| side_name(s).to_string()),
            safes: self.safes,
            a: self.slots[0].as_ref().map(Slot::report),
            b: self.slots[1].as_ref().map(Slot::report),
        }
    }

    /// Execute one command; `strips` are the show library's per-strip safes.
    pub fn execute(&mut self, cmd: &AbCommand, strips: StripSafes) -> Result<String, String> {
        match cmd {
            AbCommand::Status => serde_json::to_string(&self.report()).map_err(|e| e.to_string()),
            AbCommand::Load(s, p) => self.load(*s, p, strips),
            AbCommand::Capture(s, name) => Ok(self.capture(*s, name.as_deref(), strips)),
            AbCommand::Select(s) => self.select(*s, strips),
            AbCommand::Toggle => {
                let to = match self.active {
                    Some(s) => 1 - s,
                    None if self.slots[0].is_some() => 0,
                    None => 1,
                };
                self.select(to, strips)
            }
            AbCommand::Off => {
                self.sync(strips);
                self.active = None;
                Ok("A/B off (live mix unchanged)".into())
            }
            AbCommand::Save(s, p) => self.save(*s, p, strips).map(|p| p.display().to_string()),
            AbCommand::Diff(only) => self.diff(only, strips),
            AbCommand::Safes(on) => {
                self.safes = *on;
                Ok(format!("A/B safes {}", if *on { "on" } else { "off" }))
            }
        }
    }

    /// The recall scope of slot `s` (header safes when safes are on).
    fn with_scope<R>(&self, s: Side, strips: StripSafes, f: impl FnOnce(&RecallScope) -> R) -> R {
        if !self.safes {
            return f(&RecallScope::full());
        }
        let header = self.slots[s]
            .as_ref()
            .map_or(Default::default(), |sl| sl.scene.header.safes);
        let guard = strips.guard(&self.live);
        let mut scope = RecallScope::from_safes(header).with_store_prefs(&self.live);
        if strips.0 != 0 {
            scope.allow = Some(&guard);
        }
        f(&scope)
    }

    /// Capture the live mix into the active slot (edits made while on it). Returns the number
    /// of values that changed in the slot.
    fn sync(&mut self, strips: StripSafes) -> usize {
        let Some(s) = self.active else { return 0 };
        let Some(slot) = self.slots[s].as_ref() else {
            return 0;
        };
        self.with_scope(s, strips, |scope| {
            let allow = |p| scope.allows(&self.live, p);
            copy_scene_params(&self.live, &slot.store, &allow, ORIGIN_LOCAL)
        })
    }

    /// Set the live mix to slot `s` (within its scope).
    fn recall(&self, s: Side, strips: StripSafes) -> usize {
        let Some(slot) = self.slots[s].as_ref() else {
            return 0;
        };
        self.with_scope(s, strips, |scope| {
            let allow = |p| scope.allows(&self.live, p);
            copy_scene_params(&slot.store, &self.live, &allow, ORIGIN_LOCAL)
        })
    }

    fn select(&mut self, s: Side, strips: StripSafes) -> Result<String, String> {
        let name = side_name(s);
        if self.slots[s].is_none() {
            return Err(format!(
                "slot {name} is empty (ab load {} <file> or ab capture {})",
                name.to_lowercase(),
                name.to_lowercase()
            ));
        }
        if self.active == Some(s) {
            return Ok(format!("already on {name}"));
        }
        let kept = self.sync(strips);
        let n = self.recall(s, strips);
        let from = self.active.map(side_name);
        self.active = Some(s);
        let scene = &self.slots[s].as_ref().expect("checked").scene.header.name;
        Ok(match from {
            Some(f) => format!("{name} \"{scene}\": {n} values changed ({kept} edits kept in {f})"),
            None => format!("{name} \"{scene}\": {n} values changed"),
        })
    }

    fn load(&mut self, s: Side, path: &Path, strips: StripSafes) -> Result<String, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let store = power_on();
        let (scene, report) = load_scene(&store, &text, &RecallScope::full(), ORIGIN_LOCAL)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !report.rejected.is_empty() {
            return Err(format!("{}: {report}", path.display()));
        }
        let name = side_name(s);
        let msg = format!(
            "{name} <- {} (scene \"{}\"{})",
            path.display(),
            scene.header.name,
            if report.unknown.is_empty() {
                String::new()
            } else {
                format!(", {} unknown lines kept", report.unknown.len())
            }
        );
        if self.active.is_some() && self.active != Some(s) {
            // keep the edits of the other (active) slot current before anything else
            self.sync(strips);
        }
        self.slots[s] = Some(Slot {
            store,
            scene,
            path: Some(path.to_path_buf()),
            captured: false,
            unknown: report.unknown.len(),
        });
        if self.active == Some(s) {
            let n = self.recall(s, strips);
            return Ok(format!("{msg}; live mix: {n} values changed"));
        }
        Ok(msg)
    }

    fn capture(&mut self, s: Side, name: Option<&str>, strips: StripSafes) -> String {
        if self.active.is_some_and(|a| a != s) {
            self.sync(strips);
        }
        let side = side_name(s);
        let slot = self.slots[s].get_or_insert_with(|| Slot {
            store: power_on(),
            scene: Scene {
                header: SceneHeader::new(&format!("Mix {side}"), ""),
                extras: Vec::new(),
            },
            path: None,
            captured: true,
            unknown: 0,
        });
        if let Some(n) = name {
            slot.scene.header.name = n.replace('"', "");
        }
        slot.captured = true;
        let n = copy_scene_params(&self.live, &slot.store, &|_| true, ORIGIN_LOCAL);
        self.active = Some(s);
        format!(
            "{side} \"{}\" <- live mix ({n} values changed); now on {side}",
            slot.scene.header.name
        )
    }

    fn save(&mut self, s: Side, path: &Path, strips: StripSafes) -> Result<PathBuf, String> {
        if !path.is_absolute() {
            return Err(format!("{}: use an absolute path", path.display()));
        }
        let mut path = path.to_path_buf();
        if path.extension().is_none() {
            path.set_extension(SCENE_EXT);
        }
        if self.slots[s].is_none() {
            return Err(format!("slot {} is empty", side_name(s)));
        }
        if self.active == Some(s) {
            self.sync(strips);
        }
        let slot = self.slots[s].as_mut().expect("checked");
        crate::persist::atomic_write(&path, slot.text().as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        slot.path = Some(path.clone());
        Ok(path)
    }

    fn diff(&mut self, only: &str, strips: StripSafes) -> Result<String, String> {
        if self.slots.iter().any(Option::is_none) {
            return Err("A/B diff needs both slots".into());
        }
        self.sync(strips);
        let opts = x32_diff::Options {
            only: if only.trim().is_empty() {
                Vec::new()
            } else {
                x32_diff::Section::parse_list(only)?
            },
            ignore: Vec::new(),
        };
        let label = |s: Side| {
            let sl = self.slots[s].as_ref().expect("checked");
            let file = sl.path.as_ref().and_then(|p| p.file_name());
            match file {
                Some(f) => format!("{} {}", side_name(s), f.to_string_lossy()),
                None => format!("{} (captured)", side_name(s)),
            }
        };
        let (ta, tb) = (
            self.slots[0].as_ref().expect("checked").text(),
            self.slots[1].as_ref().expect("checked").text(),
        );
        let r = x32_diff::diff_texts((&label(0), &ta), (&label(1), &tb), &opts)?;
        Ok(serde_json::json!({
            "differs": r.differs(),
            "changes": r.changes(),
            "text": x32_diff::render_text(&r),
        })
        .to_string())
    }

    /// Text of slot `s` as it would be saved (tests).
    #[cfg(test)]
    fn slot_text(&mut self, s: Side, strips: StripSafes) -> Option<String> {
        if self.active == Some(s) {
            self.sync(strips);
        }
        self.slots[s].as_ref().map(Slot::text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use x32_engine::graph::Port;
    use x32_engine::strip::tap;
    use x32_engine::{Console, ConsoleConfig, EngineConfig};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
    }

    /// Own temp dir (never the user's state dir).
    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32sim-x052-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn param(st: &ParamStore, path: &str) -> ParamId {
        st.schema().lookup_param(path).unwrap()
    }

    fn fader(st: &ParamStore, path: &str) -> String {
        let mut t = String::new();
        st.format_value(param(st, path), &mut t).unwrap();
        t.trim().to_string()
    }

    /// Scene parameters that differ between two stores.
    fn differing(a: &ParamStore, b: &ParamStore) -> Vec<String> {
        let s = a.schema();
        let mut out = Vec::new();
        for n in s.nodes().filter(|&n| s.in_scene(n)) {
            for p in s.params_of(n) {
                let same = match a.with_str(p, str::to_string) {
                    Some(t) => b.with_str(p, |u| u == t).unwrap_or(false),
                    None => a.get_raw(p) == b.get_raw(p),
                };
                if !same {
                    let mut path = String::new();
                    s.write_param_path(p, &mut path).unwrap();
                    out.push(path);
                }
            }
        }
        out
    }

    /// A = the gig scene, B = the refined mix (Rivers family).
    fn rivers_ab() -> (Arc<ParamStore>, AbCompare) {
        let live = Arc::new(power_on());
        let mut ab = AbCompare::new(live.clone());
        let none = StripSafes::default();
        ab.execute(&AbCommand::Load(0, fixture("rivers-reaper.scn")), none)
            .unwrap();
        ab.execute(&AbCommand::Load(1, fixture("riversxsam.scn")), none)
            .unwrap();
        (live, ab)
    }

    const KICK: &str = "/ch/01/mix/fader";

    #[test]
    fn parse_ab_commands() {
        use AbCommand::*;
        let p = AbCommand::parse;
        assert_eq!(p(""), Ok(Status));
        assert_eq!(p("status"), Ok(Status));
        assert_eq!(p("a"), Ok(Select(0)));
        assert_eq!(p("B"), Ok(Select(1)));
        assert_eq!(p("toggle"), Ok(Toggle));
        assert_eq!(p("off"), Ok(Off));
        assert_eq!(p("load a /x/a b.scn"), Ok(Load(0, "/x/a b.scn".into())));
        assert_eq!(p("save b /y.scn"), Ok(Save(1, "/y.scn".into())));
        assert_eq!(p("capture b"), Ok(Capture(1, None)));
        assert_eq!(
            p("capture a Gig mix"),
            Ok(Capture(0, Some("Gig mix".into())))
        );
        assert_eq!(p("diff"), Ok(Diff(String::new())));
        assert_eq!(p("diff eq,dyn"), Ok(Diff("eq,dyn".into())));
        assert_eq!(p("safes off"), Ok(Safes(false)));
        assert!(p("safes").is_err());
        assert!(p("load").is_err());
        assert!(p("load a").is_err());
        assert!(p("load x /a.scn").is_err());
        assert!(p("toggle now").is_err());
        assert!(p("swap").is_err());
    }

    /// Toggling sets the whole live mix to each slot exactly, changing only what differs.
    #[test]
    fn toggle_recalls_each_rivers_mix_exactly() {
        let (live, mut ab) = rivers_ab();
        let none = StripSafes::default();
        assert_eq!(ab.report().active, None);
        // the power-on "Safe Main Levels" would keep the main faders live (see the safes test)
        ab.execute(&AbCommand::Safes(false), none).unwrap();
        assert!(ab
            .execute(&AbCommand::Select(0), none)
            .unwrap()
            .starts_with("A \"Rivers\""));
        let d = differing(&live, &ab.slots[0].as_ref().unwrap().store);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(fader(&live, KICK), "+1.9");
        let ab_diff = differing(
            &ab.slots[0].as_ref().unwrap().store,
            &ab.slots[1].as_ref().unwrap().store,
        );
        assert!(ab_diff.len() > 20, "{ab_diff:?}");
        let r = ab.execute(&AbCommand::Toggle, none).unwrap();
        // only differing values are set (an FX type switch loads that type's defaults first,
        // so a parameter equal to its new default needs no set of its own)
        let n: usize = r
            .strip_prefix("B \"riversxsam\": ")
            .and_then(|t| t.split(' ').next())
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(|| panic!("{r}"));
        assert!(
            n <= ab_diff.len() && n + 10 >= ab_diff.len(),
            "{r} {ab_diff:?}"
        );
        assert!(differing(&live, &ab.slots[1].as_ref().unwrap().store).is_empty());
        assert_eq!(fader(&live, KICK), "0.0");
        assert_eq!(ab.report().active.as_deref(), Some("B"));
        ab.execute(&AbCommand::Toggle, none).unwrap();
        assert_eq!(fader(&live, KICK), "+1.9");
        assert!(ab
            .execute(&AbCommand::Select(0), none)
            .unwrap()
            .starts_with("already on A"));
        // no edits: both slots still save exactly as their files
        for (s, f) in [(0, "rivers-reaper.scn"), (1, "riversxsam.scn")] {
            assert_eq!(
                ab.slot_text(s, none).unwrap(),
                std::fs::read_to_string(fixture(f)).unwrap(),
                "{f}"
            );
        }
    }

    /// Edits made while on a slot stay in that slot (from any client: these go through the
    /// store like an OSC set from X32-Edit).
    #[test]
    fn edits_stick_per_slot() {
        let (live, mut ab) = rivers_ab();
        let none = StripSafes::default();
        ab.execute(&AbCommand::Select(0), none).unwrap();
        let name = param(&live, "/ch/02/config/name");
        live.set_token(param(&live, KICK), "-5.0", 7).unwrap();
        live.set_str(name, "Snare A", 7).unwrap();
        let r = ab.execute(&AbCommand::Toggle, none).unwrap();
        assert!(r.ends_with("(2 edits kept in A)"), "{r}");
        assert_eq!(fader(&live, KICK), "0.0");
        live.set_token(param(&live, KICK), "-10.0", 7).unwrap();
        ab.execute(&AbCommand::Toggle, none).unwrap();
        assert_eq!(fader(&live, KICK), "-5.0");
        assert_eq!(live.with_str(name, str::to_string).unwrap(), "Snare A");
        ab.execute(&AbCommand::Toggle, none).unwrap();
        assert_eq!(fader(&live, KICK), "-10.0");
        assert_eq!(live.with_str(name, str::to_string).unwrap(), "Sn T");
        // A/B off keeps the live mix; edits after that belong to no slot
        ab.execute(&AbCommand::Off, none).unwrap();
        live.set_token(param(&live, KICK), "-20.0", 7).unwrap();
        ab.execute(&AbCommand::Select(0), none).unwrap();
        assert_eq!(fader(&live, KICK), "-5.0");
        ab.execute(&AbCommand::Select(1), none).unwrap();
        assert_eq!(fader(&live, KICK), "-10.0");
    }

    fn validate_scn(path: &Path) -> Option<String> {
        let tool = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/schema-extract/validate_scn.py");
        let out = std::process::Command::new("python3")
            .arg("-I")
            .arg(&tool)
            .arg("--quiet")
            .arg(path)
            .output()
            .ok()?; // no python3 (Windows CI): skipped
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The edited slot saves as a scene the schema validator accepts, keeps the original file's
    /// lines and order, and loads back to the same mix.
    #[test]
    fn saved_scene_validates_and_round_trips() {
        let dir = tmp("save");
        let (live, mut ab) = rivers_ab();
        let none = StripSafes::default();
        ab.execute(&AbCommand::Select(1), none).unwrap();
        live.set_token(param(&live, KICK), "-3.5", 7).unwrap();
        live.set_str(param(&live, "/ch/01/config/name"), "Kick In", 7)
            .unwrap();
        assert!(ab
            .execute(&AbCommand::Save(1, "rel.scn".into()), none)
            .is_err());
        let out = ab
            .execute(&AbCommand::Save(1, dir.join("refined")), none)
            .unwrap();
        let path = PathBuf::from(&out);
        assert_eq!(path, dir.join("refined.scn"));
        assert_eq!(
            ab.report().b.unwrap().path.as_deref(),
            Some(out.as_str()),
            "slot follows its file"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let orig = std::fs::read_to_string(fixture("riversxsam.scn")).unwrap();
        // same lines in the same order; only the two edited lines differ
        let changed: Vec<_> = text
            .lines()
            .zip(orig.lines())
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a.to_string())
            .collect();
        assert_eq!(text.lines().count(), orig.lines().count());
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert!(changed[0].starts_with("/ch/01/config \"Kick In\""));
        assert!(changed[1].starts_with("/ch/01/mix ON  -3.5"), "{changed:?}");
        if let Some(r) = validate_scn(&path) {
            assert!(r.contains(" 0 errors"), "{r}");
        }
        // round trip: a fresh slot loaded from the saved file is the edited mix
        let mut other = AbCompare::new(Arc::new(power_on()));
        other
            .execute(&AbCommand::Load(0, path.clone()), none)
            .unwrap();
        let d = differing(
            &ab.slots[1].as_ref().unwrap().store,
            &other.slots[0].as_ref().unwrap().store,
        );
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(other.slot_text(0, none).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A slot captured from the live mix saves as a canonical X32-Edit scene.
    #[test]
    fn captured_slot_saves_console_scene() {
        let dir = tmp("capture");
        let live = Arc::new(power_on());
        let none = StripSafes::default();
        let mut ab = AbCompare::new(live.clone());
        x32_model::load_scene(
            &live,
            &std::fs::read_to_string(fixture("Rivers.scn")).unwrap(),
            &RecallScope::full(),
            ORIGIN_LOCAL,
        )
        .unwrap();
        let r = ab
            .execute(&AbCommand::Capture(1, Some("Sam \"v2\"".into())), none)
            .unwrap();
        assert!(r.contains("now on B"), "{r}");
        let rep = ab.report();
        assert_eq!(rep.active.as_deref(), Some("B"));
        let b = rep.b.unwrap();
        assert_eq!((b.name.as_str(), b.source.as_str()), ("Sam v2", "live"));
        assert_eq!(b.path, None);
        let path = dir.join("captured.scn");
        ab.execute(&AbCommand::Save(1, path.clone()), none).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("#4.0# \"Sam v2\" \"\" %000000000 1 "));
        // simulator-only and console-internal trees never reach the file
        assert!(!text.lines().any(|l| l.starts_with("/-")), "no /- lines");
        if let Some(r) = validate_scn(&path) {
            assert!(r.contains(" 0 errors"), "{r}");
        }
        let mut other = AbCompare::new(Arc::new(power_on()));
        other.execute(&AbCommand::Load(0, path), none).unwrap();
        assert!(differing(&live, &other.slots[0].as_ref().unwrap().store).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With safes on, protected strips stay live and keep each slot's own value; off switches
    /// everything. Safe Main Levels (`/-prefs/safe_masterlevels`) is honoured too.
    #[test]
    fn safes_protect_strips_and_slot_values() {
        let (live, mut ab) = rivers_ab();
        let mut ch1 = StripSafes::default();
        ch1.set(0, true);
        ab.execute(&AbCommand::Select(0), StripSafes::default())
            .unwrap();
        assert_eq!(fader(&live, KICK), "+1.9");
        ab.execute(&AbCommand::Select(1), ch1).unwrap();
        assert_eq!(fader(&live, KICK), "+1.9", "ch 1 safe: kept");
        assert_eq!(fader(&live, "/ch/03/mix/fader"), "-4.2", "others switch");
        // B kept its own ch 1 value (the protected live value was not captured into B)
        ab.execute(&AbCommand::Select(0), ch1).unwrap();
        assert!(ab
            .slot_text(1, ch1)
            .unwrap()
            .contains("\n/ch/01/mix ON   0.0 "));
        ab.execute(&AbCommand::Safes(false), ch1).unwrap();
        assert!(!ab.report().safes);
        ab.execute(&AbCommand::Select(1), ch1).unwrap();
        assert_eq!(fader(&live, KICK), "0.0", "safes off");
        // Safe Main Levels
        ab.execute(&AbCommand::Safes(true), ch1).unwrap();
        let none = StripSafes::default();
        live.set_raw(param(&live, "/-prefs/safe_masterlevels"), 1, 0)
            .unwrap();
        live.set_token(param(&live, "/main/st/mix/fader"), "-7.0", 7)
            .unwrap();
        ab.execute(&AbCommand::Select(0), none).unwrap();
        assert_eq!(fader(&live, "/main/st/mix/fader"), "-7.0");
    }

    #[test]
    fn diff_reports_rivers_changes() {
        let (live, mut ab) = rivers_ab();
        let none = StripSafes::default();
        assert!(ab.execute(&AbCommand::Diff(String::new()), none).is_ok());
        ab.execute(&AbCommand::Select(1), none).unwrap();
        live.set_token(param(&live, "/ch/04/mix/fader"), "-6.0", 7)
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&ab.execute(&AbCommand::Diff("fader".into()), none).unwrap())
                .unwrap();
        assert_eq!(v["differs"], true);
        let text = v["text"].as_str().unwrap();
        assert!(text.contains("Ch 01 Kick"), "{text}");
        assert!(text.contains("fader: +1.9 dB → 0.0 dB"), "{text}");
        // the live edit on B is part of B
        assert!(text.contains("Ch 04 Hats"), "{text}");
        assert!(!text.contains("Send Bus"), "--only fader: {text}");
        assert!(ab.execute(&AbCommand::Diff("nope".into()), none).is_err());
        let mut one = AbCompare::new(live);
        assert!(one.execute(&AbCommand::Diff(String::new()), none).is_err());
    }

    #[test]
    fn errors_and_load_into_active_slot() {
        let live = Arc::new(power_on());
        let none = StripSafes::default();
        let mut ab = AbCompare::new(live.clone());
        assert!(ab.execute(&AbCommand::Toggle, none).is_err(), "empty");
        assert!(ab.execute(&AbCommand::Select(0), none).is_err());
        assert!(ab
            .execute(&AbCommand::Save(0, "/nonexistent/x.scn".into()), none)
            .is_err());
        assert!(ab
            .execute(&AbCommand::Load(0, "/nonexistent/x.scn".into()), none)
            .is_err());
        let st: serde_json::Value =
            serde_json::from_str(&ab.execute(&AbCommand::Status, none).unwrap()).unwrap();
        assert!(st["active"].is_null() && st["a"].is_null());
        // toggle with only B loaded goes to B; loading into the active slot recalls it
        ab.execute(&AbCommand::Load(1, fixture("rivers-reaper.scn")), none)
            .unwrap();
        ab.execute(&AbCommand::Toggle, none).unwrap();
        assert_eq!(fader(&live, KICK), "+1.9");
        let r = ab
            .execute(&AbCommand::Load(1, fixture("riversxsam.scn")), none)
            .unwrap();
        assert!(r.contains("live mix:"), "{r}");
        assert_eq!(fader(&live, KICK), "0.0");
    }

    /// The audible mix follows the toggle on a running console (dummy clock: the daemon's
    /// store, routing thread and console, cycled by hand): ch 1 "Kick" post-fader level is
    /// +1.9 dB on A and 0 dB on B, at its final gain within a few blocks.
    #[test]
    fn toggle_switches_audible_mix() {
        let mut store = power_on();
        let prep = x32_sim::console_host::ConsoleHost::prepare(&mut store);
        let store = Arc::new(store);
        let host = prep.start(store.clone(), true);
        let mut c = Console::placeholder(ConsoleConfig {
            engine: EngineConfig {
                workers: 2,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            ..ConsoleConfig::default()
        })
        .unwrap();
        host.attach(&mut c).unwrap();
        let mut ab = AbCompare::new(store.clone());
        let none = StripSafes::default();
        for (s, f) in [(0, "rivers-reaper.scn"), (1, "riversxsam.scn")] {
            ab.execute(&AbCommand::Load(s, fixture(f)), none).unwrap();
        }
        let post = |c: &mut Console| {
            c.cycle(|ch, b| b.fill(if ch == 0 { 0.25 } else { 0.0 }), |_, _| {});
            c.port(Port::node(c.topology().inputs[0], tap::POST))[0]
        };
        let level = |c: &mut Console| {
            // routing is published by the routing thread: wait for card in 1 to reach ch 1
            let t0 = std::time::Instant::now();
            let mut v = post(c);
            while (v - post(c)).abs() > 1e-6 || v == 0.0 {
                assert!(t0.elapsed() < Duration::from_secs(30), "no stable signal");
                std::thread::sleep(Duration::from_millis(2));
                v = post(c);
            }
            v
        };
        ab.execute(&AbCommand::Select(0), none).unwrap();
        let a = level(&mut c);
        ab.execute(&AbCommand::Toggle, none).unwrap();
        let b = level(&mut c);
        let db = 20.0 * (a / b).log10();
        assert!((db - 1.9).abs() < 0.15, "A {a} vs B {b}: {db} dB");
        ab.execute(&AbCommand::Toggle, none).unwrap();
        let mut blocks = 0;
        let mut v = post(&mut c);
        while (v - a).abs() > 1e-6 {
            blocks += 1;
            assert!(blocks < 4, "A not back within 4 blocks ({v} vs {a})");
            v = post(&mut c);
        }
        host.detach(&mut c);
    }
}
