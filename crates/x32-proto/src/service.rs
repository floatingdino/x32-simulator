//! The X32 OSC protocol logic, independent of sockets: [`Service::handle`] answers one
//! datagram, [`Service::tick`] produces the periodic traffic (subscription blobs, `/xremote`
//! change pushes). Spec: docs/research/protocol.md (X002); section numbers below refer to it.
//!
//! Semantics chosen where protocol.md is silent:
//! - A client is a source `ip:port`. Each gets an [`Origin`] for the store so its own sets are
//!   not pushed back to it (4.1); changes made by the simulator itself ([`ORIGIN_LOCAL`]) go to
//!   every `/xremote` client.
//! - `/xremote` table: up to [`ServiceConfig::max_xremote`] clients (the console's limit is 4;
//!   the default allows a few more tools next to X32-Edit); further registrations are ignored.
//! - Changes are coalesced per parameter (a burst of fader moves sends the latest value once per
//!   tick) and pushed as `<param path> ,<i|f|s> <value>`.
//! - Get of a node address answers all its fields in one message (`/ch/01/eq/1 ,ifff`, as
//!   Maillot's emulator). Unknown get/set addresses are ignored, like the console, except gets of
//!   the USB stick listing (`/-usb/dir/...`, `/-usb/path|title`), answered as an empty listing,
//!   and `/-ha/NN/index` (headamp of input NN from the routing). Other unanswered gets
//!   are logged to stderr once per path.
//! - `/node` of an unknown path answers `node ,s "/<path>\n"` so a Mixer -> PC sync never stalls
//!   (5.3).
//! - `/subscribe` streams the value every `50 ms x tf`; `/renew` matches a subscription by name
//!   with or without a leading `/`.
//! - Formatsubscribe blobs: ints/enums/bitsets as LE int32 raw values, floats as LE float32 OSC
//!   values (0..1), strings as 32-byte NUL-padded fields. Leaves the model does not know take 4
//!   zero bytes, or 32 when they are strings in X32-Edit's `hidden/states` layout (6.3) or end
//!   in `/name` (`/-usb/dir/NNN/name`). The leading LE int is the payload size including itself.
//! - `/copy /add /save /load /rename /delete` go to a [`Library`] (X015); without one they answer
//!   `,si <type> 0` (failure) so X32-Edit does not believe a save happened. Sets of `/-action/...`
//!   (`goscene`, `gocue`, `gosnippet`, `init*`) are passed to [`Library::action`] after the set.
//! - `/showdump` lists the cues that exist (number != 0, as X32-Edit's show writer) and the
//!   scenes and snippets with `hasdata`.
//! - Setting `/-stat/solosw/NN` updates `/-stat/solo` (any solo on), as the console does (9).
//! - Solo switch bookkeeping (X038, store-side so every client sees it): with `/config/solo
//!   exclusive` ON, switching a solo on switches every other one off (last solo wins);
//!   `followsel` ON selects (`/-stat/selidx`) the strip just soloed (switches 01-72);
//!   `followsolo` ON moves an active solo to the strip a client selects; `/-action/clearsolo`
//!   switches every solo off [I: follow semantics].

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use x32_model::queue::BoundedQueue;
use x32_model::{
    Addr, Change, NodeId, Origin, OscType, ParamId, ParamStore, SetError, ORIGIN_LOCAL,
};

use crate::meters::{meter_arg_count, meter_blob, parse_meter_path, MeterSource, ZeroMeters};
use crate::osc::{Arg, Message};

/// Lifetime of `/xremote` and every subscription without renewal (4.1).
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(10);
/// Firmware reported by `/xinfo` (X32-Edit 4.4.1 rejects < 4.05, 2.3).
pub const FIRMWARE: &str = "4.06";
/// Model reported by `/xinfo`.
pub const MODEL: &str = "X32";
/// Server version reported by `/info`.
pub const SERVER_VERSION: &str = "V2.07";
/// Server name reported by `/info`.
pub const SERVER_NAME: &str = "osc-server";
/// Base subscription period; `tf` multiplies it.
pub const TICK: Duration = Duration::from_millis(50);
/// Clients without `/xremote` or subscriptions are forgotten after this long.
const CLIENT_IDLE: Duration = Duration::from_secs(60);
/// Bound on the client table (spoofed sources cannot grow it without limit).
const MAX_CLIENTS: usize = 256;
/// Bound on `*` expansion in one formatsubscribe path.
const MAX_EXPAND: i32 = 512;

/// Leaves X32-Edit's `hidden/states` parser reads as 32-byte strings (6.3), whatever their model
/// type.
const STRING_LEAVES: [&str; 4] = [
    "/-usb/path",
    "/-usb/title",
    "/-stat/aes50/A",
    "/-stat/aes50/B",
];

/// What `/xinfo`, `/info` and `/status` report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Console name; also written to `/-prefs/name`, which the replies read live.
    pub name: String,
    pub ip: Ipv4Addr,
    pub model: String,
    pub firmware: String,
}

impl Default for Identity {
    fn default() -> Self {
        Identity {
            name: "X32-SIM".into(),
            ip: Ipv4Addr::LOCALHOST,
            model: MODEL.into(),
            firmware: FIRMWARE.into(),
        }
    }
}

/// Library and scene commands (`/copy /add /save /load /rename /delete`, 8) and the show
/// actions of `/-action` (9); implemented by the daemon's show library (X015).
pub trait Library: Send + Sync {
    /// Run `cmd` (`/save`, ...) with the request's arguments; `origin` identifies the client for
    /// store changes. Returns success.
    fn command(&self, cmd: &str, args: &[Arg], origin: Origin) -> bool;

    /// A client set `/-action/<action>` (`goscene`, `gocue`, `gosnippet`, `initshow`, ...); the
    /// parameter already holds `value` (the raw step). Called after the set, on the receive
    /// thread.
    fn action(&self, action: &str, value: i32, origin: Origin) {
        let _ = (action, value, origin);
    }
}

/// Tunables.
#[derive(Clone)]
pub struct ServiceConfig {
    pub lifetime: Duration,
    pub max_xremote: usize,
    pub meters: Arc<dyn MeterSource>,
    pub library: Option<Arc<dyn Library>>,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        ServiceConfig {
            lifetime: DEFAULT_LIFETIME,
            max_xremote: 8,
            meters: Arc::new(ZeroMeters),
            library: None,
        }
    }
}

impl std::fmt::Debug for ServiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceConfig")
            .field("lifetime", &self.lifetime)
            .field("max_xremote", &self.max_xremote)
            .field("library", &self.library.is_some())
            .finish()
    }
}

// ------------------------------------------------------------------------------ change feed

/// Store-change feed for `/xremote` pushes. The store hook is allocation-free and lock-free
/// (bounded coalescing queue, as the store's own RT queue): setters never block on the network.
pub struct ChangeFeed {
    queue: BoundedQueue<u16>,
    dirty: Box<[AtomicBool]>,
    origin: Box<[AtomicU32]>,
    /// Whether any `/xremote` client is live (no queueing otherwise).
    active: AtomicBool,
}

impl ChangeFeed {
    /// Register the feed's hook on `store` (before the store is shared).
    pub fn attach(store: &mut ParamStore) -> Arc<ChangeFeed> {
        let n = store.schema().param_count();
        let feed = Arc::new(ChangeFeed {
            queue: BoundedQueue::new(n),
            dirty: (0..n).map(|_| AtomicBool::new(false)).collect(),
            origin: (0..n).map(|_| AtomicU32::new(0)).collect(),
            active: AtomicBool::new(false),
        });
        let f = feed.clone();
        store.add_hook(Box::new(move |c: &Change| f.push(c)));
        feed
    }

    fn push(&self, c: &Change) {
        if !self.active.load(Relaxed) {
            return;
        }
        let i = c.param as usize;
        self.origin[i].store(c.origin, Release);
        if !self.dirty[i].swap(true, AcqRel) {
            // capacity == param count and each id is queued at most once: cannot fail
            let _ = self.queue.push(c.param);
        }
    }

    fn pop(&self) -> Option<(ParamId, Origin)> {
        let id = self.queue.pop()?;
        self.dirty[id as usize].store(false, Release);
        Some((ParamId(id), self.origin[id as usize].load(Acquire)))
    }
}

// ------------------------------------------------------------------------------ state

/// One outgoing datagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub to: SocketAddr,
    pub data: Vec<u8>,
}

struct Client {
    origin: Origin,
    xremote_until: Option<Instant>,
    last_seen: Instant,
}

#[derive(Clone, Copy, Debug)]
enum Field {
    /// A model parameter, typed at send time.
    Param(ParamId),
    /// A string parameter as a 32-byte field.
    Str(ParamId),
    /// Unknown leaf: this many zero bytes.
    Pad(usize),
}

enum SubKind {
    /// `/subscribe`: the value of a path.
    Value(String),
    /// `/formatsubscribe`: a blob of fields.
    Format(Vec<Field>),
    /// `/meters`, `/batchsubscribe`: a meter blob.
    Meter { n: usize, args: [i32; 2] },
}

struct Sub {
    peer: SocketAddr,
    /// Reply address (alias) as requested.
    name: String,
    kind: SubKind,
    interval: Duration,
    next: Instant,
    expires: Instant,
}

#[derive(Default)]
struct State {
    clients: HashMap<SocketAddr, Client>,
    next_origin: Origin,
    subs: Vec<Sub>,
    /// Get paths already logged as unanswered.
    unanswered: std::collections::HashSet<String>,
}

impl State {
    fn client(&mut self, from: SocketAddr, now: Instant) -> &mut Client {
        if !self.clients.contains_key(&from) && self.clients.len() >= MAX_CLIENTS {
            self.prune(now, Duration::ZERO);
        }
        let next = &mut self.next_origin;
        let c = self.clients.entry(from).or_insert_with(|| {
            *next = next.wrapping_add(1).max(1);
            Client {
                origin: *next,
                xremote_until: None,
                last_seen: now,
            }
        });
        c.last_seen = now;
        c
    }

    /// Forget clients idle for `idle` without live `/xremote` or subscriptions.
    fn prune(&mut self, now: Instant, idle: Duration) {
        let subs = &self.subs;
        self.clients.retain(|a, c| {
            c.xremote_until.is_some_and(|t| t > now)
                || subs.iter().any(|s| s.peer == *a)
                || now.duration_since(c.last_seen) < idle
        });
    }

    fn live_xremote(&self, now: Instant) -> impl Iterator<Item = (SocketAddr, Origin)> + '_ {
        self.clients
            .iter()
            .filter(move |(_, c)| c.xremote_until.is_some_and(|t| t > now))
            .map(|(a, c)| (*a, c.origin))
    }

    fn add_sub(&mut self, sub: Sub) {
        let key = norm(&sub.name);
        self.subs
            .retain(|s| !(s.peer == sub.peer && norm(&s.name) == key));
        self.subs.push(sub);
    }
}

fn norm(name: &str) -> &str {
    name.trim_start_matches('/')
}

/// `tf` -> interval (`50 ms x tf`, tf outside 1..=99 means 1; 6.1).
pub fn interval(tf: i32) -> Duration {
    TICK * if (1..=99).contains(&tf) { tf as u32 } else { 1 }
}

/// Expand the first run of `*` in `path` over `i0..=i1`, zero-padded to the run's length
/// (`/ch/**/mix/on`, 6, 9 -> `/ch/06/mix/on` .. `/ch/09/mix/on`). Paths without `*` are
/// returned as they are.
pub fn expand_stars(path: &str, i0: i32, i1: i32) -> Vec<String> {
    let Some(start) = path.find('*') else {
        return vec![path.to_owned()];
    };
    let k = path[start..].bytes().take_while(|&b| b == b'*').count();
    let lo = i0.min(i1).max(0);
    let hi = i0.max(i1).min(lo + MAX_EXPAND - 1);
    (lo..=hi)
        .map(|i| format!("{}{:0k$}{}", &path[..start], i, &path[start + k..]))
        .collect()
}

// ------------------------------------------------------------------------------ service

/// Parameters of the solo switch bookkeeping (X038).
struct SoloCfg {
    exclusive: ParamId,
    followsel: ParamId,
    followsolo: ParamId,
    selidx: ParamId,
    clearsolo: ParamId,
}

/// The protocol state machine. Shared by the receive and tick threads.
pub struct Service {
    store: Arc<ParamStore>,
    ident: Identity,
    cfg: ServiceConfig,
    feed: Arc<ChangeFeed>,
    state: Mutex<State>,
    name_param: Option<ParamId>,
    solo_param: Option<ParamId>,
    solosw_node: Option<NodeId>,
    solo_cfg: Option<SoloCfg>,
    action_node: Option<NodeId>,
    show_node: Option<NodeId>,
    /// `/-show/showfile/{cue,scene,snippet}/NNN` nodes, in that order.
    show_items: Vec<NodeId>,
}

impl Service {
    /// `feed` must come from [`ChangeFeed::attach`] on the same store. Writes `ident.name` to
    /// `/-prefs/name` and the firmware to an empty `/-show/showfile/show/version`.
    pub fn new(
        store: Arc<ParamStore>,
        feed: Arc<ChangeFeed>,
        ident: Identity,
        cfg: ServiceConfig,
    ) -> Service {
        let s = store.schema();
        let name_param = s.lookup_param("/-prefs/name");
        if let Some(p) = name_param {
            if !ident.name.is_empty() {
                let _ = store.set_str(p, &ident.name, ORIGIN_LOCAL);
            }
        }
        if let Some(p) = s.lookup_param("/-show/showfile/show/version") {
            if store.with_str(p, |v| v.is_empty()) == Some(true) {
                let _ = store.set_str(p, &ident.firmware, ORIGIN_LOCAL);
            }
        }
        let show_items = ["cue", "scene", "snippet"]
            .iter()
            .flat_map(|k| {
                let prefix = format!("/-show/showfile/{k}/");
                s.nodes()
                    .filter(move |&n| s.path(n).starts_with(&prefix))
                    .collect::<Vec<_>>()
            })
            .collect();
        Service {
            name_param,
            solo_param: s.lookup_param("/-stat/solo"),
            solosw_node: s.lookup_node("/-stat/solosw"),
            solo_cfg: (|| {
                Some(SoloCfg {
                    exclusive: s.lookup_param("/config/solo/exclusive")?,
                    followsel: s.lookup_param("/config/solo/followsel")?,
                    followsolo: s.lookup_param("/config/solo/followsolo")?,
                    selidx: s.lookup_param("/-stat/selidx")?,
                    clearsolo: s.lookup_param("/-action/clearsolo")?,
                })
            })(),
            action_node: s.lookup_node("/-action"),
            show_node: s.lookup_node("/-show/showfile/show"),
            show_items,
            store,
            ident,
            cfg,
            feed,
            state: Mutex::new(State::default()),
        }
    }

    pub fn store(&self) -> &Arc<ParamStore> {
        &self.store
    }

    pub fn identity(&self) -> &Identity {
        &self.ident
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Number of live `/xremote` clients.
    pub fn xremote_clients(&self, now: Instant) -> usize {
        self.lock().live_xremote(now).count()
    }

    /// Number of live subscriptions (all clients).
    pub fn subscriptions(&self, now: Instant) -> usize {
        self.lock().subs.iter().filter(|s| s.expires > now).count()
    }

    /// The console name (`/-prefs/name`, falling back to the configured one).
    pub fn name(&self) -> String {
        self.name_param
            .and_then(|p| self.store.with_str(p, |s| s.to_owned()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.ident.name.clone())
    }

    // ---- request handling -------------------------------------------------------------

    /// Handle one datagram from `from`; replies are appended to `out`.
    pub fn handle(&self, pkt: &[u8], from: SocketAddr, now: Instant, out: &mut Vec<Packet>) {
        let Ok(msg) = Message::decode(pkt) else {
            return;
        };
        let origin = self.lock().client(from, now).origin;
        let mut replies: Vec<Vec<u8>> = Vec::new();
        let mut reply = |m: Message| replies.push(m.to_vec());
        let a = &msg.args;
        match msg.addr.as_str() {
            "/xinfo" => reply(Message::new(
                "/xinfo",
                vec![
                    s(self.ident.ip.to_string()),
                    s(self.name()),
                    s(&self.ident.model),
                    s(&self.ident.firmware),
                ],
            )),
            "/info" => reply(Message::new(
                "/info",
                vec![
                    s(SERVER_VERSION),
                    s(SERVER_NAME),
                    s(&self.ident.model),
                    s(&self.ident.firmware),
                ],
            )),
            "/status" => reply(Message::new(
                "/status",
                vec![s("active"), s(self.ident.ip.to_string()), s(self.name())],
            )),
            "/xremote" | "/xremotenfb" => self.xremote(from, now),
            "/node" => {
                if let Some(Arg::Str(p)) = a.first() {
                    reply(Message::new("node", vec![Arg::Str(self.node_text(p))]));
                }
            }
            "/" => {
                if let Some(Arg::Str(line)) = a.first() {
                    let line = line.trim();
                    let r = if line.starts_with('/') {
                        self.store.apply_line(line, origin)
                    } else {
                        self.store.apply_line(&format!("/{line}"), origin)
                    };
                    self.after_line(line, matches!(r, Ok(n) if n > 0), origin);
                    // the console echoes `/` back to the sender (flow control, 5.2)
                    replies.push(pkt.to_vec());
                }
            }
            "/showdump" => {
                for line in self.showdump() {
                    reply(Message::new("node", vec![Arg::Str(line)]));
                }
            }
            "/subscribe" => self.subscribe(from, a, now),
            "/formatsubscribe" => self.formatsubscribe(from, a, now),
            "/batchsubscribe" => self.batchsubscribe(from, a, now),
            "/meters" => self.meters(from, a, now),
            "/renew" => self.renew(from, a.first(), now),
            "/unsubscribe" => self.unsubscribe(from, a.first()),
            "/copy" | "/add" | "/save" | "/load" | "/rename" | "/delete" => {
                let kind = match a.first() {
                    Some(Arg::Str(k)) => k.clone(),
                    _ => String::new(),
                };
                let ok = self
                    .cfg
                    .library
                    .as_ref()
                    .is_some_and(|l| l.command(&msg.addr, a, origin));
                reply(Message::new(
                    msg.addr.clone(),
                    vec![Arg::Str(kind), Arg::Int(ok as i32)],
                ));
            }
            path if a.is_empty() => {
                let m = self.value_message(path);
                if let Some(m) = m
                    .or_else(|| usb_listing(path))
                    .or_else(|| self.headamp_index(path))
                {
                    reply(m);
                } else {
                    self.note_unanswered(path);
                }
            }
            path => self.set(path, a, origin),
        }
        out.extend(replies.into_iter().map(|data| Packet { to: from, data }));
    }

    fn xremote(&self, from: SocketAddr, now: Instant) {
        let mut st = self.lock();
        let live = st.live_xremote(now).filter(|(a, _)| *a != from).count();
        let c = st.client(from, now);
        if c.xremote_until.is_some_and(|t| t > now) || live < self.cfg.max_xremote {
            c.xremote_until = Some(now + self.cfg.lifetime);
            self.feed.active.store(true, Relaxed);
        }
    }

    /// Reply to `/-ha/NN/index`: the headamp feeding input NN (00-31 routed inputs, 32-39 aux
    /// ins), -1 for none.
    fn headamp_index(&self, path: &str) -> Option<Message> {
        let n: usize = path
            .strip_prefix("/-ha/")?
            .strip_suffix("/index")?
            .parse()
            .ok()?;
        let v = match n {
            0..=31 => x32_model::input_headamp(&self.store, n + 1).map_or(-1, i32::from),
            // ponytail: aux ins report no headamp; aux routed from AES50 would have one
            32..=39 => -1,
            _ => return None,
        };
        Some(Message::new(path, vec![Arg::Int(v)]))
    }

    /// Log a get nobody answers, once per path (a remote app's sync may wait for it; the daemon's
    /// stderr is its log). Bounded like the client table.
    fn note_unanswered(&self, path: &str) {
        let mut st = self.lock();
        if st.unanswered.len() < MAX_CLIENTS && st.unanswered.insert(path.to_string()) {
            eprintln!("osc: no reply for get {path}");
        }
    }

    /// Text of a `/node` reply: `/<path> <values>\n` (5.3).
    pub fn node_text(&self, req: &str) -> String {
        let req = req.trim().trim_end_matches('/');
        let mut t = String::with_capacity(64);
        if !req.starts_with('/') {
            t.push('/');
        }
        t.push_str(req);
        let mut line = String::with_capacity(128);
        let ok = match self.store.lookup(&t) {
            Some(Addr::Node(n)) => self.store.format_node_line(n, &mut line).is_ok(),
            Some(Addr::Param(p)) => self.store.format_param_line(p, &mut line).is_ok(),
            None => false,
        };
        if !ok {
            line = t;
        }
        line.push('\n');
        line
    }

    /// `/showdump` lines (5.4): the show header, then every cue, scene and snippet that exists.
    pub fn showdump(&self) -> Vec<String> {
        let st = &*self.store;
        let mut lines = Vec::new();
        let mut push = |n: NodeId| {
            let mut l = String::new();
            if st.format_node_line(n, &mut l).is_ok() {
                l.push('\n');
                lines.push(l);
            }
        };
        if let Some(n) = self.show_node {
            push(n);
        }
        let sc = st.schema();
        for &n in &self.show_items {
            let path = sc.path(n);
            let exists = if path.starts_with("/-show/showfile/cue/") {
                // a cue exists when it has a number (x32_model::show::cue_exists)
                sc.params_of(n).next().is_some_and(|p| st.get_raw(p) != 0)
            } else {
                sc.params_of(n)
                    .find(|&p| sc.field_name(p) == "hasdata")
                    .is_some_and(|p| st.get_raw(p) != 0)
            };
            if exists {
                push(n);
            }
        }
        lines
    }

    // ---- get / set ----------------------------------------------------------------------

    /// OSC argument of one parameter's current value.
    pub fn param_arg(&self, id: ParamId) -> Arg {
        match self.store.def(id).osc_type() {
            OscType::Int => Arg::Int(self.store.get_raw(id)),
            OscType::Float => Arg::Float(self.store.get_osc_float(id)),
            OscType::Str => Arg::Str(
                self.store
                    .with_str(id, |s| s.to_owned())
                    .unwrap_or_default(),
            ),
        }
    }

    fn param_message(&self, id: ParamId) -> Message {
        let mut path = String::with_capacity(32);
        let _ = self.store.schema().write_param_path(id, &mut path);
        Message::new(path, vec![self.param_arg(id)])
    }

    /// Reply to a get of `path` (a parameter, or a node with all its fields).
    pub fn value_message(&self, path: &str) -> Option<Message> {
        Some(match self.store.lookup(path)? {
            Addr::Param(p) => Message::new(path, vec![self.param_arg(p)]),
            Addr::Node(n) => Message::new(
                path,
                self.store
                    .schema()
                    .params_of(n)
                    .map(|p| self.param_arg(p))
                    .collect(),
            ),
        })
    }

    fn set_arg(&self, id: ParamId, arg: &Arg, origin: Origin) -> Result<bool, SetError> {
        let st = &*self.store;
        match arg {
            Arg::Int(i) => st.set_osc_int(id, *i, origin),
            Arg::Float(f) => st.set_osc_float(id, *f, origin),
            Arg::Str(t) if st.def(id).osc_type() == OscType::Str => st.set_str(id, t, origin),
            Arg::Str(t) => st.set_token(id, t, origin),
            Arg::Blob(_) => Err(SetError::TypeMismatch),
        }
    }

    fn set(&self, path: &str, args: &[Arg], origin: Origin) {
        let sc = self.store.schema();
        match self.store.lookup(path) {
            Some(Addr::Param(p)) => {
                if self.set_arg(p, &args[0], origin).is_ok() {
                    self.after_param(p, origin);
                }
                self.after_set(sc.param_node(p));
            }
            Some(Addr::Node(n)) => {
                for (p, arg) in sc.params_of(n).zip(args) {
                    let _ = self.set_arg(p, arg, origin);
                }
                self.after_set(n);
            }
            None => {}
        }
    }

    fn after_line(&self, line: &str, applied: bool, origin: Origin) {
        let path = line.split_ascii_whitespace().next().unwrap_or("");
        let path = path.strip_prefix('/').unwrap_or(path);
        if let Some(n) = self.store.schema().lookup_node(&format!("/{path}")) {
            self.after_set(n);
        } else if let Some(p) = self.store.schema().lookup_param(&format!("/{path}")) {
            if applied {
                self.after_param(p, origin);
            }
            self.after_set(self.store.schema().param_node(p));
        }
    }

    /// Solo switch bookkeeping (module docs) after a client set parameter `p`.
    fn solo_logic(&self, p: ParamId) {
        let (Some(cfg), Some(sw)) = (&self.solo_cfg, self.solosw_node) else {
            return;
        };
        let st = &*self.store;
        let sc = st.schema();
        let on = |q: ParamId| st.get_raw(q) != 0;
        let set = |q: ParamId, v: i32| {
            let _ = st.set_raw(q, v, ORIGIN_LOCAL);
        };
        if sc.param_node(p) == sw && on(p) {
            let mut idx = None;
            for (k, q) in sc.params_of(sw).enumerate() {
                if q == p {
                    idx = Some(k);
                } else if on(cfg.exclusive) && on(q) {
                    set(q, 0);
                }
            }
            if let Some(k) = idx.filter(|&k| k < 72) {
                if on(cfg.followsel) {
                    set(cfg.selidx, k as i32);
                }
            }
        } else if p == cfg.clearsolo {
            for q in sc.params_of(sw) {
                if on(q) {
                    set(q, 0);
                }
            }
            self.after_set(sw);
        } else if p == cfg.selidx && on(cfg.followsolo) && sc.params_of(sw).any(on) {
            let sel = st.get_raw(cfg.selidx).max(0) as usize;
            for (k, q) in sc.params_of(sw).enumerate() {
                set(q, (k == sel) as i32);
            }
            self.after_set(sw);
        }
    }

    /// Pass a set of `/-action/<x>` (by parameter) to the library.
    fn after_param(&self, p: ParamId, origin: Origin) {
        self.solo_logic(p);
        let sc = self.store.schema();
        if Some(sc.param_node(p)) != self.action_node {
            return;
        }
        if let Some(lib) = &self.cfg.library {
            lib.action(sc.field_name(p), self.store.get_raw(p), origin);
        }
    }

    /// Derived state the console maintains itself.
    fn after_set(&self, node: NodeId) {
        if Some(node) == self.solosw_node {
            if let Some(solo) = self.solo_param {
                let any = self
                    .store
                    .schema()
                    .params_of(node)
                    .any(|p| self.store.get_raw(p) != 0);
                let _ = self.store.set_raw(solo, any as i32, ORIGIN_LOCAL);
            }
        }
    }

    // ---- subscriptions ------------------------------------------------------------------

    fn new_sub(&self, peer: SocketAddr, name: &str, kind: SubKind, tf: i32, now: Instant) {
        let sub = Sub {
            peer,
            name: name.to_owned(),
            kind,
            interval: interval(tf),
            next: now,
            expires: now + self.cfg.lifetime,
        };
        self.lock().add_sub(sub);
    }

    /// `/subscribe ,s[i] <path> [tf]`
    fn subscribe(&self, from: SocketAddr, a: &[Arg], now: Instant) {
        let Some(Arg::Str(path)) = a.first() else {
            return;
        };
        let tf = match a.get(1) {
            Some(Arg::Int(t)) => *t,
            _ => 1,
        };
        if self.store.lookup(path).is_some() {
            self.new_sub(from, path, SubKind::Value(path.clone()), tf, now);
        }
    }

    /// `/formatsubscribe ,s s.. iii <alias> <paths> <i0> <i1> <tf>`
    fn formatsubscribe(&self, from: SocketAddr, a: &[Arg], now: Instant) {
        let Some(Arg::Str(alias)) = a.first() else {
            return;
        };
        let paths: Vec<&str> = a[1..]
            .iter()
            .filter_map(|x| match x {
                Arg::Str(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        let ints = ints_of(&a[1..]);
        let (i0, i1, tf) = (
            ints.first().copied().unwrap_or(0),
            ints.get(1).copied().unwrap_or(0),
            ints.get(2).copied().unwrap_or(1),
        );
        let fields = paths
            .iter()
            .flat_map(|p| expand_stars(p, i0, i1))
            .map(|p| self.field(&p))
            .collect();
        self.new_sub(from, alias, SubKind::Format(fields), tf, now);
    }

    fn field(&self, path: &str) -> Field {
        let forced_str = STRING_LEAVES.contains(&path);
        match self.store.lookup(path) {
            Some(Addr::Param(p)) if self.store.def(p).osc_type() == OscType::Str => Field::Str(p),
            Some(Addr::Param(_)) if forced_str => Field::Pad(32),
            Some(Addr::Param(p)) => Field::Param(p),
            _ if forced_str || path.ends_with("/name") => Field::Pad(32),
            _ => Field::Pad(4),
        }
    }

    /// `/batchsubscribe ,ssiii <alias> /meters/N <a> <b> <tf>`
    fn batchsubscribe(&self, from: SocketAddr, a: &[Arg], now: Instant) {
        let (Some(Arg::Str(alias)), Some(Arg::Str(meter))) = (a.first(), a.get(1)) else {
            return;
        };
        let Some(n) = parse_meter_path(meter) else {
            return;
        };
        let ints = ints_of(&a[2..]);
        let args = [
            ints.first().copied().unwrap_or(0),
            ints.get(1).copied().unwrap_or(0),
        ];
        let tf = ints.get(2).copied().unwrap_or(1);
        self.new_sub(from, alias, SubKind::Meter { n, args }, tf, now);
    }

    /// `/meters ,s[i..] /meters/N [args] [tf]`
    fn meters(&self, from: SocketAddr, a: &[Arg], now: Instant) {
        let Some(Arg::Str(meter)) = a.first() else {
            return;
        };
        let Some(n) = parse_meter_path(meter) else {
            return;
        };
        let ints = ints_of(&a[1..]);
        let k = meter_arg_count(n);
        let mut args = [0; 2];
        for (d, v) in args.iter_mut().zip(ints.iter().take(k)) {
            *d = *v;
        }
        let tf = ints.get(k).copied().unwrap_or(1);
        self.new_sub(from, meter, SubKind::Meter { n, args }, tf, now);
    }

    fn renew(&self, from: SocketAddr, name: Option<&Arg>, now: Instant) {
        let name = match name {
            Some(Arg::Str(n)) => Some(norm(n)),
            _ => None,
        };
        let until = now + self.cfg.lifetime;
        for s in self.lock().subs.iter_mut() {
            if s.peer == from && s.expires > now && name.is_none_or(|n| norm(&s.name) == n) {
                s.expires = until;
            }
        }
    }

    fn unsubscribe(&self, from: SocketAddr, name: Option<&Arg>) {
        let mut st = self.lock();
        match name {
            Some(Arg::Str(n)) => {
                let n = norm(n);
                st.subs.retain(|s| !(s.peer == from && norm(&s.name) == n));
            }
            _ => {
                // X32-Edit sends a bare /unsubscribe on quit: drop the client (4.1)
                st.subs.retain(|s| s.peer != from);
                if let Some(c) = st.clients.get_mut(&from) {
                    c.xremote_until = None;
                }
            }
        }
    }

    fn sub_packet(&self, sub: &Sub) -> Option<Vec<u8>> {
        let blob = match &sub.kind {
            SubKind::Value(path) => {
                let m = self.value_message(path)?;
                return Some(m.to_vec());
            }
            SubKind::Meter { n, args } => meter_blob(&*self.cfg.meters, *n, *args),
            SubKind::Format(fields) => self.format_blob(fields),
        };
        Some(Message::new(sub.name.clone(), vec![Arg::Blob(blob)]).to_vec())
    }

    fn format_blob(&self, fields: &[Field]) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        for f in fields {
            match *f {
                Field::Param(p) => match self.param_arg(p) {
                    Arg::Float(x) => b.extend_from_slice(&x.to_le_bytes()),
                    Arg::Int(i) => b.extend_from_slice(&i.to_le_bytes()),
                    _ => b.extend_from_slice(&[0; 4]),
                },
                Field::Str(p) => {
                    let start = b.len();
                    b.resize(start + 32, 0);
                    self.store.with_str(p, |s| {
                        let n = s.len().min(31);
                        b[start..start + n].copy_from_slice(&s.as_bytes()[..n]);
                    });
                }
                Field::Pad(n) => b.resize(b.len() + n, 0),
            }
        }
        let len = b.len() as i32;
        b[..4].copy_from_slice(&len.to_le_bytes());
        b
    }

    // ---- periodic -------------------------------------------------------------------------

    /// Expire `/xremote` and subscriptions, emit due subscription packets and push store changes
    /// to the `/xremote` clients. Call every few milliseconds.
    pub fn tick(&self, now: Instant, out: &mut Vec<Packet>) {
        let live: Vec<(SocketAddr, Origin)> = {
            let mut st = self.lock();
            st.subs.retain(|s| s.expires > now);
            st.prune(now, CLIENT_IDLE);
            for s in st.subs.iter_mut() {
                if s.next > now {
                    continue;
                }
                if let Some(data) = self.sub_packet(s) {
                    out.push(Packet { to: s.peer, data });
                }
                s.next = (s.next + s.interval).max(now);
            }
            let live: Vec<_> = st.live_xremote(now).collect();
            self.feed.active.store(!live.is_empty(), Relaxed);
            live
        };
        while let Some((id, origin)) = self.feed.pop() {
            if live.iter().all(|&(_, o)| o == origin) {
                continue;
            }
            let data = self.param_message(id).to_vec();
            for &(to, o) in &live {
                if o != origin {
                    out.push(Packet {
                        to,
                        data: data.clone(),
                    });
                }
            }
        }
    }
}

fn s(v: impl Into<String>) -> Arg {
    Arg::Str(v.into())
}

/// Get of a USB stick listing leaf the model does not hold: an empty listing (`/-usb/dir/NNN/name`,
/// `/-usb/path`, `/-usb/title` -> `""`, `/-usb/dir/dirpos|maxpos` -> 0). Remote apps that sync the
/// listing (Mixing Station) wait for these replies, so silence fails their sync.
fn usb_listing(path: &str) -> Option<Message> {
    let rest = path.strip_prefix("/-usb/")?;
    let arg = match rest {
        "path" | "title" => Arg::Str(String::new()),
        "dir/dirpos" | "dir/maxpos" => Arg::Int(0),
        _ => {
            let n = rest.strip_prefix("dir/")?.strip_suffix("/name")?;
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Arg::Str(String::new())
        }
    };
    Some(Message::new(path, vec![arg]))
}

fn ints_of(a: &[Arg]) -> Vec<i32> {
    a.iter()
        .filter_map(|x| match x {
            Arg::Int(i) => Some(*i),
            // be lenient: a float where an int belongs
            Arg::Float(f) => Some(*f as i32),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svc() -> Service {
        let mut st = ParamStore::new();
        let feed = ChangeFeed::attach(&mut st);
        Service::new(
            Arc::new(st),
            feed,
            Identity::default(),
            ServiceConfig::default(),
        )
    }

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    fn req(svc: &Service, from: u16, m: Message, now: Instant) -> Vec<Message> {
        let mut out = Vec::new();
        svc.handle(&m.to_vec(), addr(from), now, &mut out);
        out.iter()
            .map(|p| Message::decode(&p.data).unwrap())
            .collect()
    }

    #[test]
    fn star_expansion() {
        assert_eq!(
            expand_stars("/ch/**/mix/on", 6, 9),
            [
                "/ch/06/mix/on",
                "/ch/07/mix/on",
                "/ch/08/mix/on",
                "/ch/09/mix/on"
            ]
        );
        assert_eq!(
            expand_stars("/-usb/dir/***/name", 2, 2),
            ["/-usb/dir/002/name"]
        );
        assert_eq!(expand_stars("/dca/*/on", 1, 8).len(), 8);
        assert_eq!(expand_stars("/x", 1, 8), ["/x"]);
        assert_eq!(
            expand_stars("/x/**", 0, i32::MAX).len(),
            MAX_EXPAND as usize
        );
        assert_eq!(interval(4), Duration::from_millis(200));
        assert_eq!(interval(0), TICK);
        assert_eq!(interval(100), TICK);
    }

    #[test]
    fn hidden_states_is_204_bytes() {
        let svc = svc();
        let paths = [
            "/-stat/tape/state",
            "/-usb/path",
            "/-usb/title",
            "/-stat/tape/etime",
            "/-stat/tape/rtime",
            "/-stat/aes50/state",
            "/-stat/aes50/A",
            "/-stat/aes50/B",
            "/-show/prepos/current",
            "/-stat/usbmounted",
            "/-usb/dir/dirpos",
            "/-usb/dir/maxpos",
            "/-stat/xcardtype",
            "/-stat/xcardsync",
            "/-stat/rtasource",
            "/-stat/talk/A",
            "/-stat/talk/B",
            "/-stat/osc/on",
            "/-stat/keysolo",
            "/-stat/urec/state",
            "/-stat/urec/etime",
            "/-stat/urec/rtime",
        ];
        let fields: Vec<_> = paths.iter().map(|p| svc.field(p)).collect();
        let b = svc.format_blob(&fields);
        assert_eq!(b.len(), 204);
        assert_eq!(i32::from_le_bytes(b[..4].try_into().unwrap()), 204);
    }

    #[test]
    fn node_text_and_unknown() {
        let svc = svc();
        assert!(svc
            .node_text("ch/01/config")
            .starts_with("/ch/01/config \""));
        assert!(svc
            .node_text("/ch/01/mix/fader")
            .starts_with("/ch/01/mix/fader "));
        assert_eq!(svc.node_text("no/such/node"), "/no/such/node\n");
        assert!(svc.node_text("-prefs").ends_with('\n'));
    }

    #[test]
    fn usb_directory_gets_are_answered() {
        // Mixing Station's sync waits for /-usb/dir/NNN/name and fails without a reply; the
        // simulator has no USB stick listing, so it answers an empty one.
        let svc = svc();
        let t = Instant::now();
        let get = |p: &str| req(&svc, 1, Message::new(p, vec![]), t);
        for p in [
            "/-usb/dir/046/name",
            "/-usb/dir/111/name",
            "/-usb/path",
            "/-usb/title",
        ] {
            assert_eq!(
                get(p),
                [Message::new(p, vec![Arg::Str(String::new())])],
                "{p}"
            );
        }
        for p in ["/-usb/dir/dirpos", "/-usb/dir/maxpos"] {
            assert_eq!(get(p), [Message::new(p, vec![Arg::Int(0)])], "{p}");
        }
        // other unknown gets stay unanswered, like the console
        assert!(get("/no/such/param").is_empty());
    }

    #[test]
    fn headamp_index_follows_input_routing() {
        // Mixing Station's sync reads /-ha/00..39/index (headamp feeding input NN, -1: none).
        let svc = svc();
        let t = Instant::now();
        let get = |p: &str| req(&svc, 1, Message::new(p, vec![]), t);
        let ha = |n: i32| Message::new(format!("/-ha/{n:02}/index"), vec![Arg::Int(n)]);
        // console default routing: inputs 1-32 from the local headamps 0-31
        svc.store
            .apply_line(
                "/config/routing/IN AN1-8 AN9-16 AN17-24 AN25-32 AUX1-4",
                ORIGIN_LOCAL,
            )
            .unwrap();
        assert_eq!(get("/-ha/00/index"), [ha(0)]);
        assert_eq!(get("/-ha/21/index"), [ha(21)]);
        // inputs 17-24 from AES50-A 1-8: headamps 32-39
        svc.store
            .apply_line(
                "/config/routing/IN AN1-8 AN9-16 A1-8 AN25-32 AUX1-4",
                ORIGIN_LOCAL,
            )
            .unwrap();
        assert_eq!(
            get("/-ha/16/index"),
            [Message::new("/-ha/16/index", vec![Arg::Int(32)])]
        );
        // aux inputs (32-39) have no headamp
        assert_eq!(
            get("/-ha/35/index"),
            [Message::new("/-ha/35/index", vec![Arg::Int(-1)])]
        );
        assert!(get("/-ha/40/index").is_empty());
    }

    #[test]
    fn origins_suppress_echo() {
        let svc = svc();
        let t = Instant::now();
        req(&svc, 1, Message::new("/xremote", vec![]), t);
        req(&svc, 2, Message::new("/xremote", vec![]), t);
        let m = Message::new("/ch/01/mix/fader", vec![Arg::Float(0.5)]);
        assert!(req(&svc, 1, m, t).is_empty());
        let mut out = Vec::new();
        svc.tick(t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].to, addr(2));
        // after expiry nobody gets anything
        req(&svc, 1, Message::new("/ch/01/mix/on", vec![Arg::Int(1)]), t);
        let mut out = Vec::new();
        svc.tick(t + Duration::from_secs(11), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn actions_reach_the_library() {
        #[derive(Default)]
        struct Rec(Mutex<Vec<(String, i32)>>);
        impl Library for Rec {
            fn command(&self, _: &str, _: &[Arg], _: Origin) -> bool {
                true
            }
            fn action(&self, a: &str, v: i32, _: Origin) {
                self.0.lock().unwrap().push((a.to_string(), v));
            }
        }
        let rec = Arc::new(Rec::default());
        let mut st = ParamStore::new();
        let feed = ChangeFeed::attach(&mut st);
        let cfg = ServiceConfig {
            library: Some(rec.clone()),
            ..Default::default()
        };
        let svc = Service::new(Arc::new(st), feed, Identity::default(), cfg);
        let t = Instant::now();
        let set = |m: Message| req(&svc, 1, m, t);
        set(Message::new("/-action/goscene", vec![Arg::Int(3)]));
        set(Message::new("/-action/goscene", vec![Arg::Int(3)]));
        set(Message::new("/", vec![s("/-action/gocue 12")]));
        set(Message::new("/-action/initshow", vec![Arg::Int(1)]));
        set(Message::new("/ch/01/mix/on", vec![Arg::Int(1)]));
        let r = set(Message::new(
            "/save",
            vec![s("scene"), Arg::Int(1), s("a"), s("")],
        ));
        assert_eq!(r[0].args, [s("scene"), Arg::Int(1)]);
        assert_eq!(
            *rec.0.lock().unwrap(),
            [
                ("goscene".to_string(), 3),
                ("goscene".to_string(), 3),
                ("gocue".to_string(), 12),
                ("initshow".to_string(), 1)
            ]
        );
    }

    #[test]
    fn solo_switch_sets_solo() {
        let svc = svc();
        let t = Instant::now();
        let solo = svc.store.schema().lookup_param("/-stat/solo").unwrap();
        req(
            &svc,
            1,
            Message::new("/-stat/solosw/05", vec![Arg::Int(1)]),
            t,
        );
        assert_eq!(svc.store.get_raw(solo), 1);
        req(
            &svc,
            1,
            Message::new("/", vec![s("/-stat/solosw/05 OFF")]),
            t,
        );
        assert_eq!(svc.store.get_raw(solo), 0);
    }

    #[test]
    fn exclusive_solo_follow_and_clear() {
        let svc = svc();
        let t = Instant::now();
        let sc = svc.store.schema();
        let sw = |k: usize| sc.lookup_param(&format!("/-stat/solosw/{k:02}")).unwrap();
        let get = |p| svc.store.get_raw(p);
        let solo = sc.lookup_param("/-stat/solo").unwrap();
        let selidx = sc.lookup_param("/-stat/selidx").unwrap();
        let on = |k: usize| {
            req(
                &svc,
                1,
                Message::new(format!("/-stat/solosw/{k:02}"), vec![Arg::Int(1)]),
                t,
            );
        };
        // additive by default
        on(3);
        on(7);
        assert_eq!((get(sw(3)), get(sw(7))), (1, 1));
        // exclusive: last solo wins
        req(
            &svc,
            1,
            Message::new("/config/solo/exclusive", vec![Arg::Int(1)]),
            t,
        );
        on(50);
        assert_eq!((get(sw(3)), get(sw(7)), get(sw(50))), (0, 0, 1));
        assert_eq!(get(solo), 1);
        // sel follows solo
        req(
            &svc,
            1,
            Message::new("/config/solo/followsel", vec![Arg::Int(1)]),
            t,
        );
        on(5);
        assert_eq!((get(sw(50)), get(selidx)), (0, 4));
        // solo follows sel (while soloing)
        req(
            &svc,
            1,
            Message::new("/config/solo/followsolo", vec![Arg::Int(1)]),
            t,
        );
        req(&svc, 1, Message::new("/-stat/selidx", vec![Arg::Int(9)]), t);
        assert_eq!((get(sw(5)), get(sw(10))), (0, 1));
        // clear solo
        req(
            &svc,
            1,
            Message::new("/-action/clearsolo", vec![Arg::Int(1)]),
            t,
        );
        assert!((1..=80).all(|k| get(sw(k)) == 0));
        assert_eq!(get(solo), 0);
        // no solo active: selecting does not start one
        req(&svc, 1, Message::new("/-stat/selidx", vec![Arg::Int(2)]), t);
        assert!((1..=80).all(|k| get(sw(k)) == 0));
    }
}
