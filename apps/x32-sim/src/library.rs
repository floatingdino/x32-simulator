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
use std::sync::{Arc, Mutex, MutexGuard};

use x32_model::preset::{load_preset, new_preset, save_preset, ChannelScope, PresetTarget};
use x32_model::scene::{save_scene, save_snippet, SceneHeader, SnippetHeader};
use x32_model::show::{self, StripSafes};
use x32_model::{
    reset_to_power_on, FileKind, Header, LibraryHeader, LoadReport, Origin, ParamStore, Scene,
    CUES, LIB_SLOTS, ORIGIN_LOCAL, SCENES, SNIPPETS,
};
use x32_proto::{Arg, Library};

use crate::persist::{atomic_write, LogFn, CURRENT_SHOW, LIBS_DIR, SHOWS_DIR};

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
        || n.chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '*' | '?' | '<' | '>' | '|'));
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
        })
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
        self.recall_scene_locked(i)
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
        self.recall_snippet_locked(i)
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
        Ok(())
    }

    /// `/-show/prepos/current`: the last recalled position.
    fn set_position(&self, i: usize) {
        if let Some(p) = self.store.schema().lookup_param("/-show/prepos/current") {
            let _ = self.store.set_raw(p, i as i32, ORIGIN_LOCAL);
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
                strip = target.and_then(show::strip_path).filter(|_| target < Some(72));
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
                strip = target.or(sel).filter(|&s| s < 72).and_then(show::strip_path);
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
        if let Some(p) = self.store.schema().lookup_param("/-show/showfile/show/name") {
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
        let item = Item::parse(&item_name).ok_or_else(|| format!("unsupported type {item_name:?}"))?;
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
            ("/save", Item::Snippet) => self.save_snippet(idx()?, &str_at(a, 2).unwrap_or_default()),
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
                .add_cue(int_at(a, 1).ok_or("missing cue number")?, &str_at(a, 2).unwrap_or_default())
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
