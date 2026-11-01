//! One coherent console (X025): the daemon's single [`ParamStore`] (power-on state, then
//! `--scene`), shared by the OSC server (X012) and every audio session's [`Console`]
//! (`Console::attach_store`, X03A), plus live routing (X023) and virtual soundcheck.
//!
//! ```text
//!  X32-Edit --OSC--> ParamStore (Arc, one per daemon) --RT consumer--> Console params (RT)
//!  scene loads  -->      |  store hook: ChangeWatch, pred RoutingControl::affects_table,
//!                        |  wakes the routing thread after the bump
//!                        v
//!  x32-routing thread: RoutingControl::refresh (+ virtual soundcheck) --swap.rs--> RT routers
//! ```
//!
//! * [`ConsoleHost::prepare`] registers the store hook (before the store is shared);
//!   [`HostPrep::start`] spawns the `x32-routing` thread. A routing-affecting change from any
//!   thread (OSC set from X32-Edit, a scene load, a control command) bumps the watch and
//!   unparks the thread, which resolves and publishes the new table at once; the RT routers
//!   adopt it at the start of the next block. Resolving costs microseconds (~600 atomic loads).
//! * [`ConsoleHost::attach`] / [`ConsoleHost::detach`] bracket each audio session's console
//!   (built per driver session, rebuilt on a sample-rate change): the store's single RT
//!   consumer moves from the old console to the new one, and a fresh `RoutingControl` takes
//!   the new console's routing publisher and publishes before the first cycle.
//! * Virtual soundcheck (`x32_engine::routing::soundcheck`, default on, `--no-virtual-soundcheck`,
//!   control command `soundcheck on|off`): card in *N* plays into the strip whose source was
//!   recorded on card out *N* while `/config/routing` is `REC`. It is a property of the
//!   resolved table only; the store (and so a saved scene, `/config/routing` as X32-Edit sees
//!   it) is never written.
//!
//! Nothing here runs on the audio threads.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{JoinHandle, Thread};
use std::time::Duration;

use serde::Serialize;
use x32_blocks::assembly::link::LinkMirror;
use x32_engine::params::watch::ChangeWatch;
use x32_engine::routing::RoutingControl;
use x32_engine::topology::EXT_CARD_IN;
use x32_engine::Console;
use x32_model::{ParamId, ParamStore, RtConsumer};

/// Routing thread wake-up interval without changes (frees retired tables).
const IDLE: Duration = Duration::from_millis(250);

/// Routing state (`status.json` `routing`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RoutingReport {
    /// Virtual soundcheck on.
    pub virtual_soundcheck: bool,
    /// `/config/routing` as stored (`REC` / `PLAY`), unaffected by virtual soundcheck.
    pub switch: String,
    /// A console is attached (an audio session runs).
    pub attached: bool,
    /// Input strips (ch 1-32, aux 1-8) currently reading a card input (the DAW).
    pub card_strips: usize,
    /// Of those, strips fed from card in by virtual soundcheck.
    pub soundcheck_strips: usize,
    /// Routing tables published since start.
    pub published: u64,
}

struct State {
    routing: Option<RoutingControl>,
    /// The store's RT consumer between sessions.
    spare: Option<RtConsumer>,
    soundcheck: bool,
}

struct Shared {
    store: Arc<ParamStore>,
    state: Mutex<State>,
    stop: AtomicBool,
    published: AtomicU64,
    waker: Arc<OnceLock<Thread>>,
    switch: ParamId,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn refresh(&self, st: &mut State) {
        if let Some(rc) = st.routing.as_mut() {
            if rc.refresh(&self.store) {
                self.published.fetch_add(1, Relaxed);
            }
        }
    }
}

/// Stops and joins the routing thread when the last [`ConsoleHost`] clone is dropped.
struct Guard {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// The store hook is registered; [`HostPrep::start`] once the store is shared.
pub struct HostPrep {
    watch: ChangeWatch,
    waker: Arc<OnceLock<Thread>>,
    links: LinkMirror,
}

impl HostPrep {
    /// Start stereo-link mirroring (X035 [`LinkMirror`]) on the shared `store` as soon as it is
    /// shared, before the OSC server takes edits (also done by [`start`](Self::start)).
    pub fn shared(&self, store: &Arc<ParamStore>) {
        self.links.attach(store);
    }

    /// Start the routing thread for `store` (the store [`ConsoleHost::prepare`] was given).
    pub fn start(self, store: Arc<ParamStore>, soundcheck: bool) -> ConsoleHost {
        self.links.attach(&store);
        let s = store.schema();
        let switch = s
            .lookup_node("/config/routing")
            .and_then(|n| s.params_of(n).next())
            .expect("schema: /config/routing");
        let shared = Arc::new(Shared {
            store,
            state: Mutex::new(State {
                routing: None,
                spare: None,
                soundcheck,
            }),
            stop: AtomicBool::new(false),
            published: AtomicU64::new(0),
            waker: self.waker,
            switch,
        });
        let sh = shared.clone();
        let mut watch = self.watch;
        let thread = std::thread::Builder::new()
            .name("x32-routing".into())
            .spawn(move || {
                while !sh.stop.load(Relaxed) {
                    let changed = watch.take();
                    let mut st = sh.lock();
                    if changed {
                        sh.refresh(&mut st);
                    } else if let Some(rc) = st.routing.as_mut() {
                        rc.sender().collect();
                    }
                    drop(st);
                    // a change during the refresh unparked us already: no lost wake-up
                    std::thread::park_timeout(IDLE);
                }
            })
            .expect("spawn x32-routing thread");
        let _ = shared.waker.set(thread.thread().clone());
        ConsoleHost {
            shared: shared.clone(),
            _guard: Arc::new(Guard {
                shared,
                thread: Mutex::new(Some(thread)),
            }),
        }
    }
}

/// The daemon's console host (see the module docs). Cheap to clone.
#[derive(Clone)]
pub struct ConsoleHost {
    shared: Arc<Shared>,
    _guard: Arc<Guard>,
}

impl ConsoleHost {
    /// Register the routing watch on `store` (before it is shared, like the OSC attachment).
    pub fn prepare(store: &mut ParamStore) -> HostPrep {
        let affects = RoutingControl::affects_table();
        let waker: Arc<OnceLock<Thread>> = Arc::new(OnceLock::new());
        let w = waker.clone();
        let (watch, hook) = ChangeWatch::hook_then(
            move |c| affects.get(c.param as usize).copied().unwrap_or(false),
            move || {
                if let Some(t) = w.get() {
                    t.unpark();
                }
            },
        );
        store.add_hook(hook);
        // linked channel pairs keep their parameters equal, as on the console (X035)
        let links = LinkMirror::install(store);
        HostPrep {
            watch,
            waker,
            links,
        }
    }

    /// The shared parameter store.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn store(&self) -> &Arc<ParamStore> {
        &self.shared.store
    }

    /// Drive `console` from the store and publish its routing before its first cycle (control
    /// thread, before the console's RT thread starts). Errors are reported, the console still
    /// gets its routing.
    pub fn attach(&self, console: &mut Console) -> Result<(), String> {
        let sh = &self.shared;
        let mut st = sh.lock();
        let res = match st.spare.take() {
            Some(rx) => console.attach_store_consumer(&sh.store, rx),
            None => console.attach_store(&sh.store),
        }
        .map_err(|e| format!("attaching the parameter store: {e}"));
        if let Some(sender) = console.take_routing() {
            let mut rc = RoutingControl::new(console.topology().clone(), sender);
            rc.set_soundcheck(st.soundcheck);
            st.routing = Some(rc);
            sh.refresh(&mut st);
        }
        res
    }

    /// Take the store back from a console whose RT thread has ended (control thread).
    pub fn detach(&self, console: &mut Console) {
        let mut st = self.shared.lock();
        st.routing = None;
        if let Some(rx) = console.detach_store() {
            st.spare = Some(rx);
        }
    }

    /// Switch virtual soundcheck; the new table is published before this returns.
    pub fn set_soundcheck(&self, on: bool) -> String {
        let sh = &self.shared;
        let mut st = sh.lock();
        st.soundcheck = on;
        if let Some(rc) = st.routing.as_mut() {
            rc.set_soundcheck(on);
        }
        sh.refresh(&mut st);
        drop(st);
        self.summary()
    }

    /// Whether virtual soundcheck is on.
    pub fn soundcheck(&self) -> bool {
        self.shared.lock().soundcheck
    }

    /// Routing tables published so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn published(&self) -> u64 {
        self.shared.published.load(Relaxed)
    }

    /// One line for the control socket / log.
    pub fn summary(&self) -> String {
        let r = self.report();
        let mut s = format!(
            "virtual soundcheck {}, /config/routing {}",
            if r.virtual_soundcheck { "on" } else { "off" },
            r.switch
        );
        if r.attached {
            s.push_str(&format!(
                ", {} strips from card in ({} by virtual soundcheck)",
                r.card_strips, r.soundcheck_strips
            ));
        }
        s
    }

    /// Machine-readable state.
    pub fn report(&self) -> RoutingReport {
        let sh = &self.shared;
        let st = sh.lock();
        let mut r = RoutingReport {
            virtual_soundcheck: st.soundcheck,
            switch: if sh.store.get_raw(sh.switch) == 1 {
                "PLAY"
            } else {
                "REC"
            }
            .into(),
            published: sh.published.load(Relaxed),
            ..RoutingReport::default()
        };
        if let Some(rc) = &st.routing {
            r.attached = true;
            r.soundcheck_strips = rc.soundcheck_strips();
            r.card_strips = (0..x32_engine::routing::ROUTED_INPUTS)
                .filter_map(|i| rc.table().input(i))
                .filter(|e| (EXT_CARD_IN..EXT_CARD_IN + 32).contains(e))
                .count();
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, UdpSocket};
    use std::path::Path;
    use std::time::Instant;
    use x32_engine::graph::Port;
    use x32_engine::strip::tap;
    use x32_engine::topology::OUT_P16;
    use x32_engine::{ConsoleConfig, EngineConfig};
    use x32_model::save_scene;
    use x32_proto::{Arg, Message, ServerHandle};

    use crate::osc::{self, OscOptions};

    fn rivers_path() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn")
    }

    /// The daemon's wiring (main.rs): power-on store, host hook, OSC (loopback, ephemeral port)
    /// with Rivers loaded, routing thread.
    fn daemon(soundcheck: bool, with_osc: bool) -> (ConsoleHost, Option<ServerHandle>) {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let opts = OscOptions {
            enabled: with_osc,
            port: 0,
            bind: Ipv4Addr::LOCALHOST,
            ip: Some(Ipv4Addr::LOCALHOST),
            scene: Some(rivers_path()),
            fresh: true,
            autosave: None,
            ..OscOptions::default()
        };
        // own temp state dir (show library), never the user's
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = crate::persist::tests::tmp(&format!("host{n}"));
        let bank = x32_engine::meters::LevelBank::shared();
        let mut c = osc::start(&opts, &dir, store, &bank, &mut |_| {}).unwrap();
        (prep.start(c.store.clone(), soundcheck), c.server.take())
    }

    fn console() -> Console {
        Console::placeholder(ConsoleConfig {
            engine: EngineConfig {
                workers: 2,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            ..ConsoleConfig::default()
        })
        .unwrap()
    }

    /// One cycle with `v` on card in `card` (0-based) only.
    fn cycle(c: &mut Console, card: usize, v: f32) {
        c.cycle(|ch, b| b.fill(if ch == card { v } else { 0.0 }), |_, _| {});
    }

    fn ch_in(c: &Console, k: usize) -> f32 {
        c.port(Port::node(c.topology().inputs[k], tap::IN))[0]
    }

    fn p16(c: &Console, k: usize) -> f32 {
        c.port(Port::node(c.topology().output, (OUT_P16 + k) as u32))[0]
    }

    fn wait_published(h: &ConsoleHost, n: u64) -> Duration {
        let t0 = Instant::now();
        while h.published() < n {
            assert!(t0.elapsed() < Duration::from_secs(5), "no table published");
            std::hint::spin_loop();
        }
        t0.elapsed()
    }

    /// Acceptance 1: Rivers (REC as saved) + virtual soundcheck: card in N reaches the channel
    /// whose source was recorded on card out N. Card out 28 recorded AES50-B 28, which ch 24
    /// "MD" (source In 28) hears: card in 28 -> ch 24 -> P16 14 (`PRE+M`); card in 24 does not.
    #[test]
    fn rivers_soundcheck_card_in_reaches_recorded_channel() {
        let (h, _) = daemon(true, false);
        let mut c = console();
        h.attach(&mut c).unwrap();
        assert!(c.params().is_attached());
        let r = h.report();
        assert_eq!(
            (r.switch.as_str(), r.card_strips, r.soundcheck_strips),
            ("REC", 32, 32),
            "{r:?}"
        );
        for _ in 0..2 {
            cycle(&mut c, 27, 0.5);
        }
        assert_eq!(ch_in(&c, 23), 0.5, "ch 24 <- card in 28");
        assert_eq!(p16(&c, 13), 0.5, "P16 14 = ch 24 PRE+M");
        assert_eq!(p16(&c, 14), 0.0, "P16 15 = ch 23 (no tone on card 23)");
        cycle(&mut c, 23, 0.5);
        assert_eq!(ch_in(&c, 23), 0.0, "card in 24 is not ch 24's track");
        assert_eq!(ch_in(&c, 0), 0.0);
        cycle(&mut c, 0, 0.25);
        assert_eq!(ch_in(&c, 0), 0.25, "ch 1 <- card in 1");
        // off: the scene's REC routing (stage box, silent here)
        assert!(h
            .set_soundcheck(false)
            .starts_with("virtual soundcheck off"));
        cycle(&mut c, 27, 0.5);
        assert_eq!(ch_in(&c, 23), 0.0);
        assert_eq!(h.report().card_strips, 0);
        h.detach(&mut c);
    }

    /// Acceptance 2: an OSC set of `/config/routing` from a client (X32-Edit) changes the audio
    /// path: the routing thread publishes on the store hook and the very next block uses it.
    #[test]
    fn osc_routing_switch_changes_audio_within_a_block() {
        let (h, srv) = daemon(false, true);
        let srv = srv.unwrap();
        let mut c = console();
        h.attach(&mut c).unwrap();
        cycle(&mut c, 0, 0.5);
        assert_eq!(ch_in(&c, 0), 0.0, "REC as saved: card in 1 not heard");
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let send = |v: i32| {
            let m = Message::new("/config/routing", vec![Arg::Int(v)]);
            sock.send_to(&m.to_vec(), srv.local_addr()).unwrap();
        };
        let mut lat = Vec::new();
        for (v, want) in [(1, 0.5), (0, 0.0), (1, 0.5)] {
            let n = h.published();
            send(v);
            lat.push(wait_published(&h, n + 1));
            c.cycle(
                |ch, b| b.fill(if ch == 0 || ch == 27 { 0.5 } else { 0.0 }),
                |_, _| {},
            );
            assert_eq!(ch_in(&c, 0), want, "/config/routing {v}: next block");
            assert_eq!(ch_in(&c, 23), want, "ch 24 <- card 28 / AES50-B 28");
        }
        eprintln!("OSC set -> table published: {lat:?}");
        assert_eq!(h.report().switch, "PLAY");
        // a source change on one channel from X32-Edit, in PLAY: ch 1 <- In 02 = card 2
        let m = Message::new("/ch/01/config/source", vec![Arg::Int(2)]);
        let n = h.published();
        sock.send_to(&m.to_vec(), srv.local_addr()).unwrap();
        wait_published(&h, n + 1);
        c.cycle(|ch, b| b.fill(ch as f32), |_, _| {});
        assert_eq!(ch_in(&c, 0), 1.0);
        h.detach(&mut c);
        srv.stop();
    }

    /// Acceptance 3: virtual soundcheck never writes the store: the scene saves back
    /// byte-identically (REC included) after toggling it, with a console attached.
    #[test]
    fn soundcheck_never_changes_the_saved_scene() {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let (scene, _) = osc::load_scene_file(&store, &rivers_path()).unwrap();
        let h = prep.start(Arc::new(store), true);
        let mut c = console();
        h.attach(&mut c).unwrap();
        for on in [false, true, false, true] {
            h.set_soundcheck(on);
            cycle(&mut c, 0, 0.5);
        }
        let text = std::fs::read_to_string(rivers_path()).unwrap();
        assert_eq!(save_scene(h.store(), &scene), text);
        assert!(text.contains("\n/config/routing REC\n"));
        assert_eq!(h.report().switch, "REC");
        h.detach(&mut c);
    }

    /// A console rebuilt for a new sample rate takes over the store's RT consumer and gets the
    /// current routing before its first cycle; changes keep flowing to it.
    #[test]
    fn rebuilt_console_takes_over_store_and_routing() {
        let (h, _) = daemon(true, false);
        let mut a = console();
        h.attach(&mut a).unwrap();
        h.detach(&mut a);
        assert!(!a.params().is_attached());
        assert!(!h.report().attached);
        let mut b = console();
        h.attach(&mut b).unwrap();
        assert!(b.params().is_attached());
        cycle(&mut b, 27, 0.5);
        assert_eq!(ch_in(&b, 23), 0.5);
        // a routing change made with no console attached still lands on the next one
        h.detach(&mut b);
        h.store().apply_line("/ch/24/config/source 1", 0).unwrap(); // In 01
        let mut c = console();
        h.attach(&mut c).unwrap();
        cycle(&mut c, 0, 0.5);
        assert_eq!(ch_in(&c, 23), 0.5, "ch 24 <- In 01 <- card in 1");
        // an unattached store change wakes the thread without a console: no panic, no publish
        h.detach(&mut c);
        let n = h.published();
        h.store().apply_line("/config/routing PLAY", 0).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(h.published(), n);
    }
}
