//! OSC side of the daemon: the parameter store, the initial scene and the OSC server (X012),
//! with `/meters/N` from the engine's level bank or synthetic values (X013).
//! (The daemon's front-end control socket is [`crate::control`], X022.)
//!
//! The scene is applied line by line with `x32-model`'s `apply_line` until X011's scene loader
//! lands; lines that are not `/...` (the `#4.0#` header) are skipped.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use x32_engine::meters::LevelBank;
use x32_model::{ParamStore, ORIGIN_LOCAL};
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

/// Result of applying a scene file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SceneReport {
    pub applied: usize,
    /// First few failing lines with their error.
    pub errors: Vec<String>,
    pub error_count: usize,
}

/// Apply every `/...` line of `text` to `store`.
pub fn apply_scene_text(store: &ParamStore, text: &str) -> SceneReport {
    let mut r = SceneReport::default();
    for line in text.lines().map(str::trim).filter(|l| l.starts_with('/')) {
        match store.apply_line(line, ORIGIN_LOCAL) {
            Ok(_) => r.applied += 1,
            Err(e) => {
                r.error_count += 1;
                if r.errors.len() < 5 {
                    r.errors.push(format!("{line}: {e}"));
                }
            }
        }
    }
    r
}

pub fn apply_scene_file(store: &ParamStore, path: &Path) -> io::Result<SceneReport> {
    let bytes = std::fs::read(path)?;
    Ok(apply_scene_text(store, &String::from_utf8_lossy(&bytes)))
}

/// The `/meters/N` source: the engine's level bank, or synthetic test values.
pub fn meter_source(opts: &OscOptions, bank: &Arc<LevelBank>) -> Arc<dyn MeterSource> {
    if opts.synthetic_meters {
        Arc::new(SyntheticMeters::new())
    } else {
        Arc::new(BankMeters::new(bank.clone()))
    }
}

/// Build the store, apply the scene, start the OSC server (if enabled). Meters come from
/// `bank` (the audio engine publishes into it) unless `opts.synthetic_meters`.
pub fn start(
    opts: &OscOptions,
    bank: &Arc<LevelBank>,
    log: &mut dyn FnMut(String),
) -> io::Result<(Arc<ParamStore>, Option<ServerHandle>)> {
    let mut store = ParamStore::new();
    let att = opts.enabled.then(|| Attachment::attach(&mut store));
    if let Some(p) = &opts.scene {
        let r = apply_scene_file(&store, p)
            .map_err(|e| io::Error::new(e.kind(), format!("scene {}: {e}", p.display())))?;
        log(format!(
            "scene {}: {} lines applied, {} rejected",
            p.display(),
            r.applied,
            r.error_count
        ));
        for e in &r.errors {
            log(format!("  {e}"));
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
    fn rivers_scene_applies() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
        let st = ParamStore::new();
        let r = apply_scene_file(&st, &path).unwrap();
        assert!(r.applied > 2000, "{r:?}");
        assert_eq!(r.error_count, 0, "{r:?}");
        let r = apply_scene_text(&st, "#4.0#\n/ch/01/mix ON -10.0\n/bogus 1\n");
        assert_eq!((r.applied, r.error_count), (1, 1));
    }
}
