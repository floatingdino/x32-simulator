//! OSC side of the daemon: the parameter store, its persistence, the show library and the OSC
//! server (X012, X015), with `/meters/N` from the engine's level bank or synthetic values (X013).
//! (The daemon's front-end control socket is [`crate::control`], X022.)
//!
//! The store is the daemon's single console state ([`crate::console_host`], X025), built at
//! power-on by `main` and shared with the audio consoles after [`start`].
//!
//! Start-up order ([`start`]): the store at the X32 power-on state ([`x32_model::power_on`]);
//! `<state-dir>/state.scn` restored on top (unless `--fresh`); the show library reconciled with
//! its files; `--scene FILE.scn` recalled on top (full scope, so it overrides the restored mix);
//! then the debounced autosaver and the OSC server with the library behind `/save /load ...`.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use x32_engine::meters::LevelBank;
use x32_model::{load_scene, LoadReport, ParamStore, RecallScope, Scene, ORIGIN_LOCAL};
use x32_proto::{
    Attachment, BankMeters, MeterSource, Server, ServerConfig, ServerHandle, ServiceConfig,
    SyntheticMeters, X32_OSC_PORT,
};

use crate::library::ShowLibrary;
use crate::persist::{self, Autosaver, ChangeCounter, LogFn, STATE_FILE};

/// OSC server options.
#[derive(Debug, Clone, PartialEq)]
pub struct OscOptions {
    /// Serve OSC at all.
    pub enabled: bool,
    /// UDP port (0: ephemeral, printed at start).
    pub port: u16,
    /// Bind address (default `0.0.0.0` so broadcast discovery arrives).
    pub bind: Ipv4Addr,
    /// Console name.
    pub name: String,
    /// IP reported by `/xinfo` (default: detected).
    pub ip: Option<Ipv4Addr>,
    /// Scene applied at start (over the restored state).
    pub scene: Option<PathBuf>,
    /// Do not restore `<state-dir>/state.scn` (start from power-on).
    pub fresh: bool,
    /// Autosave debounce (`None`: no autosave).
    pub autosave: Option<Duration>,
    /// Stream moving test values on `/meters/N` instead of the engine's levels (X013).
    pub synthetic_meters: bool,
}

impl Default for OscOptions {
    fn default() -> Self {
        OscOptions {
            enabled: true,
            port: X32_OSC_PORT,
            bind: Ipv4Addr::UNSPECIFIED,
            name: "X32-SIM".into(),
            ip: None,
            scene: None,
            fresh: false,
            autosave: Some(persist::AUTOSAVE_DEBOUNCE),
            synthetic_meters: false,
        }
    }
}

/// `status.json` `osc` block for a running server.
pub fn report(h: &ServerHandle) -> crate::control::OscReport {
    let svc = h.service();
    let now = std::time::Instant::now();
    crate::control::OscReport {
        addr: h.local_addr().to_string(),
        name: svc.name(),
        ip: svc.identity().ip.to_string(),
        xremote_clients: svc.xremote_clients(now),
        subscriptions: svc.subscriptions(now),
        requests: h.requests(),
    }
}

/// Load a `.scn` into `store` with the X011 loader (full recall scope: the daemon starts from the
/// show's complete state). Unknown lines (e.g. a console-saved `/-stat` tail) are kept in the
/// returned [`Scene`] for saving and counted in the report.
pub fn load_scene_file(store: &ParamStore, path: &Path) -> io::Result<(Scene, LoadReport)> {
    let bytes = std::fs::read(path)?;
    load_scene(
        store,
        &String::from_utf8_lossy(&bytes),
        &RecallScope::full(),
        ORIGIN_LOCAL,
    )
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

/// The console the daemon runs: store, show library, autosaver, OSC server.
pub struct ConsoleState {
    /// The shared console store (the same one the audio consoles attach, X025).
    pub store: Arc<ParamStore>,
    pub library: Arc<ShowLibrary>,
    pub server: Option<ServerHandle>,
    autosaver: Option<Autosaver>,
}

impl ConsoleState {
    /// Stop the OSC server, then flush the autosave.
    pub fn stop(mut self) {
        if let Some(h) = self.server.take() {
            h.stop();
        }
        if let Some(a) = self.autosaver.take() {
            a.stop();
        }
    }
}

/// The `/meters/N` source: the engine's level bank (with the RTA following `store`'s
/// `/-stat/rtasource` and `/-prefs/rta`, X039), or synthetic test values.
pub fn meter_source(
    opts: &OscOptions,
    bank: &Arc<LevelBank>,
    store: &Arc<ParamStore>,
) -> Arc<dyn MeterSource> {
    if opts.synthetic_meters {
        Arc::new(SyntheticMeters::new())
    } else {
        Arc::new(BankMeters::new(bank.clone()).with_store(store.clone()))
    }
}

/// Attach the OSC change feed and the autosave counter to `store` (the daemon's power-on store,
/// X025), restore the saved state, open the show library under `state_dir`, start the
/// autosaver, apply `--scene`, then start the OSC server (if enabled). Meters come from `bank` (the audio engine
/// publishes into it) unless `opts.synthetic_meters`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn start(
    opts: &OscOptions,
    state_dir: &Path,
    store: ParamStore,
    bank: &Arc<LevelBank>,
    log: &mut dyn FnMut(String),
) -> io::Result<ConsoleState> {
    start_with(opts, state_dir, store, bank, &|_| {}, log)
}

/// [`start`], calling `on_shared` with the store as soon as it is shared (after the state
/// restore, before `--scene` and the OSC server): the daemon starts stereo-link mirroring there.
pub fn start_with(
    opts: &OscOptions,
    state_dir: &Path,
    mut store: ParamStore,
    bank: &Arc<LevelBank>,
    on_shared: &dyn Fn(&Arc<ParamStore>),
    log: &mut dyn FnMut(String),
) -> io::Result<ConsoleState> {
    let att = opts.enabled.then(|| Attachment::attach(&mut store));
    let changes = ChangeCounter::attach(&mut store);
    let state_file = state_dir.join(STATE_FILE);
    if !opts.fresh && state_file.exists() {
        match persist::restore_state(&store, &state_file, ORIGIN_LOCAL) {
            Ok(r) => log(format!(
                "state {}: {} lines restored, {} rejected",
                state_file.display(),
                r.lines,
                r.rejected.len() + r.unknown.len()
            )),
            Err(e) => log(format!("state {} not restored: {e}", state_file.display())),
        }
    }
    let store = Arc::new(store);
    on_shared(&store);
    std::fs::create_dir_all(state_dir)?;
    let bg_log: LogFn = Arc::new(|m: &str| eprintln!("{m}"));
    let library = Arc::new(ShowLibrary::open(store.clone(), state_dir, bg_log.clone())?);
    library.reconcile();
    // spawned before --scene so the scene's changes are autosaved
    let autosaver = match opts.autosave {
        Some(d) => Some(Autosaver::spawn(
            store.clone(),
            changes,
            state_file,
            d,
            bg_log,
        )?),
        None => None,
    };
    if let Some(p) = &opts.scene {
        let (_, r) = load_scene_file(&store, p)
            .map_err(|e| io::Error::new(e.kind(), format!("scene {}: {e}", p.display())))?;
        log(format!(
            "scene {}: {} lines applied, {} rejected",
            p.display(),
            r.lines,
            r.rejected.len() + r.unknown.len()
        ));
        for e in r.rejected.iter().take(5) {
            log(format!("  line {}: {}: {}", e.line_no, e.error, e.text));
        }
    }
    let Some(att) = att else {
        return Ok(ConsoleState {
            store,
            library,
            server: None,
            autosaver,
        });
    };
    let cfg = ServerConfig {
        bind: SocketAddrV4::new(opts.bind, opts.port),
        name: opts.name.clone(),
        advertise_ip: opts.ip,
        service: ServiceConfig {
            library: Some(library.clone()),
            meters: meter_source(opts, bank, &store),
            ..Default::default()
        },
        ..Default::default()
    };
    let srv = Server::bind(store.clone(), att, cfg).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("osc bind {}:{}: {e}", opts.bind, opts.port),
        )
    })?;
    let h = srv.spawn()?;
    let id = h.service().identity();
    log(format!(
        "osc listening on {} (name {}, ip {}, {} fw {})",
        h.local_addr(),
        id.name,
        id.ip,
        id.model,
        id.firmware
    ));
    log(format!(
        "osc meters: {}",
        if opts.synthetic_meters {
            "synthetic test values (--synthetic-meters)"
        } else {
            "engine levels"
        }
    ));
    Ok(ConsoleState {
        store,
        library,
        server: Some(h),
        autosaver,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rivers_scene_loads_and_saves_back() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
        let st = x32_model::power_on();
        let (scene, r) = load_scene_file(&st, &path).unwrap();
        assert!(r.values_applied > 2000, "{r:?}");
        assert!(r.rejected.is_empty(), "{r:?}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(x32_model::save_scene(&st, &scene), text);
        assert!(load_scene_file(&st, Path::new("/nonexistent.scn")).is_err());
    }
}
