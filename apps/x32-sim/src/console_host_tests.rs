//! Tests of the daemon's console host ([`x32_sim::console_host`], X025) wired like `main.rs`
//! (OSC server, show library): they need the binary's modules, so they live here.

use std::time::Duration;

use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::time::Instant;
use x32_engine::graph::Port;
use x32_engine::strip::tap;
use x32_engine::topology::OUT_P16;
use x32_engine::Console;
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_proto::{Arg, Message, ServerHandle};
use x32_sim::console_host::ConsoleHost;

use crate::osc::{self, OscOptions};

fn rivers_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn")
}

/// A test's temp state dir, removed on drop (X063: these were left behind in the temp dir).
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The daemon's wiring (main.rs): power-on store, host hook, OSC (loopback, ephemeral port)
/// with Rivers loaded, routing thread. Keep the returned [`TempDir`] alive for the test.
fn daemon(soundcheck: bool, with_osc: bool) -> (ConsoleHost, Option<ServerHandle>, TempDir) {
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
    (
        prep.start(c.store.clone(), soundcheck),
        c.server.take(),
        TempDir(dir),
    )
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
    let (h, _, _dir) = daemon(true, false);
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
    let (h, srv, _dir) = daemon(false, true);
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

/// A console rebuilt for a new sample rate takes over the store's RT consumer and gets the
/// current routing before its first cycle; changes keep flowing to it.
#[test]
fn rebuilt_console_takes_over_store_and_routing() {
    let (h, _, _dir) = daemon(true, false);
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
