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
