//! How the daemon builds and runs an audio session's console, shared with the offline renderer
//! (`apps/x32-render`, X050) so a render runs exactly the live engine's processing.
//!
//! A session (the daemon's `audio.rs`, driver or dummy clock): [`build_console`] (the real X32
//! strip blocks, `x32_blocks::assembly::build_console`) -> [`ConsoleHost::attach`] (the
//! store's RT consumer + the routing table, virtual soundcheck included) ->
//! [`Console::warm_up`]`(`[`WARM_UP_CYCLES`]`)` -> per engine block [`service`] (driver ring)
//! or [`Console::cycle`]. [`standalone`] is the daemon's store wiring (power-on state, stereo-link
//! mirroring, routing watch, scene recall) without the OSC server, show library and autosave:
//! what a renderer or a test needs.

use std::io;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use x32_engine::meters::LevelBank;
use x32_engine::{Console, ConsoleConfig};
use x32_hostio::HostRouter;
use x32_model::{load_scene, LoadReport, ParamStore, RecallScope, Scene, ORIGIN_LOCAL};
use x32_shm::DaemonLink;

use crate::console_host::ConsoleHost;

/// Engine cycles on silence before a session's RT thread starts (the store recall and the
/// routing table land during them).
pub const WARM_UP_CYCLES: usize = 32;

/// Build a session console with the real X32 strip blocks (X035
/// `x32_blocks::assembly::build_console_fx`: input/low cut, gate, dyn, EQ, inserts) and the FX
/// rack (X040), publishing into `meters` if given (the rack feeds the GEQ RTA sources). Not
/// attached to a store yet ([`ConsoleHost::attach`]).
pub fn build_console(
    cfg: ConsoleConfig,
    meters: Option<Arc<LevelBank>>,
) -> Result<Console, String> {
    // the key bank and the rack live on in the strips / FX nodes that use them
    let (mut c, _keys, fx) = x32_blocks::assembly::build_console_fx(cfg)
        .map_err(|e| format!("building the console: {e}"))?;
    if let Some(m) = meters {
        c.set_meters(m.clone());
        fx.attach_meters(m);
    }
    Ok(c)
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

/// Process every complete engine block the driver has made available: card in -> console ->
/// card out -> commit -> host bridges. Partial blocks wait for the next driver cycle. Returns
/// frames processed. RT-safe. The heartbeat is refreshed per block so a long burst never looks
/// like a dead daemon.
#[inline]
pub fn service(link: &mut DaemonLink, console: &mut Console, router: &mut HostRouter) -> usize {
    let block = console.block();
    let mut done = 0;
    while let Some(b) = link.next_block(block) {
        if b.frames < block {
            break;
        }
        link.heartbeat();
        let l = &*link;
        console.cycle(
            |ch, buf| l.read_input(&b, ch, buf),
            |ch, buf| l.write_output(&b, ch, buf),
        );
        link.commit(&b);
        router.push_block(block, |p| console.port(p));
        done += b.frames;
    }
    if done > 0 {
        let burst = link.header().input_frames.load(Relaxed) as usize;
        router.end_burst(x32_hostio::host_time_ns(), burst.max(block));
    }
    done
}

/// What [`standalone`] recalls into the power-on store, in this order.
#[derive(Debug, Clone, Default)]
pub struct Recall<'a> {
    /// A `.scn` file (the daemon's `--scene`).
    pub scene: Option<&'a Path>,
    /// Store lines applied after the scene (`/ch/01/mix/fader -10`, `/config/routing PLAY`).
    pub lines: &'a [String],
}

/// A console session wired like the daemon's, without the OSC server.
pub struct Standalone {
    /// The console host (store, routing thread); keep it alive while the console runs.
    pub host: ConsoleHost,
    /// The console: attached and warmed up, ready for its first real cycle.
    pub console: Console,
    /// The scene load report, if a scene was recalled.
    pub report: Option<LoadReport>,
}

/// The daemon's console for one session (`main.rs` + `audio.rs`, without OSC, show library and
/// autosave): X32 power-on store, [`ConsoleHost::prepare`] (routing watch, stereo-link
/// mirroring, attached as soon as the store is shared), `recall`, routing thread with
/// `soundcheck`, [`build_console`]`(cfg)`, [`ConsoleHost::attach`],
/// [`Console::warm_up`]`(`[`WARM_UP_CYCLES`]`)`.
pub fn standalone(
    recall: &Recall<'_>,
    soundcheck: bool,
    cfg: ConsoleConfig,
) -> Result<Standalone, String> {
    let mut store = x32_model::power_on();
    let prep = ConsoleHost::prepare(&mut store);
    let store = Arc::new(store);
    prep.shared(&store);
    let report = match recall.scene {
        Some(p) => Some(
            load_scene_file(&store, p)
                .map_err(|e| format!("scene {}: {e}", p.display()))?
                .1,
        ),
        None => None,
    };
    for l in recall.lines {
        store
            .apply_line(l, ORIGIN_LOCAL)
            .map_err(|e| format!("'{l}': {e:?}"))?;
    }
    let host = prep.start(store, soundcheck);
    let mut console = build_console(cfg, None)?;
    host.attach(&mut console)?;
    console.warm_up(WARM_UP_CYCLES);
    Ok(Standalone {
        host,
        console,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use x32_engine::graph::Port;
    use x32_engine::strip::tap;
    use x32_engine::EngineConfig;
    use x32_model::save_scene;

    fn rivers() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn")
    }

    fn cfg() -> ConsoleConfig {
        ConsoleConfig {
            engine: EngineConfig {
                workers: 1,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            ..ConsoleConfig::default()
        }
    }

    /// Rivers + virtual soundcheck: card in 28 reaches ch 24 "MD" (source In 28, recorded on
    /// card out 28); a `lines` override lands after the scene.
    #[test]
    fn standalone_rivers_soundcheck_and_lines() {
        let lines = ["/ch/01/mix/on OFF".to_string()];
        let recall = Recall {
            scene: Some(&rivers()),
            lines: &lines,
        };
        let mut s = standalone(&recall, true, cfg()).unwrap();
        assert!(s.report.as_ref().unwrap().rejected.is_empty());
        let r = s.host.report();
        assert_eq!((r.card_strips, r.soundcheck_strips), (32, 32), "{r:?}");
        s.console
            .cycle(|ch, b| b.fill(if ch == 27 { 0.5 } else { 0.0 }), |_, _| {});
        let p = Port::node(s.console.topology().inputs[23], tap::IN);
        assert!(s.console.port(p)[0].abs() > 0.1, "ch 24 hears card in 28");
        let p23 = Port::node(s.console.topology().inputs[22], tap::IN);
        assert_eq!(s.console.port(p23)[0], 0.0);
        let on = s
            .host
            .store()
            .schema()
            .lookup_param("/ch/01/mix/on")
            .unwrap();
        assert_eq!(s.host.store().get_raw(on), 0);
        assert!(standalone(&Recall::default(), false, cfg()).is_ok());
        let bad = Recall {
            scene: Some(Path::new("/nonexistent.scn")),
            lines: &[],
        };
        assert!(standalone(&bad, true, cfg()).is_err());
    }

    /// Virtual soundcheck never writes the store: the scene saves back byte-identically (REC
    /// included) after toggling it, with a console attached.
    #[test]
    fn soundcheck_never_changes_the_saved_scene() {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let (scene, _) = load_scene_file(&store, &rivers()).unwrap();
        let h = prep.start(Arc::new(store), true);
        let mut c = build_console(cfg(), None).unwrap();
        h.attach(&mut c).unwrap();
        for on in [false, true, false, true] {
            h.set_soundcheck(on);
            c.cycle(|ch, b| b.fill(if ch == 0 { 0.5 } else { 0.0 }), |_, _| {});
        }
        let text = std::fs::read_to_string(rivers()).unwrap();
        assert_eq!(save_scene(h.store(), &scene), text);
        assert!(text.contains("\n/config/routing REC\n"));
        assert_eq!(h.report().switch, "REC");
        h.detach(&mut c);
        assert!(load_scene_file(&h.store().clone(), Path::new("/nonexistent.scn")).is_err());
    }
}
