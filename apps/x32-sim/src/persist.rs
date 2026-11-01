//! State directory layout, atomic file writes, the console-state file and the debounced
//! autosaver (X015). Adapted from wing-simulator wing-sim `persist.rs` @ 957b406 (T017).
//!
//! Layout of the state directory (`--state-dir`, default [`crate::control::default_state_dir`]):
//!
//! ```text
//! state.scn                 console state, autosaved; restored at start (unless --fresh)
//! shows/current/NNN.scn     scene NNN (000-099) of the current show
//! shows/current/NNN.snp     snippet NNN of the current show
//! shows/<Name>.shw          saved shows (show-save), with <Name>.NNN.scn / <Name>.NNN.snp
//! libs/ch/NNN.chn           channel library (001-100); libs/fx/NNN.efx, libs/r/NNN.rou
//! status.json, control.sock, hostio.toml   (control.rs)
//! ```
//!
//! `state.scn` is a scene file (every scene node, X32-Edit's writer) followed by the `/-prefs`,
//! `/-show` and `/-libs` trees, so preferences, the show's cue list and the scene, snippet and
//! library entries survive a restart; the bodies live in the files above.
//!
//! The autosaver never touches the OSC receive path or the RT engine: its store hook only bumps
//! an atomic change counter. A background thread polls the counter and, once it has been stable
//! for the debounce time, serialises the store and writes `state.scn` atomically (temp file +
//! fsync + rename), so a crash mid-write leaves the previous state intact.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x32_model::scene::save_scene;
use x32_model::{load_scene, LoadReport, Origin, ParamStore, RecallScope, Scene};

/// Autosave file name inside the state directory.
pub const STATE_FILE: &str = "state.scn";
/// Shows directory inside the state directory.
pub const SHOWS_DIR: &str = "shows";
/// The current show's scene and snippet bodies, inside [`SHOWS_DIR`].
pub const CURRENT_SHOW: &str = "current";
/// Library directory inside the state directory.
pub const LIBS_DIR: &str = "libs";
/// Default quiet time before an autosave.
pub const AUTOSAVE_DEBOUNCE: Duration = Duration::from_secs(2);
/// Internal trees kept in `state.scn` after the scene body.
const STATE_TREES: [&str; 3] = ["/-prefs", "/-show", "/-libs"];

/// Log sink shared by the daemon's background threads.
pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Write `data` to `path` atomically: a temp file in the same directory is written, fsynced and
/// renamed over `path`. On error the temp file is removed and `path` is untouched.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        SEQ.fetch_add(1, Relaxed)
    ));
    let res = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        // make the rename durable (best effort; directories cannot be opened on Windows)
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// The console state as text: a scene of the store plus the `/-prefs`, `/-show` and `/-libs`
/// trees.
pub fn state_text(store: &ParamStore) -> String {
    let mut out = save_scene(store, &Scene::new("x32-sim state", ""));
    let s = store.schema();
    for n in s.nodes() {
        let p = s.path(n);
        if STATE_TREES
            .iter()
            .any(|t| p == *t || p.starts_with(t) && p[t.len()..].starts_with('/'))
            && s.node(n).param_count > 0
        {
            let _ = store.format_node_line(n, &mut out);
            out.push('\n');
        }
    }
    out
}

/// Serialise the console state and write it atomically. Returns the bytes written.
pub fn save_state(store: &ParamStore, path: &Path) -> io::Result<usize> {
    let text = state_text(store);
    atomic_write(path, text.as_bytes())?;
    Ok(text.len())
}

/// Restore a state file written by [`save_state`] (full scope: everything it holds).
pub fn restore_state(store: &ParamStore, path: &Path, origin: Origin) -> io::Result<LoadReport> {
    let text = fs::read_to_string(path)?;
    load_scene(store, &text, &RecallScope::full(), origin)
        .map(|(_, r)| r)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

/// Change counter bumped by a store hook (lock-free, allocation-free).
#[derive(Clone, Default)]
pub struct ChangeCounter(Arc<AtomicU64>);

impl ChangeCounter {
    /// Install the counting hook on `store` (before it is shared).
    pub fn attach(store: &mut ParamStore) -> ChangeCounter {
        let c = ChangeCounter::default();
        let g = c.0.clone();
        store.add_hook(Box::new(move |_| {
            g.fetch_add(1, Relaxed);
        }));
        c
    }

    pub fn get(&self) -> u64 {
        self.0.load(Relaxed)
    }
}

/// Debounced background autosave of the console state to one file.
pub struct Autosaver {
    stop: Arc<AtomicBool>,
    saves: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl Autosaver {
    /// Start the autosave thread: `path` is written `debounce` after the last change, and once
    /// more on [`Autosaver::stop`] if anything changed since. Changes counted before the call
    /// (power-on, the restore itself) do not trigger a save.
    pub fn spawn(
        store: Arc<ParamStore>,
        changes: ChangeCounter,
        path: PathBuf,
        debounce: Duration,
        log: LogFn,
    ) -> io::Result<Autosaver> {
        let stop = Arc::new(AtomicBool::new(false));
        let saves = Arc::new(AtomicU64::new(0));
        let (stop2, saves2) = (stop.clone(), saves.clone());
        let poll = (debounce / 4).clamp(Duration::from_millis(5), Duration::from_millis(100));
        let thread = std::thread::Builder::new()
            .name("x32-autosave".into())
            .spawn(move || {
                let mut saved = changes.get();
                let mut seen = saved;
                let mut seen_at = Instant::now();
                let save = |g: u64, saved: &mut u64| {
                    // retry only after the next change; keep the old file on error
                    *saved = g;
                    match save_state(&store, &path) {
                        Ok(_) => {
                            saves2.fetch_add(1, Relaxed);
                        }
                        Err(e) => log(&format!("autosave {} failed: {e}", path.display())),
                    }
                };
                while !stop2.load(Relaxed) {
                    std::thread::sleep(poll);
                    let g = changes.get();
                    if g != seen {
                        seen = g;
                        seen_at = Instant::now();
                    } else if g != saved && seen_at.elapsed() >= debounce {
                        save(g, &mut saved);
                    }
                }
                let g = changes.get();
                if g != saved {
                    save(g, &mut saved);
                }
            })?;
        Ok(Autosaver {
            stop,
            saves,
            thread: Some(thread),
        })
    }

    /// Completed saves.
    pub fn saves(&self) -> u64 {
        self.saves.load(Relaxed)
    }

    /// Stop the thread, saving pending changes first. Returns the number of saves.
    pub fn stop(mut self) -> u64 {
        self.shutdown();
        self.saves()
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Autosaver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use x32_model::{power_on, ParamId};

    pub(crate) fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32sim-x015-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn p(st: &ParamStore, path: &str) -> ParamId {
        st.schema().lookup_param(path).unwrap()
    }

    #[test]
    fn atomic_write_replaces() {
        let d = tmp("atomic");
        let f = d.join("a.txt");
        atomic_write(&f, b"one").unwrap();
        atomic_write(&f, b"two").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "two");
        // no temp files left behind
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        assert!(atomic_write(&d.join("missing/x"), b"x").is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn state_round_trip_includes_show_and_prefs() {
        let d = tmp("state");
        let st = power_on();
        st.apply_line("/ch/03/mix/fader -12.5", 0).unwrap();
        st.apply_line("/-show/showfile/scene/004 \"Verse\" \"n\" %000000010 1", 0)
            .unwrap();
        st.apply_line("/-show/showfile/cue/000 100 \"Intro\" 0 4 -1 0 1 0 0", 0)
            .unwrap();
        st.apply_line("/-libs/fx/002 2 \"Plate\" 1 %0000000000000101 1", 0)
            .unwrap();
        st.apply_line("/-prefs/safe_masterlevels OFF", 0).unwrap();
        let path = d.join(STATE_FILE);
        save_state(&st, &path).unwrap();
        let back = power_on();
        let r = restore_state(&back, &path, 0).unwrap();
        assert!(r.rejected.is_empty(), "{r}");
        assert_eq!(state_text(&back), state_text(&st));
        assert_eq!(
            back.get_raw(p(&back, "/-show/showfile/cue/000/scene")),
            4
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn autosave_debounces_and_flushes_on_stop() {
        let d = tmp("autosave");
        let mut st = power_on();
        let c = ChangeCounter::attach(&mut st);
        let st = Arc::new(st);
        let path = d.join(STATE_FILE);
        let a = Autosaver::spawn(
            st.clone(),
            c,
            path.clone(),
            Duration::from_millis(40),
            Arc::new(|_| {}),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(a.saves(), 0, "no change, no save");
        st.apply_line("/ch/01/mix/fader -3", 0).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while a.saves() == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(a.saves(), 1);
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("\n/ch/01/mix ON  -3.0"));
        // a change right before stop is flushed
        st.apply_line("/ch/02/mix/fader -4", 0).unwrap();
        assert_eq!(a.stop(), 2);
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("\n/ch/02/mix ON  -4.0"));
        let _ = fs::remove_dir_all(&d);
    }
}
