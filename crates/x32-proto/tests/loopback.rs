//! Loopback tests per message family against a real server on an ephemeral 127.0.0.1 port (never
//! 10023, backlog/README.md).

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use x32_model::ParamStore;
use x32_proto::{
    Arg, Attachment, Library, Message, MeterSource, Server, ServerConfig, ServerHandle,
    ServiceConfig,
};

fn start_with(svc: ServiceConfig) -> (ServerHandle, Arc<ParamStore>) {
    let mut store = ParamStore::new();
    let att = Attachment::attach(&mut store);
    let store = Arc::new(store);
    let cfg = ServerConfig {
        bind: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        name: "X32-TEST".into(),
        service: svc,
        ..Default::default()
    };
    let srv = Server::bind(store.clone(), att, cfg).unwrap();
    (srv.spawn().unwrap(), store)
}

fn start() -> (ServerHandle, Arc<ParamStore>) {
    start_with(ServiceConfig::default())
}

struct Client {
    sock: UdpSocket,
    to: std::net::SocketAddr,
}

impl Client {
    fn new(h: &ServerHandle) -> Client {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        Client {
            sock,
            to: h.local_addr(),
        }
    }

    fn send(&self, addr: &str, args: Vec<Arg>) {
        self.sock
            .send_to(&Message::new(addr, args).to_vec(), self.to)
            .unwrap();
    }

    fn raw(&self, bytes: &[u8]) {
        self.sock.send_to(bytes, self.to).unwrap();
    }

    /// First message matching `pred` within `ms`.
    fn wait(&self, ms: u64, pred: impl Fn(&Message) -> bool) -> Option<Message> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut buf = [0u8; 65536];
        while Instant::now() < end {
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                let m =
                    Message::decode(&buf[..n]).unwrap_or_else(|e| panic!("{e}: {:?}", &buf[..n]));
                if pred(&m) {
                    return Some(m);
                }
            }
        }
        None
    }

    fn wait_addr(&self, addr: &str) -> Message {
        self.wait(1000, |m| m.addr == addr)
            .unwrap_or_else(|| panic!("no reply {addr}"))
    }

    /// Every message received within `ms`.
    fn drain(&self, ms: u64) -> Vec<Message> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut v = Vec::new();
        let mut buf = [0u8; 65536];
        while Instant::now() < end {
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                v.push(Message::decode(&buf[..n]).unwrap());
            }
        }
        v
    }

    fn get(&self, path: &str) -> Vec<Arg> {
        self.send(path, vec![]);
        self.wait_addr(path).args
    }

    fn node(&self, path: &str) -> String {
        self.send("/node", vec![Arg::Str(path.into())]);
        match self.wait_addr("node").args.as_slice() {
            [Arg::Str(t)] => t.clone(),
            a => panic!("{a:?}"),
        }
    }
}

fn str_arg(s: &str) -> Arg {
    Arg::Str(s.into())
}

#[test]
fn discovery() {
    let (h, _) = start();
    let c = Client::new(&h);
    // X32-Edit's first broadcast carries no type tags at all (8 bytes)
    c.raw(b"/xinfo\0\0");
    let m = c.wait_addr("/xinfo");
    assert_eq!(
        m.args,
        vec![
            str_arg("127.0.0.1"),
            str_arg("X32-TEST"),
            str_arg("X32"),
            str_arg("4.06")
        ]
    );
    c.send("/info", vec![]);
    assert_eq!(
        c.wait_addr("/info").args,
        vec![
            str_arg("V2.07"),
            str_arg("osc-server"),
            str_arg("X32"),
            str_arg("4.06")
        ]
    );
    c.send("/status", vec![]);
    assert_eq!(
        c.wait_addr("/status").args,
        vec![str_arg("active"), str_arg("127.0.0.1"), str_arg("X32-TEST")]
    );
    // the name follows /-prefs/name
    c.send("/-prefs/name", vec![str_arg("FOH")]);
    c.send("/xinfo", vec![]);
    assert_eq!(c.wait_addr("/xinfo").args[1], str_arg("FOH"));
}

#[test]
fn get_and_set() {
    let (h, store) = start();
    let c = Client::new(&h);
    c.send("/ch/01/mix/fader", vec![Arg::Float(0.75)]);
    // a set has no reply to its sender
    assert!(c.wait(150, |_| true).is_none());
    let f = store.schema().lookup_param("/ch/01/mix/fader").unwrap();
    assert_eq!(store.get_raw(f), 767);
    assert_eq!(c.get("/ch/01/mix/fader"), vec![Arg::Float(767.0 / 1023.0)]);
    // enum by int and by name
    c.send("/ch/01/mix/on", vec![Arg::Int(1)]);
    assert_eq!(c.get("/ch/01/mix/on"), vec![Arg::Int(1)]);
    c.send("/ch/01/gate/mode", vec![str_arg("GATE")]);
    assert_eq!(c.get("/ch/01/gate/mode"), vec![Arg::Int(3)]);
    // strings
    c.send("/ch/01/config/name", vec![str_arg("Kick")]);
    assert_eq!(c.get("/ch/01/config/name"), vec![str_arg("Kick")]);
    // node-level multi-arg set and get (,ifff)
    c.send(
        "/ch/01/eq/1",
        vec![
            Arg::Int(2),
            Arg::Float(0.5),
            Arg::Float(0.5),
            Arg::Float(0.5),
        ],
    );
    let a = c.get("/ch/01/eq/1");
    assert_eq!(a.len(), 4);
    assert_eq!(a[0], Arg::Int(2));
    assert!(matches!(a[1], Arg::Float(x) if (x - 0.5).abs() < 0.01));
    // X32-Edit's clock set is accepted
    c.send("/-action/setclock", vec![str_arg("20261101120000")]);
    assert_eq!(c.get("/-action/setclock"), vec![str_arg("20261101120000")]);
    // unknown addresses are ignored
    c.send("/nope", vec![]);
    c.send("/nope", vec![Arg::Int(1)]);
    assert!(c.wait(150, |_| true).is_none());
}

#[test]
fn node_and_text_set() {
    let (h, store) = start();
    let c = Client::new(&h);
    // `/` text set is applied and echoed to the sender
    c.send("/", vec![str_arg("/ch/01/config \"Kick In\" 1 RD 0")]);
    let echo = c.wait_addr("/");
    assert_eq!(echo.args, vec![str_arg("/ch/01/config \"Kick In\" 1 RD 0")]);
    assert_eq!(c.node("ch/01/config"), "/ch/01/config \"Kick In\" 1 RD 0\n");
    // leading slash optional; partial lines
    c.send("/", vec![str_arg("ch/02/mix ON -5.0")]);
    c.wait_addr("/");
    let on = store.schema().lookup_param("/ch/02/mix/on").unwrap();
    assert_eq!(store.get_raw(on), 1);
    assert!(c.node("/ch/02/mix").starts_with("/ch/02/mix ON  -5.0 "));
    // single leaf, /-prefs, unknown
    assert!(c.node("-stat/selidx").starts_with("/-stat/selidx Ch01"));
    assert!(c.node("-prefs").starts_with("/-prefs "));
    assert_eq!(c.node("no/such"), "/no/such\n");
    // every repeat of a request is answered (X32-Edit's 500 ms stop-and-wait resends)
    for _ in 0..3 {
        assert!(c.node("main/st/mix").starts_with("/main/st/mix "));
    }
}

#[test]
fn showdump() {
    let (h, store) = start();
    store
        .apply_line("/-show/showfile/scene/001 \"AAA\" \"aaa\" %111111110 1", 0)
        .unwrap();
    let c = Client::new(&h);
    c.send("/showdump", vec![]);
    let lines: Vec<String> = c
        .drain(300)
        .into_iter()
        .filter(|m| m.addr == "node")
        .map(|m| match &m.args[0] {
            Arg::Str(s) => s.clone(),
            a => panic!("{a:?}"),
        })
        .collect();
    assert!(lines[0].starts_with("/-show/showfile/show \""), "{lines:?}");
    assert!(lines[0].trim_end().ends_with("\"4.06\""), "{lines:?}");
    assert_eq!(
        lines[1..],
        ["/-show/showfile/scene/001 \"AAA\" \"aaa\" %111111110 1\n"]
    );
}

#[test]
fn xremote_two_clients_see_each_others_changes() {
    let (h, store) = start();
    let a = Client::new(&h);
    let b = Client::new(&h);
    a.send("/xremote", vec![]);
    b.send("/xremote", vec![]);
    a.get("/xinfo"); // ordering barrier: both registrations handled
    b.get("/xinfo");

    a.send("/ch/05/mix/fader", vec![Arg::Float(0.5)]);
    let m = b.wait_addr("/ch/05/mix/fader");
    assert!(matches!(m.args[..], [Arg::Float(x)] if (x - 0.5).abs() < 0.001));
    b.send("/ch/05/config/name", vec![str_arg("Vox")]);
    assert_eq!(a.wait_addr("/ch/05/config/name").args, vec![str_arg("Vox")]);
    // node text sets reach the other client as leaf sets
    a.send("/", vec![str_arg("/ch/06/mix ON")]);
    assert_eq!(b.wait_addr("/ch/06/mix/on").args, vec![Arg::Int(1)]);
    // the sender never gets its own change back (only the `/` echo)
    let own: Vec<_> = a
        .drain(200)
        .into_iter()
        .filter(|m| m.addr.starts_with("/ch/0"))
        .collect();
    assert!(own.is_empty(), "{own:?}");
    // simulator-side changes go to everyone
    let p = store.schema().lookup_param("/ch/07/mix/on").unwrap();
    store.set_raw(p, 1, x32_model::ORIGIN_LOCAL).unwrap();
    a.wait_addr("/ch/07/mix/on");
    b.wait_addr("/ch/07/mix/on");
    // /unsubscribe without args drops the client
    b.send("/unsubscribe", vec![]);
    b.get("/xinfo");
    a.send("/ch/08/mix/on", vec![Arg::Int(1)]);
    assert!(b.wait(200, |m| m.addr == "/ch/08/mix/on").is_none());
}

#[test]
fn xremote_expires() {
    let (h, _) = start_with(ServiceConfig {
        lifetime: Duration::from_millis(300),
        ..Default::default()
    });
    let a = Client::new(&h);
    let b = Client::new(&h);
    b.send("/xremote", vec![]);
    b.get("/xinfo");
    a.send("/ch/01/mix/on", vec![Arg::Int(1)]);
    b.wait_addr("/ch/01/mix/on");
    std::thread::sleep(Duration::from_millis(400));
    a.send("/ch/01/mix/on", vec![Arg::Int(0)]);
    assert!(b.wait(200, |m| m.addr == "/ch/01/mix/on").is_none());
    assert_eq!(h.service().xremote_clients(Instant::now()), 0);
}

#[test]
fn subscribe_streams_values() {
    let (h, _) = start();
    let c = Client::new(&h);
    c.send("/subscribe", vec![str_arg("/ch/01/mix/on"), Arg::Int(1)]);
    let n = c
        .drain(400)
        .iter()
        .filter(|m| m.addr == "/ch/01/mix/on")
        .count();
    assert!((3..=12).contains(&n), "{n} updates in 400 ms at 50 ms");
    c.send("/unsubscribe", vec![str_arg("/ch/01/mix/on")]);
    c.get("/xinfo");
    assert!(c.wait(200, |m| m.addr == "/ch/01/mix/on").is_none());
}

fn blob(m: &Message) -> &[u8] {
    match m.args.as_slice() {
        [Arg::Blob(b)] => b,
        a => panic!("{a:?}"),
    }
}

#[test]
fn formatsubscribe_blobs() {
    let (h, _) = start_with(ServiceConfig {
        lifetime: Duration::from_millis(400),
        ..Default::default()
    });
    let c = Client::new(&h);
    c.send("/-stat/solosw/03", vec![Arg::Int(1)]);
    c.send(
        "/formatsubscribe",
        vec![
            str_arg("hidden/solo"),
            str_arg("/-stat/solosw/**"),
            Arg::Int(1),
            Arg::Int(80),
            Arg::Int(1),
        ],
    );
    let m = c.wait_addr("hidden/solo");
    let b = blob(&m);
    assert_eq!(b.len(), 324);
    let word = |i: usize| i32::from_le_bytes(b[4 + 4 * i..8 + 4 * i].try_into().unwrap());
    assert_eq!((word(1), word(2), word(3)), (0, 1, 0));
    // mixed int/float/string: DOC's example plus a name
    c.send(
        "/formatsubscribe",
        vec![
            str_arg("/testme"),
            str_arg("/ch/**/mix/on"),
            str_arg("/ch/01/mix/fader"),
            str_arg("/ch/01/config/name"),
            Arg::Int(1),
            Arg::Int(4),
            Arg::Int(1),
        ],
    );
    c.send("/ch/02/config/name", vec![str_arg("Snare")]);
    c.send("/ch/03/mix/on", vec![Arg::Int(1)]);
    let b = c
        .wait(1000, |m| m.addr == "/testme" && blob(m)[12] == 1)
        .map(|m| blob(&m).to_vec())
        .expect("blob after set");
    // 4 expanded mutes + fader + 32-byte name string; LE length counts itself
    assert_eq!(b.len(), 4 + 4 * 4 + 4 + 32);
    assert_eq!(i32::from_le_bytes(b[..4].try_into().unwrap()), 56);
    assert_eq!(&b[4..20], &[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(f32::from_le_bytes(b[20..24].try_into().unwrap()), 0.0);
    assert_eq!(&b[24..56], &[0u8; 32], "ch/01 has no name");

    // /renew keeps it alive past the lifetime, without it it expires
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(150));
        c.send("/renew", vec![str_arg("hidden/solo")]);
    }
    c.drain(50);
    assert!(c.wait(300, |m| m.addr == "hidden/solo").is_some());
    assert!(c.wait(100, |m| m.addr == "/testme").is_none(), "expired");
    c.send("/unsubscribe", vec![str_arg("hidden/solo")]);
    c.get("/xinfo");
    c.drain(60);
    assert!(c.wait(200, |m| m.addr == "hidden/solo").is_none());
    assert_eq!(h.service().subscriptions(Instant::now()), 0);
}

#[test]
fn hidden_states_and_prefs_like_x32_edit() {
    let (h, _) = start();
    let c = Client::new(&h);
    let states = [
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
    let mut args = vec![str_arg("hidden/states")];
    args.extend(states.iter().map(|p| str_arg(p)));
    args.extend([Arg::Int(0), Arg::Int(0), Arg::Int(4)]);
    c.send("/formatsubscribe", args);
    let prefs = [
        "clockrate",
        "clocksource",
        "scene_advance",
        "safe_masterlevels",
        "clockmode",
        "show_control",
        "haflags",
        "hardmute",
        "dcamute",
        "invertmutes",
        "remote/ioenable",
        "rta/source",
        "rta/pos",
        "rta/det",
        "rta/options",
    ];
    let mut args = vec![str_arg("hidden/prefs")];
    args.extend(prefs.iter().map(|p| str_arg(&format!("/-prefs/{p}"))));
    args.extend([Arg::Int(0), Arg::Int(0), Arg::Int(10)]);
    c.send("/formatsubscribe", args);
    let got = c.drain(1100);
    let sizes = |a: &str| -> Vec<usize> {
        got.iter()
            .filter(|m| m.addr == a)
            .map(|m| blob(m).len())
            .collect()
    };
    let st = sizes("hidden/states");
    assert!(st.len() >= 4, "tf 4 = every 200 ms: {st:?}");
    assert!(st.iter().all(|&n| n == 204));
    let pr = sizes("hidden/prefs");
    assert!(!pr.is_empty() && pr.iter().all(|&n| n == 64), "{pr:?}");
}

#[test]
fn meters_and_batchsubscribe() {
    struct Src;
    impl MeterSource for Src {
        fn fill(&self, meter: usize, args: [i32; 2], out: &mut [u8]) {
            if meter == 6 {
                out[..4].copy_from_slice(&(args[0] as f32).to_le_bytes());
            }
        }
    }
    let (h, _) = start_with(ServiceConfig {
        meters: Arc::new(Src),
        ..Default::default()
    });
    let c = Client::new(&h);
    for (n, ab) in [
        (0, [0, 0]),
        (16, [0, 0]),
        (5, [3, 0]),
        (2, [0, 0]),
        (6, [17, 17]),
    ] {
        c.send(
            "/batchsubscribe",
            vec![
                str_arg(&format!("meters/{n}")),
                str_arg(&format!("/meters/{n}")),
                Arg::Int(ab[0]),
                Arg::Int(ab[1]),
                Arg::Int(1),
            ],
        );
    }
    c.send("/meters", vec![str_arg("/meters/1"), Arg::Int(2)]);
    let got = c.drain(400);
    for (alias, words) in [
        ("meters/0", 70),
        ("meters/16", 48),
        ("meters/5", 27),
        ("meters/2", 49),
        ("meters/6", 4),
        ("/meters/1", 96),
    ] {
        let ms: Vec<_> = got.iter().filter(|m| m.addr == alias).collect();
        assert!(ms.len() >= 2, "{alias}: {}", ms.len());
        let b = blob(ms[0]);
        assert_eq!(b.len(), 4 * (words + 1), "{alias}");
        assert_eq!(i32::from_le_bytes(b[..4].try_into().unwrap()), words as i32);
    }
    let m6 = got.iter().find(|m| m.addr == "meters/6").unwrap();
    assert_eq!(f32::from_le_bytes(blob(m6)[4..8].try_into().unwrap()), 17.0);
    // tf 2 on /meters/1 halves the rate
    let n0 = got.iter().filter(|m| m.addr == "meters/0").count();
    let n1 = got.iter().filter(|m| m.addr == "/meters/1").count();
    assert!(n1 < n0, "{n1} vs {n0}");
    // renew without args renews all; unsubscribe without args stops all
    c.send("/renew", vec![]);
    c.send("/unsubscribe", vec![]);
    c.get("/xinfo");
    c.drain(60);
    assert!(c.wait(200, |m| m.addr.contains("meters")).is_none());
}

#[test]
fn library_commands() {
    let (h, _) = start();
    let c = Client::new(&h);
    // no library (X015): honest failure status
    c.send(
        "/save",
        vec![str_arg("scene"), Arg::Int(1), str_arg("A"), str_arg("")],
    );
    assert_eq!(
        c.wait_addr("/save").args,
        vec![str_arg("scene"), Arg::Int(0)]
    );

    struct Lib;
    impl Library for Lib {
        fn command(&self, cmd: &str, args: &[Arg], _o: x32_model::Origin) -> bool {
            cmd == "/load" && args.get(1) == Some(&Arg::Int(3))
        }
    }
    let (h, _) = start_with(ServiceConfig {
        library: Some(Arc::new(Lib)),
        ..Default::default()
    });
    let c = Client::new(&h);
    c.send("/load", vec![str_arg("scene"), Arg::Int(3)]);
    assert_eq!(
        c.wait_addr("/load").args,
        vec![str_arg("scene"), Arg::Int(1)]
    );
    c.send("/delete", vec![str_arg("libchan"), Arg::Int(3)]);
    assert_eq!(
        c.wait_addr("/delete").args,
        vec![str_arg("libchan"), Arg::Int(0)]
    );
}
