//! OSC side of the daemon: the parameter store, the initial scene and the OSC server (X012),
//! with `/meters/N` from the engine's level bank or synthetic values (X013).
//! (The daemon's front-end control socket is [`crate::control`], X022.)
//!
//! The store is the daemon's single console state ([`crate::console_host`], X025): built at
//! power-on, the `--scene` applied with X011's loader, then shared with the audio consoles.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use x32_engine::meters::LevelBank;
use x32_model::{load_scene, LoadReport, ParamStore, RecallScope, Scene, ORIGIN_LOCAL};
use x32_proto::{
    Attachment, BankMeters, MeterSource, Server, ServerConfig, ServerHandle, ServiceConfig,
    SyntheticMeters, X32_OSC_PORT,
};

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
    /// Scene applied at start.
    pub scene: Option<PathBuf>,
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

/// The `/meters/N` source: the engine's level bank, or synthetic test values.
pub fn meter_source(opts: &OscOptions, bank: &Arc<LevelBank>) -> Arc<dyn MeterSource> {
    if opts.synthetic_meters {
        Arc::new(SyntheticMeters::new())
    } else {
        Arc::new(BankMeters::new(bank.clone()))
    }
}

/// Attach the OSC change feed to `store` (the daemon's power-on store, X025), apply the scene,
/// share the store and start the OSC server (if enabled). Meters come from `bank` (the audio
/// engine publishes into it) unless `opts.synthetic_meters`.
pub fn start(
    opts: &OscOptions,
    mut store: ParamStore,
    bank: &Arc<LevelBank>,
    log: &mut dyn FnMut(String),
) -> io::Result<(Arc<ParamStore>, Option<ServerHandle>)> {
    let att = opts.enabled.then(|| Attachment::attach(&mut store));
    if let Some(p) = &opts.scene {
        let (_, r) = load_scene_file(&store, p)
            .map_err(|e| io::Error::new(e.kind(), format!("scene {}: {e}", p.display())))?;
        log(format!(
            "scene {}: {} values applied, {} rejected, {} unknown lines kept",
            p.display(),
            r.values_applied,
            r.rejected.len(),
            r.unknown.len()
        ));
        for e in r.rejected.iter().take(5) {
            log(format!("  rejected: {e:?}"));
        }
    }
    let store = Arc::new(store);
    let Some(att) = att else {
        return Ok((store, None));
    };
    let cfg = ServerConfig {
        bind: SocketAddrV4::new(opts.bind, opts.port),
        name: opts.name.clone(),
        advertise_ip: opts.ip,
        service: ServiceConfig {
            meters: meter_source(opts, bank),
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
    Ok((store, Some(h)))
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
