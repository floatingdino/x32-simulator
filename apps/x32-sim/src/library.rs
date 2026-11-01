//! The console's show and libraries on disk (X015): the [`x32_proto::Library`] behind
//! `/copy /add /save /load /rename /delete` and `/-action/goscene|gocue|gosnippet|init*`, plus the
//! show save/load used by the control socket.
//!
//! Entries (names, safes, masks, cue list) live in the parameter store (`/-show/showfile`,
//! `/-libs`), so X32-Edit sees them through `/node`, `/showdump` and `/xremote` pushes; bodies
//! live in the state directory (layout: [`crate::persist`]). At start [`ShowLibrary::reconcile`]
//! makes the two agree (a body without an entry gets one from its file header; an entry without
//! a body loses its `hasdata`).
//!
//! OSC semantics (docs/research/protocol.md section 8; indices are 0-based, libraries 0..99 map
//! to `/-libs/<lib>/001..100`):
//!
//! | request | action |
//! |---|---|
//! | `/save scene i name [note]` | store -> `NNN.scn`, entry name/notes/hasdata (safes kept) |
//! | `/save snippet i name` | lines selected by entry `i`'s masks -> `NNN.snp` |
//! | `/save libchan i name strip` | strip `0..71` (`/-stat/selidx` order) -> `ch/NNN.chn` |
//! | `/save libfx i name slot` / `/save librout i name` | FX slot `0..7` / routing |
//! | `/load scene i` | recall with entry safes, Safe Main Levels, strip safes |
//! | `/load snippet i` | recall (Safe Main Levels, strip safes) |
//! | `/load libchan i strip [scope]` | channel preset, scope bits (default: header's) |
//! | `/load libfx i slot` / `/load librout i` | |
//! | `/copy <type> src dst [mask]` | scenes and libraries (`mask`: libchan scope byte) |
//! | `/add cue numb name` | insert into the sorted cue list |
//! | `/rename <type> i name`, `/delete <type> i` | scenes, snippets, cues, libraries |
//!
//! Every reply is `,si <type> 1|0`. `libmon` (M32 monitor library) is not in the X32 tree and
//! fails. Recalls and entry changes use [`ORIGIN_LOCAL`] so every `/xremote` client, including
//! the requester, gets the new values.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use x32_model::preset::{load_preset, new_preset, save_preset, ChannelScope, PresetTarget};
use x32_model::scene::{save_scene, save_snippet, SceneHeader, SnippetHeader};
use x32_model::show::{self, StripSafes};
use x32_model::{
    reset_to_power_on, FileKind, Header, LibraryHeader, LoadReport, Origin, ParamStore, Scene,
    CUES, LIB_SLOTS, ORIGIN_LOCAL, SCENES, SNIPPETS,
};
use x32_proto::{Arg, Library};

use crate::persist::{atomic_write, LogFn, CURRENT_SHOW, LIBS_DIR, SHOWS_DIR};

/// A completed recall (scene, snippet or cue position), reported to the observer set with
/// [`ShowLibrary::on_recall`] (X057: MIDI transmit on recall). A cue reports only the cue,
/// not the scene and snippet it recalls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recall {
    Scene(usize),
    Snippet(usize),
    Cue(usize),
}

/// Recall observer (runs on the recalling thread, with the library's file lock held: keep it
/// short, e.g. a channel send).
pub type RecallHook = Arc<dyn Fn(Recall) + Send + Sync>;

/// What a `/copy /load ...` request's `<type>` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Scene,
    Snippet,
    Cue,
    /// `libchan`, `libfx`, `librout`.
    Lib(FileKind),
}

impl Item {
    pub fn parse(t: &str) -> Option<Item> {
        Some(match t {
            "scene" => Item::Scene,
            "snippet" => Item::Snippet,
            "cue" => Item::Cue,
            "libchan" => Item::Lib(FileKind::Channel),
            "libfx" => Item::Lib(FileKind::Effect),
            "librout" => Item::Lib(FileKind::Routing),
            _ => return None,
        })
    }

    fn slots(self) -> usize {
        match self {
            Item::Scene => SCENES,
            Item::Snippet => SNIPPETS,
            Item::Cue => CUES,
            Item::Lib(_) => LIB_SLOTS,
        }
    }
}

type Res<T = ()> = Result<T, String>;

fn ioerr(p: &Path, e: io::Error) -> String {
    format!("{}: {e}", p.display())
}

/// A show name usable as a file name (no path separators, not hidden).
pub fn check_show_name(name: &str) -> Res<&str> {
    let n = name.trim();
    let bad = n.is_empty()
        || n.len() > 64
        || n.starts_with('.')
        || n.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '*' | '?' | '<' | '>' | '|')
        });
    if bad {
        Err(format!("bad show name {name:?}"))
    } else {
        Ok(n)
    }
}

/// The show and libraries of one state directory.
pub struct ShowLibrary {
    store: Arc<ParamStore>,
    current: PathBuf,
    shows: PathBuf,
    libs: PathBuf,
    strips: Mutex<StripSafes>,
    /// Serialises file operations (OSC receive thread vs. control socket).
    op: Mutex<()>,
    log: LogFn,
    /// Recall observer (X057).
    recall_hook: RwLock<Option<RecallHook>>,
}

impl ShowLibrary {
    /// The library under `state_dir` (directories are created).
    pub fn open(store: Arc<ParamStore>, state_dir: &Path, log: LogFn) -> io::Result<ShowLibrary> {
        let shows = state_dir.join(SHOWS_DIR);
        let current = shows.join(CURRENT_SHOW);
        let libs = state_dir.join(LIBS_DIR);
        fs::create_dir_all(&current)?;
        for k in [FileKind::Channel, FileKind::Effect, FileKind::Routing] {
            fs::create_dir_all(libs.join(show::lib_dir(k).unwrap_or("ch")))?;
        }
        Ok(ShowLibrary {
            store,
            current,
            shows,
            libs,
            strips: Mutex::new(StripSafes::default()),
            op: Mutex::new(()),
            log,
            recall_hook: RwLock::new(None),
        })
    }

    /// Set (`Some`) or clear the recall observer (X057).
    pub fn on_recall(&self, hook: Option<RecallHook>) {
        *self.recall_hook.write().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    fn recalled(&self, r: Recall) {
        if let Some(h) = &*self.recall_hook.read().unwrap_or_else(|e| e.into_inner()) {
            h(r);
        }
    }

    #[cfg(test)]
    pub fn store(&self) -> &Arc<ParamStore> {
        &self.store
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.op.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Per-strip recall safes (see [`show::STRIPS`]).
    pub fn strip_safes(&self) -> StripSafes {
        *self.strips.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_strip_safes(&self, s: StripSafes) {
        *self.strips.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    // ---- paths ------------------------------------------------------------------------

    pub fn scene_file(&self, i: usize) -> PathBuf {
        self.current.join(format!("{i:03}.scn"))
    }

    pub fn snippet_file(&self, i: usize) -> PathBuf {
        self.current.join(format!("{i:03}.snp"))
    }

    pub fn lib_file(&self, kind: FileKind, i: usize) -> PathBuf {
        self.libs
            .join(show::lib_dir(kind).unwrap_or("ch"))
            .join(format!("{:03}.{}", i + 1, kind.extension()))
    }

    pub fn show_file(&self, name: &str) -> PathBuf {
        self.shows.join(format!("{name}.shw"))
    }

    fn item_file(&self, item: Item, i: usize) -> Option<PathBuf> {
        match item {
            Item::Scene => Some(self.scene_file(i)),
            Item::Snippet => Some(self.snippet_file(i)),
            Item::Lib(k) => Some(self.lib_file(k, i)),
            Item::Cue => None,
        }
    }

    fn read(&self, p: &Path) -> Res<String> {
        fs::read_to_string(p).map_err(|e| ioerr(p, e))
    }

    fn write(&self, p: &Path, text: &str) -> Res {
        atomic_write(p, text.as_bytes()).map_err(|e| ioerr(p, e))
    }

    // ---- entries <-> files ------------------------------------------------------------

    /// Make the store's entries agree with the files: a file without an entry gets one from its
    /// header, an entry without a file is cleared.
    pub fn reconcile(&self) {
        let _g = self.lock();
        let st = &*self.store;
        let header = |p: &Path| -> Option<Header> {
            let t = fs::read_to_string(p).ok()?;
            Header::parse(t.lines().next()?).ok()
        };
        for i in 0..SCENES {
            let f = self.scene_file(i);
            let e = show::scene_entry(st, i);
            match (f.exists(), e.hasdata != 0) {
                (true, false) => {
                    if let Some(mut h) = header(&f).and_then(|h| SceneHeader::from_header(&h).ok())
                    {
                        h.hasdata = 1;
                        show::set_scene_entry(st, i, &h, ORIGIN_LOCAL);
                    }
                }
                (false, true) => show::clear_scene_entry(st, i, ORIGIN_LOCAL),
                _ => {}
            }
        }
        for i in 0..SNIPPETS {
            let f = self.snippet_file(i);
            let e = show::snippet_entry(st, i);
            match (f.exists(), e.hasdata != 0) {
                (true, false) => {
                    if let Some(mut h) =
                        header(&f).and_then(|h| SnippetHeader::from_header(&h).ok())
                    {
                        h.hasdata = 1;
                        show::set_snippet_entry(st, i, &h, ORIGIN_LOCAL);
                    }
                }
                (false, true) => show::clear_snippet_entry(st, i, ORIGIN_LOCAL),
                _ => {}
            }
        }
        for k in [FileKind::Channel, FileKind::Effect, FileKind::Routing] {
            for i in 0..LIB_SLOTS {
                let f = self.lib_file(k, i);
                let e = show::lib_entry(st, k, i);
                match (f.exists(), e.hasdata != 0) {
                    (true, false) => {
                        if let Some(mut h) =
                            header(&f).and_then(|h| LibraryHeader::from_header(&h).ok())
                        {
                            h.hasdata = 1;
                            show::set_lib_entry(st, k, i, &h, ORIGIN_LOCAL);
                        }
                    }
                    (false, true) => show::clear_lib_entry(st, k, i, ORIGIN_LOCAL),
                    _ => {}
                }
            }
        }
    }

    // ---- scenes -----------------------------------------------------------------------

    /// Save the console as scene `i` (the entry's safes are kept).
    pub fn save_scene(&self, i: usize, name: &str, notes: &str) -> Res {
        check(i, SCENES)?;
        let _g = self.lock();
        let st = &*self.store;
        let mut h = show::scene_entry(st, i);
        h.name = name.replace('"', "");
        h.notes = notes.replace('"', "");
        h.hasdata = 1;
        let text = save_scene(
            st,
            &Scene {
                header: h.clone(),
                extras: Vec::new(),
            },
        );
        self.write(&self.scene_file(i), &text)?;
        show::set_scene_entry(st, i, &h, ORIGIN_LOCAL);
        Ok(())
    }

    /// Recall scene `i`.
    pub fn recall_scene(&self, i: usize) -> Res<LoadReport> {
        check(i, SCENES)?;
        let _g = self.lock();
        let r = self.recall_scene_locked(i)?;
        self.recalled(Recall::Scene(i));
        Ok(r)
    }

    fn recall_scene_locked(&self, i: usize) -> Res<LoadReport> {
        let text = self.read(&self.scene_file(i))?;
        let (_, r) = show::recall_scene(&self.store, i, &text, self.strip_safes(), ORIGIN_LOCAL)
            .map_err(|e| format!("scene {i:03}: {e}"))?;
        self.set_position(i);
        Ok(r)
    }

    // ---- snippets ---------------------------------------------------------------------

    /// Save snippet `i` with the masks of its entry.
    pub fn save_snippet(&self, i: usize, name: &str) -> Res {
        check(i, SNIPPETS)?;
        let _g = self.lock();
        let st = &*self.store;
        let mut h = show::snippet_entry(st, i);
        h.name = name.replace('"', "");
        h.hasdata = 1;
        let text = save_snippet(st, &show::new_snippet(st, h.clone()));
        self.write(&self.snippet_file(i), &text)?;
        show::set_snippet_entry(st, i, &h, ORIGIN_LOCAL);
        Ok(())
    }

    /// Recall snippet `i`.
    pub fn recall_snippet(&self, i: usize) -> Res<LoadReport> {
        check(i, SNIPPETS)?;
        let _g = self.lock();
        let r = self.recall_snippet_locked(i)?;
        self.recalled(Recall::Snippet(i));
        Ok(r)
    }

    fn recall_snippet_locked(&self, i: usize) -> Res<LoadReport> {
        let text = self.read(&self.snippet_file(i))?;
        let (_, r) = show::recall_snippet(&self.store, &text, self.strip_safes(), ORIGIN_LOCAL)
            .map_err(|e| format!("snippet {i:03}: {e}"))?;
        self.set_position(i);
        Ok(r)
    }

    // ---- cues -------------------------------------------------------------------------

    /// Go to cue position `i`: recall its scene, then its snippet.
    pub fn go_cue(&self, i: usize) -> Res {
        check(i, CUES)?;
        let _g = self.lock();
        if !show::cue_exists(&self.store, i) {
            return Err(format!("no cue at {i}"));
        }
        let c = show::cue(&self.store, i);
        if (0..SCENES as i32).contains(&c.scene) {
            self.recall_scene_locked(c.scene as usize)?;
        }
        if (0..SNIPPETS as i32).contains(&c.snippet) {
            self.recall_snippet_locked(c.snippet as usize)?;
        }
        self.set_position(i);
        self.recalled(Recall::Cue(i));
        Ok(())
    }

    /// `/-show/prepos/current`: the last recalled position.
    fn set_position(&self, i: usize) {
        if let Some(p) = self.store.schema().lookup_param("/-show/prepos/current") {
            let _ = self.store.set_raw(p, i as i32, ORIGIN_LOCAL);
        }
    }

    /// Show name, show-control mode and the last recalled position (`status.json` `show`, X054).
    pub fn report(&self) -> crate::control::ShowReport {
        let st = &*self.store;
        let s = st.schema();
        let text = |path: &str| {
            s.lookup_param(path)
                .and_then(|p| st.with_str(p, str::to_string))
                .unwrap_or_default()
        };
        let raw = |path: &str| s.lookup_param(path).map(|p| st.get_raw(p));
        let mode = match raw("/-prefs/show_control") {
            Some(1) => "SCENES",
            Some(2) => "SNIPPETS",
            _ => "CUES",
        };
        let position = raw("/-show/prepos/current").unwrap_or(-1);
        let item = usize::try_from(position)
            .ok()
            .map(|i| match mode {
                "SCENES" if i < SCENES => show::scene_entry(st, i).name,
                "SNIPPETS" if i < SNIPPETS => show::snippet_entry(st, i).name,
                "CUES" if i < CUES && show::cue_exists(st, i) => show::cue(st, i).name,
                _ => String::new(),
            })
            .unwrap_or_default();
        crate::control::ShowReport {
            name: text("/-show/showfile/show/name"),
            mode: mode.into(),
            position,
            item,
        }
    }

    // ---- libraries --------------------------------------------------------------------

    /// Save library preset `i` from strip `target` (libchan, `0..71`), FX slot `target`
    /// (libfx, `0..7`) or the routing (librout).
    pub fn save_lib(&self, kind: FileKind, i: usize, name: &str, target: Option<usize>) -> Res {
        check(i, LIB_SLOTS)?;
        let _g = self.lock();
        let st = &*self.store;
        let strip;
        let t = match kind {
            FileKind::Channel => {
                strip = target
                    .and_then(show::strip_path)
                    .filter(|_| target < Some(72));
                PresetTarget::Channel(strip.as_deref().ok_or("libchan needs a strip 0..71")?)
            }
            FileKind::Effect => match target {
                Some(s @ 0..=7) => PresetTarget::Effect(s + 1),
                _ => return Err("libfx needs an FX slot 0..7".into()),
            },
            _ => PresetTarget::Routing,
        };
        let h = LibraryHeader::new(kind, i as i32 + 1, &name.replace('"', ""));
        let preset = new_preset(st, t, Some(h)).map_err(|e| e.to_string())?;
        let text = save_preset(st, t, &preset).map_err(|e| e.to_string())?;
        self.write(&self.lib_file(kind, i), &text)?;
        // the saved header (FX presets carry the algorithm in their flags)
        let saved = Header::parse(text.lines().next().unwrap_or(""))
            .and_then(|h| LibraryHeader::from_header(&h))
            .map_err(|e| e.to_string())?;
        show::set_lib_entry(st, kind, i, &saved, ORIGIN_LOCAL);
        Ok(())
    }

    /// Load library preset `i` onto `target` (strip / FX slot; ignored for routing). Channel
    /// presets recall `scope` (default: the preset's own scope).
    pub fn load_lib(
        &self,
        kind: FileKind,
        i: usize,
        target: Option<usize>,
        scope: Option<u8>,
    ) -> Res<LoadReport> {
        check(i, LIB_SLOTS)?;
        let _g = self.lock();
        let st = &*self.store;
        let text = self.read(&self.lib_file(kind, i))?;
        let strip;
        let t = match kind {
            FileKind::Channel => {
                let sel = st
                    .schema()
                    .lookup_param("/-stat/selidx")
                    .map(|p| st.get_raw(p) as usize);
                strip = target
                    .or(sel)
                    .filter(|&s| s < 72)
                    .and_then(show::strip_path);
                PresetTarget::Channel(strip.as_deref().ok_or("libchan needs a strip 0..71")?)
            }
            FileKind::Effect => match target {
                Some(s @ 0..=7) => PresetTarget::Effect(s + 1),
                _ => return Err("libfx needs an FX slot 0..7".into()),
            },
            _ => PresetTarget::Routing,
        };
        let scope = scope.map(|s| ChannelScope(s & 0x3f));
        load_preset(st, &text, t, scope, ORIGIN_LOCAL)
            .map(|(_, r)| r)
            .map_err(|e| e.to_string())
    }

    // ---- generic item operations ------------------------------------------------------

    /// `/copy <type> src dst [mask]` (scenes and libraries).
    pub fn copy(&self, item: Item, src: usize, dst: usize, mask: Option<u8>) -> Res {
        check(src, item.slots())?;
        check(dst, item.slots())?;
        let _g = self.lock();
        let st = &*self.store;
        let (Some(from), Some(to)) = (self.item_file(item, src), self.item_file(item, dst)) else {
            return Err("cues cannot be copied".into());
        };
        let text = self.read(&from)?;
        match item {
            Item::Scene => {
                self.write(&to, &text)?;
                let h = show::scene_entry(st, src);
                show::set_scene_entry(st, dst, &h, ORIGIN_LOCAL);
            }
            Item::Snippet => {
                self.write(&to, &text)?;
                let h = show::snippet_entry(st, src);
                show::set_snippet_entry(st, dst, &h, ORIGIN_LOCAL);
            }
            Item::Lib(k) => {
                let mask = mask.filter(|_| k == FileKind::Channel);
                let text = show::reposition_preset(&text, dst as i32 + 1, mask)
                    .map_err(|e| e.to_string())?;
                self.write(&to, &text)?;
                let h = Header::parse(text.lines().next().unwrap_or(""))
                    .and_then(|h| LibraryHeader::from_header(&h))
                    .map_err(|e| e.to_string())?;
                show::set_lib_entry(st, k, dst, &h, ORIGIN_LOCAL);
            }
            Item::Cue => unreachable!(),
        }
        Ok(())
    }

    /// `/add cue numb name`: returns the new cue's position.
    pub fn add_cue(&self, numb: i32, name: &str) -> Res<usize> {
        let _g = self.lock();
        show::add_cue(&self.store, numb, name, ORIGIN_LOCAL)
            .ok_or_else(|| format!("cannot add cue {numb}"))
    }

    /// `/rename <type> i name`.
    pub fn rename(&self, item: Item, i: usize, name: &str) -> Res {
        check(i, item.slots())?;
        let _g = self.lock();
        let st = &*self.store;
        let name = name.replace('"', "");
        if item == Item::Cue {
            if !show::cue_exists(st, i) {
                return Err(format!("no cue at {i}"));
            }
            let mut c = show::cue(st, i);
            c.name = name;
            show::set_cue(st, i, &c, ORIGIN_LOCAL);
            return Ok(());
        }
        let f = self.item_file(item, i).unwrap_or_default();
        let text = self.read(&f)?;
        let text = show::rename_in_file(&text, &name, None).map_err(|e| e.to_string())?;
        self.write(&f, &text)?;
        match item {
            Item::Scene => {
                let mut h = show::scene_entry(st, i);
                h.name = name;
                show::set_scene_entry(st, i, &h, ORIGIN_LOCAL);
            }
            Item::Snippet => {
                let mut h = show::snippet_entry(st, i);
                h.name = name;
                show::set_snippet_entry(st, i, &h, ORIGIN_LOCAL);
            }
            Item::Lib(k) => {
                let mut h = show::lib_entry(st, k, i);
                h.name = name;
                show::set_lib_entry(st, k, i, &h, ORIGIN_LOCAL);
            }
            Item::Cue => {}
        }
        Ok(())
    }

    /// `/delete <type> i`.
    pub fn delete(&self, item: Item, i: usize) -> Res {
        check(i, item.slots())?;
        let _g = self.lock();
        let st = &*self.store;
        if item == Item::Cue {
            return show::delete_cue(st, i, ORIGIN_LOCAL)
                .then_some(())
                .ok_or_else(|| format!("no cue at {i}"));
        }
        let f = self.item_file(item, i).unwrap_or_default();
        let existed = f.exists();
        if existed {
            fs::remove_file(&f).map_err(|e| ioerr(&f, e))?;
        }
        match item {
            Item::Scene => show::clear_scene_entry(st, i, ORIGIN_LOCAL),
            Item::Snippet => show::clear_snippet_entry(st, i, ORIGIN_LOCAL),
            Item::Lib(k) => show::clear_lib_entry(st, k, i, ORIGIN_LOCAL),
            Item::Cue => {}
        }
        existed
            .then_some(())
            .ok_or_else(|| format!("{item:?} {i} is empty"))
    }

    // ---- shows ------------------------------------------------------------------------

    fn clear_current_locked(&self) -> Res {
        for e in fs::read_dir(&self.current).map_err(|e| ioerr(&self.current, e))? {
            let p = e.map_err(|e| ioerr(&self.current, e))?.path();
            if p.is_file() {
                fs::remove_file(&p).map_err(|e| ioerr(&p, e))?;
            }
        }
        Ok(())
    }

    /// Start an empty show (`/-action/initshow`, `show-new`): every cue, scene and snippet is
    /// removed.
    pub fn new_show(&self, name: &str) -> Res {
        let _g = self.lock();
        self.clear_current_locked()?;
        show::clear_show(&self.store, ORIGIN_LOCAL);
        if let Some(p) = self
            .store
            .schema()
            .lookup_param("/-show/showfile/show/name")
        {
            let _ = self.store.set_str(p, name, ORIGIN_LOCAL);
        }
        Ok(())
    }

    /// Clear the three libraries (`/-action/initlib`).
    pub fn clear_libs(&self) -> Res {
        let _g = self.lock();
        for k in [FileKind::Channel, FileKind::Effect, FileKind::Routing] {
            for i in 0..LIB_SLOTS {
                let f = self.lib_file(k, i);
                if f.exists() {
                    fs::remove_file(&f).map_err(|e| ioerr(&f, e))?;
                }
                show::clear_lib_entry(&self.store, k, i, ORIGIN_LOCAL);
            }
        }
        Ok(())
    }

    /// Save the current show as `shows/<name>.shw` with its scenes and snippets
    /// (`<name>.NNN.scn` / `.snp`, X32-Edit's export naming). The show is renamed to `name`.
    /// Returns the `.shw` path.
    pub fn save_show(&self, name: &str) -> Res<PathBuf> {
        let name = check_show_name(name)?;
        let _g = self.lock();
        let st = &*self.store;
        if let Some(p) = st.schema().lookup_param("/-show/showfile/show/name") {
            let _ = st.set_str(p, name, ORIGIN_LOCAL);
        }
        // drop the bodies of an older save under this name
        if let Ok(rd) = fs::read_dir(&self.shows) {
            let prefix = format!("{name}.");
            for e in rd.flatten() {
                let f = e.file_name().to_string_lossy().into_owned();
                if let Some(rest) = f.strip_prefix(&prefix) {
                    if rest.len() == 7 && (rest.ends_with(".scn") || rest.ends_with(".snp")) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        for i in 0..SCENES {
            if show::scene_entry(st, i).hasdata != 0 {
                let text = self.read(&self.scene_file(i))?;
                self.write(&self.shows.join(format!("{name}.{i:03}.scn")), &text)?;
            }
        }
        for i in 0..SNIPPETS {
            if show::snippet_entry(st, i).hasdata != 0 {
                let text = self.read(&self.snippet_file(i))?;
                self.write(&self.shows.join(format!("{name}.{i:03}.snp")), &text)?;
            }
        }
        let path = self.show_file(name);
        self.write(&path, &show::save_show(st))?;
        Ok(path)
    }

    /// Load `shows/<name>.shw` (or a `.shw` path) as the current show: entries from the file,
    /// bodies from the `<name>.NNN.scn` / `.snp` next to it (an entry whose body is missing is
    /// cleared). The console's mix is not changed.
    pub fn load_show(&self, name_or_path: &str) -> Res<LoadReport> {
        let path = if name_or_path.ends_with(".shw") {
            PathBuf::from(name_or_path)
        } else {
            self.show_file(check_show_name(name_or_path)?)
        };
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let _g = self.lock();
        let text = self.read(&path)?;
        let st = &*self.store;
        let report = show::load_show(st, &text, ORIGIN_LOCAL).map_err(|e| e.to_string())?;
        self.clear_current_locked()?;
        for i in 0..SCENES {
            if show::scene_entry(st, i).hasdata == 0 {
                continue;
            }
            match fs::read_to_string(dir.join(format!("{stem}.{i:03}.scn"))) {
                Ok(t) => self.write(&self.scene_file(i), &t)?,
                Err(_) => show::clear_scene_entry(st, i, ORIGIN_LOCAL),
            }
        }
        for i in 0..SNIPPETS {
            if show::snippet_entry(st, i).hasdata == 0 {
                continue;
            }
            match fs::read_to_string(dir.join(format!("{stem}.{i:03}.snp"))) {
                Ok(t) => self.write(&self.snippet_file(i), &t)?,
                Err(_) => show::clear_snippet_entry(st, i, ORIGIN_LOCAL),
            }
        }
        Ok(report)
    }

    /// Names of the saved shows.
    pub fn list_shows(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.shows)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let f = e.file_name().to_string_lossy().into_owned();
                f.strip_suffix(".shw").map(str::to_string)
            })
            .collect();
        v.sort();
        v
    }

    /// `/-action/initall`: the console back to power-on; the show and libraries are kept.
    pub fn init_all(&self) {
        let _g = self.lock();
        let st = &*self.store;
        let show_text = show::save_show(st);
        let libs: Vec<_> = [FileKind::Channel, FileKind::Effect, FileKind::Routing]
            .iter()
            .flat_map(|&k| (0..LIB_SLOTS).map(move |i| (k, i)))
            .map(|(k, i)| (k, i, show::lib_entry(st, k, i)))
            .collect();
        reset_to_power_on(st);
        let _ = show::load_show(st, &show_text, ORIGIN_LOCAL);
        for (k, i, h) in libs {
            show::set_lib_entry(st, k, i, &h, ORIGIN_LOCAL);
        }
    }

    // ---- OSC request dispatch -----------------------------------------------------------

    fn run(&self, cmd: &str, a: &[Arg]) -> Res {
        let item_name = str_at(a, 0).unwrap_or_default();
        let item =
            Item::parse(&item_name).ok_or_else(|| format!("unsupported type {item_name:?}"))?;
        let idx = || -> Res<usize> {
            int_at(a, 1)
                .filter(|&i| i >= 0)
                .map(|i| i as usize)
                .ok_or_else(|| "missing index".to_string())
        };
        let opt = |k: usize| int_at(a, k).filter(|&v| v >= 0).map(|v| v as usize);
        match (cmd, item) {
            ("/save", Item::Scene) => self.save_scene(
                idx()?,
                &str_at(a, 2).unwrap_or_default(),
                &str_at(a, 3).unwrap_or_default(),
            ),
            ("/save", Item::Snippet) => {
                self.save_snippet(idx()?, &str_at(a, 2).unwrap_or_default())
            }
            ("/save", Item::Lib(k)) => {
                self.save_lib(k, idx()?, &str_at(a, 2).unwrap_or_default(), opt(3))
            }
            ("/load", Item::Scene) => self.recall_scene(idx()?).map(drop),
            ("/load", Item::Snippet) => self.recall_snippet(idx()?).map(drop),
            ("/load", Item::Cue) => self.go_cue(idx()?),
            ("/load", Item::Lib(k)) => self
                .load_lib(k, idx()?, opt(2), int_at(a, 3).map(|s| s as u8))
                .map(drop),
            ("/copy", _) => {
                let dst = opt(2).ok_or("missing destination")?;
                self.copy(item, idx()?, dst, int_at(a, 3).map(|m| m as u8))
            }
            ("/add", Item::Cue) => self
                .add_cue(
                    int_at(a, 1).ok_or("missing cue number")?,
                    &str_at(a, 2).unwrap_or_default(),
                )
                .map(drop),
            ("/rename", _) => self.rename(item, idx()?, &str_at(a, 2).unwrap_or_default()),
            ("/delete", _) => self.delete(item, idx()?),
            _ => Err(format!("{cmd} {item_name} is not supported")),
        }
    }
}

fn check(i: usize, n: usize) -> Res {
    (i < n)
        .then_some(())
        .ok_or_else(|| format!("index {i} out of range 0..{n}"))
}

fn str_at(a: &[Arg], k: usize) -> Option<String> {
    match a.get(k)? {
        Arg::Str(s) => Some(s.clone()),
        Arg::Int(i) => Some(i.to_string()),
        Arg::Float(f) => Some(f.to_string()),
        Arg::Blob(_) => None,
    }
}

fn int_at(a: &[Arg], k: usize) -> Option<i32> {
    match a.get(k)? {
        Arg::Int(i) => Some(*i),
        Arg::Float(f) => Some(*f as i32),
        Arg::Str(s) => s.trim().parse().ok(),
        Arg::Blob(_) => None,
    }
}

impl Library for ShowLibrary {
    fn command(&self, cmd: &str, args: &[Arg], _origin: Origin) -> bool {
        match self.run(cmd, args) {
            Ok(()) => true,
            Err(e) => {
                (self.log)(&format!("{cmd} {args:?}: {e}"));
                false
            }
        }
    }

    fn action(&self, action: &str, value: i32, _origin: Origin) {
        let r = match action {
            "goscene" if value >= 0 => self.recall_scene(value as usize).map(drop),
            "gosnippet" if value >= 0 => self.recall_snippet(value as usize).map(drop),
            "gocue" if value >= 0 => self.go_cue(value as usize),
            "initshow" if value == 1 => self.new_show(""),
            "initlib" if value == 1 => self.clear_libs(),
            "initall" if value == 1 => {
                self.init_all();
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            (self.log)(&format!("/-action/{action} {value}: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    //! Loopback tests: a real OSC server on an ephemeral 127.0.0.1 port (never 10023) with the
    //! show library under a temp state dir, driven by an OSC client the way X32-Edit drives it.

    use std::net::{Ipv4Addr, UdpSocket};
    use std::time::{Duration, Instant};

    use x32_proto::Message;

    use super::*;
    use crate::osc::{self, ConsoleState, OscOptions};
    use crate::persist::tests::tmp;

    struct Rig {
        console: Option<ConsoleState>,
        dir: PathBuf,
        sock: UdpSocket,
        to: std::net::SocketAddr,
        /// Messages a `wait` skipped (pushes can overtake a command's reply).
        backlog: std::cell::RefCell<Vec<Message>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            if let Some(c) = self.console.take() {
                c.stop();
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str) -> Rig {
        let dir = tmp(tag);
        let opts = OscOptions {
            port: 0,
            bind: Ipv4Addr::LOCALHOST,
            ip: Some(Ipv4Addr::LOCALHOST),
            autosave: None,
            ..Default::default()
        };
        let bank = x32_engine::meters::LevelBank::shared();
        let console = osc::start(&opts, &dir, x32_model::power_on(), &bank, &mut |_| {}).unwrap();
        let to = console.server.as_ref().unwrap().local_addr();
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        Rig {
            console: Some(console),
            dir,
            sock,
            to,
            backlog: Default::default(),
        }
    }

    fn s(v: &str) -> Arg {
        Arg::Str(v.into())
    }

    impl Rig {
        fn lib(&self) -> &Arc<ShowLibrary> {
            &self.console.as_ref().unwrap().library
        }

        fn store(&self) -> &ParamStore {
            self.lib().store()
        }

        fn send(&self, addr: &str, args: Vec<Arg>) {
            self.sock
                .send_to(&Message::new(addr, args).to_vec(), self.to)
                .unwrap();
        }

        /// The first message (backlog first) matching `pred` within `ms`; others are kept.
        fn wait(&self, ms: u64, pred: impl Fn(&Message) -> bool) -> Option<Message> {
            {
                let mut b = self.backlog.borrow_mut();
                if let Some(i) = b.iter().position(&pred) {
                    return Some(b.remove(i));
                }
            }
            let end = Instant::now() + Duration::from_millis(ms);
            let mut buf = [0u8; 65536];
            while Instant::now() < end {
                if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                    let m = Message::decode(&buf[..n]).unwrap();
                    if pred(&m) {
                        return Some(m);
                    }
                    let mut b = self.backlog.borrow_mut();
                    if b.len() < 100_000 {
                        b.push(m);
                    }
                }
            }
            None
        }

        /// Send a library command and return its status (`,si <type> <status>`).
        fn cmd(&self, addr: &str, args: Vec<Arg>) -> i32 {
            let ty = args[0].clone();
            self.send(addr, args);
            let m = self
                .wait(2000, |m| m.addr == addr)
                .unwrap_or_else(|| panic!("no {addr} reply"));
            assert_eq!(m.args.len(), 2, "{m:?}");
            assert_eq!(m.args[0], ty);
            match m.args[1] {
                Arg::Int(i) => i,
                ref a => panic!("{a:?}"),
            }
        }

        fn get(&self, path: &str) -> Arg {
            // drop stale replies to earlier gets of this path
            self.backlog
                .borrow_mut()
                .retain(|m| !(m.addr == path && m.args.len() == 1));
            self.send(path, vec![]);
            self.wait(2000, |m| m.addr == path)
                .unwrap_or_else(|| panic!("no reply {path}"))
                .args[0]
                .clone()
        }

        /// Set and return the value read back (quantised to the parameter's steps).
        fn set(&self, path: &str, v: Arg) -> Arg {
            self.send(path, vec![v]);
            // a get after the set orders it (one receive thread)
            self.get(path)
        }

        fn text(&self, path: &str) -> String {
            let st = self.store();
            let mut t = String::new();
            st.format_value(st.schema().lookup_param(path).unwrap(), &mut t)
                .unwrap();
            t
        }
    }

    #[test]
    fn scene_save_and_recall_from_an_osc_client() {
        let r = rig("scene");
        r.send("/xremote", vec![]);
        let half = r.set("/ch/01/mix/fader", Arg::Float(0.5));
        r.set("/ch/01/config/name", s("Kick"));
        assert_eq!(
            r.cmd(
                "/save",
                vec![s("scene"), Arg::Int(3), s("Verse"), s("loud")]
            ),
            1
        );
        assert!(r.lib().scene_file(3).exists());
        // the entry change is pushed to /xremote clients, the requester included
        let push = r
            .wait(1000, |m| m.addr == "/-show/showfile/scene/003/name")
            .expect("entry push");
        assert_eq!(push.args, [s("Verse")]);
        assert_eq!(r.get("/-show/showfile/scene/003/hasdata"), Arg::Int(1));
        // /showdump lists it
        r.send("/showdump", vec![]);
        assert!(r
            .wait(1000, |m| matches!(m.args.first(), Some(Arg::Str(t))
                if t.starts_with("/-show/showfile/scene/003 \"Verse\" \"loud\"")))
            .is_some());

        // change, then recall: values come back and are pushed to the requester
        r.set("/ch/01/mix/fader", Arg::Float(0.1));
        r.set("/ch/01/config/name", s("Other"));
        assert_eq!(r.cmd("/load", vec![s("scene"), Arg::Int(3)]), 1);
        let m = r
            .wait(1000, |m| {
                m.addr == "/ch/01/mix/fader" && m.args == [half.clone()]
            })
            .expect("recall push");
        assert_eq!(m.args, std::slice::from_ref(&half));
        assert_eq!(r.get("/ch/01/mix/fader"), half);
        assert_eq!(r.get("/ch/01/config/name"), s("Kick"));
        assert_eq!(r.get("/-show/prepos/current"), Arg::Int(3));
        // status.json `show` (X054): position 3 names the scene in SCENES mode
        r.set("/-prefs/show_control", Arg::Int(1));
        let rep = r.lib().report();
        assert_eq!((rep.mode.as_str(), rep.position), ("SCENES", 3));
        assert_eq!(rep.item, "Verse");
        r.set("/-prefs/show_control", Arg::Int(0));
        assert_eq!(r.lib().report().item, "", "no cue at position 3");

        // /-action/goscene, with the entry's safes protecting channel processing
        let low = r.set("/ch/01/mix/fader", Arg::Float(0.2));
        let bus = r.set("/bus/01/mix/fader", Arg::Float(0.3));
        r.set(
            "/-show/showfile/scene/003/safes",
            Arg::Int(SceneSafeBits::CHANNELS),
        );
        r.set("/-action/goscene", Arg::Int(3));
        assert_eq!(r.get("/ch/01/mix/fader"), low);
        assert_ne!(r.get("/bus/01/mix/fader"), bus);
        // strip safes (control socket) protect a strip outside the safes groups
        r.set("/-show/showfile/scene/003/safes", Arg::Int(0));
        let mut ss = StripSafes::default();
        ss.set(48, true); // bus 1
        r.lib().set_strip_safes(ss);
        r.set("/bus/01/mix/fader", Arg::Float(0.3));
        r.set("/-action/goscene", Arg::Int(3));
        assert_eq!(r.get("/bus/01/mix/fader"), bus);
        assert_eq!(r.get("/ch/01/mix/fader"), half);

        // failures: empty slot, bad index, unknown type
        assert_eq!(r.cmd("/load", vec![s("scene"), Arg::Int(4)]), 0);
        assert_eq!(r.cmd("/load", vec![s("scene"), Arg::Int(100)]), 0);
        assert_eq!(r.cmd("/save", vec![s("libmon"), Arg::Int(0), s("x")]), 0);

        // copy, rename, delete
        assert_eq!(
            r.cmd("/copy", vec![s("scene"), Arg::Int(3), Arg::Int(9)]),
            1
        );
        assert_eq!(r.get("/-show/showfile/scene/009/name"), s("Verse"));
        assert_eq!(
            r.cmd("/rename", vec![s("scene"), Arg::Int(9), s("Chorus")]),
            1
        );
        assert_eq!(r.get("/-show/showfile/scene/009/name"), s("Chorus"));
        let file = fs::read_to_string(r.lib().scene_file(9)).unwrap();
        assert!(file.starts_with("#4.0# \"Chorus\" \"loud\" "));
        assert_eq!(r.cmd("/delete", vec![s("scene"), Arg::Int(9)]), 1);
        assert_eq!(r.get("/-show/showfile/scene/009/hasdata"), Arg::Int(0));
        assert!(!r.lib().scene_file(9).exists());
        assert_eq!(r.cmd("/delete", vec![s("scene"), Arg::Int(9)]), 0);
    }

    /// Scene safes bits as OSC ints.
    struct SceneSafeBits;
    impl SceneSafeBits {
        const CHANNELS: i32 = x32_model::SceneSafes::CHANNELS as i32;
    }

    #[test]
    fn snippets_and_cues() {
        let r = rig("snip");
        // X32-Edit sets the filter masks on the entry, then saves
        r.set("/-show/showfile/snippet/001/eventtyp", Arg::Int(1 << 6));
        r.set("/-show/showfile/snippet/001/channels", Arg::Int(0b10));
        let six = r.set("/ch/02/mix/fader", Arg::Float(0.6));
        r.set("/ch/03/mix/fader", Arg::Float(0.6));
        assert_eq!(
            r.cmd("/save", vec![s("snippet"), Arg::Int(1), s("Ch2 fdr")]),
            1
        );
        let body = fs::read_to_string(r.lib().snippet_file(1)).unwrap();
        assert_eq!(body.lines().count(), 3, "{body}");
        assert!(body.contains("\n/ch/02/mix/fader ") && body.contains("\n/ch/02/mix/pan "));
        r.set("/ch/02/mix/fader", Arg::Float(0.1));
        let one = r.set("/ch/03/mix/fader", Arg::Float(0.1));
        assert_eq!(r.cmd("/load", vec![s("snippet"), Arg::Int(1)]), 1);
        assert_eq!(r.get("/ch/02/mix/fader"), six);
        assert_eq!(r.get("/ch/03/mix/fader"), one);

        // a scene for the cue
        let seven = r.set("/ch/05/mix/fader", Arg::Float(0.7));
        assert_eq!(
            r.cmd("/save", vec![s("scene"), Arg::Int(0), s("Base"), s("")]),
            1
        );
        r.set("/ch/05/mix/fader", Arg::Float(0.0));
        r.set("/ch/02/mix/fader", Arg::Float(0.0));

        // cues: added in number order
        assert_eq!(r.cmd("/add", vec![s("cue"), Arg::Int(200), s("Two")]), 1);
        assert_eq!(r.cmd("/add", vec![s("cue"), Arg::Int(100), s("One")]), 1);
        assert_eq!(r.cmd("/add", vec![s("cue"), Arg::Int(100), s("dup")]), 0);
        assert_eq!(r.get("/-show/showfile/cue/000/name"), s("One"));
        assert_eq!(r.get("/-show/showfile/cue/001/numb"), Arg::Int(200));
        r.set("/-show/showfile/cue/001/scene", Arg::Int(0));
        r.set("/-show/showfile/cue/001/bit", Arg::Int(1));
        r.set("/-action/gocue", Arg::Int(1));
        assert_eq!(r.get("/ch/05/mix/fader"), seven);
        assert_eq!(r.get("/ch/02/mix/fader"), six);
        assert_eq!(r.get("/-show/prepos/current"), Arg::Int(1));
        assert_eq!(r.cmd("/rename", vec![s("cue"), Arg::Int(0), s("Uno")]), 1);
        assert_eq!(r.get("/-show/showfile/cue/000/name"), s("Uno"));
        assert_eq!(r.cmd("/delete", vec![s("cue"), Arg::Int(0)]), 1);
        assert_eq!(r.get("/-show/showfile/cue/000/name"), s("Two"));
        assert_eq!(r.get("/-show/showfile/cue/001/numb"), Arg::Int(0));

        // gosnippet; delete
        r.set("/ch/02/mix/fader", Arg::Float(0.0));
        r.set("/-action/gosnippet", Arg::Int(1));
        assert_eq!(r.get("/ch/02/mix/fader"), six);
        assert_eq!(r.cmd("/delete", vec![s("snippet"), Arg::Int(1)]), 1);
        assert_eq!(r.cmd("/load", vec![s("snippet"), Arg::Int(1)]), 0);
    }

    #[test]
    fn library_add_load_delete() {
        let r = rig("libs");
        // channel: save ch 1, load onto ch 5 with the EQ scope only
        r.set("/ch/01/eq/1/g", Arg::Float(0.75));
        r.set("/ch/01/mix/fader", Arg::Float(0.9));
        assert_eq!(
            r.cmd(
                "/save",
                vec![s("libchan"), Arg::Int(0), s("Kick"), Arg::Int(0)]
            ),
            1
        );
        assert_eq!(r.get("/-libs/ch/001/name"), s("Kick"));
        assert_eq!(r.get("/-libs/ch/001/hasdata"), Arg::Int(1));
        assert!(r.lib().lib_file(FileKind::Channel, 0).exists());
        assert_eq!(
            r.cmd(
                "/load",
                vec![
                    s("libchan"),
                    Arg::Int(0),
                    Arg::Int(4),
                    Arg::Int(ChannelScope::EQ as i32)
                ]
            ),
            1
        );
        assert_eq!(r.text("/ch/05/eq/1/g"), r.text("/ch/01/eq/1/g"));
        assert_ne!(r.text("/ch/05/mix/fader"), r.text("/ch/01/mix/fader"));
        // copy with a scope mask, rename, delete
        assert_eq!(
            r.cmd(
                "/copy",
                vec![s("libchan"), Arg::Int(0), Arg::Int(5), Arg::Int(0b10000)]
            ),
            1
        );
        assert_eq!(r.get("/-libs/ch/006/pos"), Arg::Int(6));
        assert_eq!(
            r.get("/-libs/ch/006/flags"),
            Arg::Int(0b0011_1111_0001_0000)
        );
        assert_eq!(
            r.cmd("/rename", vec![s("libchan"), Arg::Int(5), s("Kick 2")]),
            1
        );
        assert_eq!(r.get("/-libs/ch/006/name"), s("Kick 2"));
        assert_eq!(r.cmd("/delete", vec![s("libchan"), Arg::Int(0)]), 1);
        assert_eq!(r.get("/-libs/ch/001/hasdata"), Arg::Int(0));
        assert_eq!(
            r.cmd("/load", vec![s("libchan"), Arg::Int(0), Arg::Int(4)]),
            0
        );

        // effect: save slot 2 (index 1), load into slot 4 (index 3)
        r.set("/fx/2/par/01", Arg::Float(0.25));
        assert_eq!(
            r.cmd(
                "/save",
                vec![s("libfx"), Arg::Int(10), s("Hall"), Arg::Int(1)]
            ),
            1
        );
        let alg = r.store().fx_type(2).unwrap().algorithm;
        assert_eq!(r.get("/-libs/fx/011/flags"), Arg::Int(alg));
        assert_eq!(
            r.cmd("/load", vec![s("libfx"), Arg::Int(10), Arg::Int(3)]),
            1
        );
        assert_eq!(r.text("/fx/4/type"), r.text("/fx/2/type"));
        assert_eq!(r.text("/fx/4/par/01"), r.text("/fx/2/par/01"));
        assert_eq!(
            r.cmd("/save", vec![s("libfx"), Arg::Int(10), s("x"), Arg::Int(9)]),
            0
        );

        // routing
        let before = r.text("/outputs/main/01/src");
        assert_eq!(r.cmd("/save", vec![s("librout"), Arg::Int(99), s("IO")]), 1);
        r.set("/outputs/main/01/src", Arg::Int(30));
        assert_eq!(r.cmd("/load", vec![s("librout"), Arg::Int(99)]), 1);
        assert_eq!(r.text("/outputs/main/01/src"), before);
        assert_eq!(r.get("/-libs/r/100/hasdata"), Arg::Int(1));
    }

    #[test]
    fn show_save_load_round_trip() {
        let r = rig("show");
        let lib = r.lib();
        let four = r.set("/ch/07/mix/fader", Arg::Float(0.4));
        lib.save_scene(2, "Open", "n").unwrap();
        r.set("/-show/showfile/snippet/004/eventtyp", Arg::Int(1 << 7));
        r.set("/-show/showfile/snippet/004/maingrps", Arg::Int(1 << 6));
        lib.save_snippet(4, "Mute LR").unwrap();
        lib.add_cue(150, "Start").unwrap();
        let shw = lib.save_show("Gig 1").unwrap();
        assert_eq!(lib.list_shows(), ["Gig 1"]);
        let text = fs::read_to_string(&shw).unwrap();
        assert!(text.starts_with("#4.0#\nshow \"Gig 1\" "), "{text}");
        assert!(text.contains("\ncue/000 150 \"Start\" "));
        assert!(text.contains("\nscene/002 \"Open\" \"n\" %000000000 1\n"));
        assert!(text.contains("\nsnippet/004 \"Mute LR\" 128 0 0 64 1\n"));
        assert!(r.dir.join("shows/Gig 1.002.scn").exists());
        assert!(r.dir.join("shows/Gig 1.004.snp").exists());

        lib.new_show("Empty").unwrap();
        assert_eq!(
            show::save_show(r.store()),
            "#4.0#\nshow \"Empty\" 0 0 0 0 0 0 0 0 0 0 \"X32-Edit 4.00\"\n"
        );
        assert!(!lib.scene_file(2).exists());
        assert!(lib.recall_scene(2).is_err());

        let rep = lib.load_show("Gig 1").unwrap();
        assert!(rep.is_clean(), "{rep}");
        assert_eq!(show::save_show(r.store()), text);
        r.set("/ch/07/mix/fader", Arg::Float(0.0));
        assert_eq!(r.cmd("/load", vec![s("scene"), Arg::Int(2)]), 1);
        assert_eq!(r.get("/ch/07/mix/fader"), four);
        assert!(lib.recall_snippet(4).is_ok());

        // X32-Edit's sample show next to a scene export: entries load, the missing snippet
        // body clears its entry
        let ext = r.dir.join("ext");
        fs::create_dir_all(&ext).unwrap();
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/formats");
        fs::copy(fx.join("sample.shw"), ext.join("sample.shw")).unwrap();
        fs::copy(fx.join("sample.scn"), ext.join("sample.000.scn")).unwrap();
        lib.load_show(ext.join("sample.shw").to_str().unwrap())
            .unwrap();
        assert_eq!(show::scene_entry(r.store(), 0).name, "Sample");
        assert_eq!(show::snippet_entry(r.store(), 1).hasdata, 0);
        assert_eq!(show::cue_count(r.store()), 2);
        assert!(lib.recall_scene(0).is_ok());
        assert!(lib.save_show("../x").is_err());
    }

    #[test]
    fn reconcile_fills_and_clears_entries() {
        let r = rig("reconcile");
        let lib = r.lib();
        lib.save_scene(5, "Kept", "").unwrap();
        lib.save_lib(FileKind::Routing, 1, "R", None).unwrap();
        let st = r.store();
        // entries lost (no state file), files remain
        show::clear_scene_entry(st, 5, 0);
        show::clear_lib_entry(st, FileKind::Routing, 1, 0);
        // an entry without a file
        show::set_scene_entry(st, 6, &SceneHeader::new("Ghost", ""), 0);
        lib.reconcile();
        assert_eq!(show::scene_entry(st, 5).name, "Kept");
        assert_eq!(show::scene_entry(st, 5).hasdata, 1);
        assert_eq!(show::lib_entry(st, FileKind::Routing, 1).name, "R");
        assert_eq!(show::scene_entry(st, 6).hasdata, 0);
    }

    #[test]
    fn init_actions() {
        let r = rig("init");
        let lib = r.lib();
        lib.save_scene(1, "A", "").unwrap();
        lib.save_lib(FileKind::Effect, 0, "F", Some(0)).unwrap();
        r.set("/ch/01/mix/fader", Arg::Float(0.9));
        r.set("/-action/initall", s("GO"));
        assert_eq!(r.text("/ch/01/mix/fader"), "  -oo");
        assert_eq!(show::scene_entry(r.store(), 1).hasdata, 1);
        assert_eq!(show::lib_entry(r.store(), FileKind::Effect, 0).hasdata, 1);
        r.set("/-action/initlib", s("GO"));
        assert_eq!(show::lib_entry(r.store(), FileKind::Effect, 0).hasdata, 0);
        assert!(!lib.lib_file(FileKind::Effect, 0).exists());
        r.set("/-action/initshow", s("GO"));
        assert_eq!(show::scene_entry(r.store(), 1).hasdata, 0);
        assert!(!lib.scene_file(1).exists());
    }
}
