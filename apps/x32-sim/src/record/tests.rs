//! X051 recorder tests: bit-exact recording against the live ports, 24-bit, overrun accounting,
//! the USB recorder flow (tape and urec), command parsing.

use super::*;
use crate::session::{standalone, Recall, Standalone};
use crate::wav::read_all;
use std::time::Duration;
use x32_engine::{ConsoleConfig, EngineConfig, Port};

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

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("x32sim-x051-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// PLAY routing, ch 1-2 <- card in 1-2, on, fader 0 dB: ch 1/2 and main LR carry signal.
fn console() -> (Standalone, Arc<LevelBank>) {
    let mut lines = vec![
        "/config/routing PLAY".to_string(),
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4".into(),
    ];
    for n in 1..=2 {
        lines.push(format!("/ch/{n:02}/config \"\" 1 RD {n}"));
        lines.push(format!("/ch/{n:02}/mix/fader 0"));
        lines.push(format!("/ch/{n:02}/mix/on ON"));
    }
    lines.push("/main/st/mix/fader 0".into());
    let mut s = standalone(
        &Recall {
            scene: None,
            lines: &lines,
        },
        false,
        cfg(),
    )
    .unwrap();
    let bank = LevelBank::shared();
    s.console.set_meters(bank.clone());
    (s, bank)
}

/// Deterministic noise per card input and sample.
fn sig(ch: usize, n: u64) -> f32 {
    let x = (n.wrapping_mul(2_654_435_761) ^ (ch as u64 * 40_503)) % 20_001;
    (x as f32 / 10_000.0 - 1.0) * 0.5
}

/// One cycle; returns the live samples of `ports` (planar per port).
fn cycle(s: &mut Standalone, t: &mut u64, ports: &[Port]) -> Vec<Vec<f32>> {
    let t0 = *t;
    s.console.cycle(
        |ch, b| {
            for (i, x) in b.iter_mut().enumerate() {
                *x = sig(ch, t0 + i as u64);
            }
        },
        |_, _| {},
    );
    *t += s.console.block() as u64;
    ports.iter().map(|&p| s.console.port(p).to_vec()).collect()
}

fn deinterleave(v: &[f32], ch: usize, c: usize) -> Vec<f32> {
    v.chunks_exact(ch).map(|f| f[c]).collect()
}

#[test]
fn recording_is_bit_exact_with_the_live_ports() {
    let dir = tmp("exact");
    let (mut s, bank) = console();
    let rec = Recorder::new(bank, &dir);
    let req =
        StartRequest::parse(&format!("mainlr ch/01-02@in card/1 f32 {}", dir.display())).unwrap();
    let topo = s.console.topology().clone();
    let ports: Vec<Port> = req
        .taps
        .iter()
        .flat_map(|t| t.ports(&topo))
        .map(Option::unwrap)
        .collect();
    let mut t = 0;
    for _ in 0..10 {
        cycle(&mut s, &mut t, &ports);
    }
    let msg = rec.start(&req).unwrap();
    assert!(msg.contains("mainlr ch/01-02@in card/1"), "{msg}");
    let mut live: Vec<Vec<f32>> = vec![Vec::new(); ports.len()];
    for _ in 0..300 {
        for (l, b) in live.iter_mut().zip(cycle(&mut s, &mut t, &ports)) {
            l.extend(b);
        }
    }
    let r = rec.report();
    assert_eq!((r.state.as_str(), r.format.as_str()), ("recording", "f32"));
    let f = rec.stop().unwrap();
    // cycles after stop are not recorded
    cycle(&mut s, &mut t, &ports);
    assert_eq!(f.error, None);
    assert_eq!(f.frames, 300 * 64);
    assert_eq!((f.dropped_frames, f.overruns), (0, 0));
    assert!(
        live[2].iter().any(|x| x.abs() > 0.1),
        "ch 1 hears card in 1"
    );
    assert!(
        live[0].iter().any(|x| x.abs() > 0.01),
        "main L carries ch 1/2"
    );
    let mut lane = 0;
    for (name, width) in [("mainlr.wav", 2), ("ch-01-02-in.wav", 2), ("card-1.wav", 1)] {
        let (info, data) = read_all(&dir.join(name)).unwrap();
        assert_eq!((info.channels as usize, info.sample_rate), (width, 48_000));
        assert!(info.float);
        for c in 0..width {
            let got = deinterleave(&data, width, c);
            let want = &live[lane];
            assert_eq!(got.len(), want.len(), "{name}");
            assert!(
                got.iter()
                    .zip(want)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{name} lane {c} not bit-exact"
            );
            lane += 1;
        }
    }
    assert!(rec.report().last.unwrap().starts_with("recorded 0.4 s"));
    assert!(rec.stop().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn s24_default_and_default_directory() {
    let dir = tmp("s24");
    let (mut s, bank) = console();
    let rec = Recorder::new(bank, &dir);
    let req = StartRequest::parse("ch/1").unwrap();
    assert_eq!(req.format, SampleFormat::S24);
    let p = Port::node(s.console.topology().inputs[0], x32_engine::strip::tap::POST);
    let mut t = 0;
    rec.start(&req).unwrap();
    assert!(rec.start(&req).unwrap_err().contains("already recording"));
    let mut live = Vec::new();
    for _ in 0..50 {
        live.extend(cycle(&mut s, &mut t, &[p]).remove(0));
    }
    rec.pause(true).unwrap();
    for _ in 0..20 {
        cycle(&mut s, &mut t, &[p]);
    }
    assert_eq!(rec.report().state, "paused");
    rec.pause(false).unwrap();
    for _ in 0..10 {
        live.extend(cycle(&mut s, &mut t, &[p]).remove(0));
    }
    let f = rec.stop().unwrap();
    assert_eq!(f.files.len(), 1);
    let file = &f.files[0];
    assert!(file.starts_with(dir.join(RECORDINGS_DIR)), "{file:?}");
    assert!(file.ends_with("ch-01.wav"));
    let (info, data) = read_all(file).unwrap();
    assert_eq!((info.bits, info.float), (24, false));
    assert_eq!(data.len(), live.len(), "paused cycles are skipped");
    for (a, b) in data.iter().zip(&live) {
        let q = (*b as f64 * 8_388_608.0)
            .round()
            .clamp(-8_388_608.0, 8_388_607.0)
            / 8_388_608.0;
        assert_eq!(*a as f64, q);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The writer is held back (ring of 4 blocks, writer asleep): blocks that do not fit are
/// dropped whole and counted, the RT side never waits, written + dropped = captured.
#[test]
fn overruns_are_counted_never_blocking() {
    let dir = tmp("overrun");
    let (mut s, bank) = console();
    let rec = Recorder::with_config(
        bank,
        &dir,
        RecorderConfig {
            ring_seconds: 0.0,
            writer_interval: Duration::from_secs(60),
        },
    );
    let p = Port::node(s.console.topology().inputs[0], x32_engine::strip::tap::IN);
    rec.start(&StartRequest::parse(&format!("ch/1@in f32 {}/x.wav", dir.display())).unwrap())
        .unwrap();
    std::thread::sleep(Duration::from_millis(50)); // the writer's first pass, then it parks
    let mut t = 0;
    let mut live = Vec::new();
    for _ in 0..20 {
        live.push(cycle(&mut s, &mut t, &[p]).remove(0));
    }
    let r = rec.report();
    assert_eq!((r.dropped_frames, r.overruns), (16 * 64, 16), "{r:?}");
    assert!(rec.status_line().contains("dropped 1024 frames"));
    let f = rec.stop().unwrap();
    assert_eq!(f.frames + f.dropped_frames, 20 * 64);
    assert_eq!(f.frames, 4 * 64);
    assert!(f.summary().contains("1024 frames DROPPED in 16 block(s)"));
    let (_, data) = read_all(&dir.join("x.wav")).unwrap();
    assert_eq!(data, live[..4].concat(), "the first 4 blocks, whole");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn needs_an_audio_session() {
    let dir = tmp("noaudio");
    let rec = Recorder::new(LevelBank::shared(), &dir);
    let e = rec
        .start(&StartRequest::parse("mainlr").unwrap())
        .unwrap_err();
    assert!(e.contains("no audio session"), "{e}");
    assert!(!rec.is_recording());
    assert_eq!(rec.status_line(), "rec off");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parses_commands() {
    let p = |s: &str| RecordCommand::parse(s);
    assert_eq!(p("").unwrap(), RecordCommand::Status);
    assert_eq!(p("stop").unwrap(), RecordCommand::Stop);
    assert!(p("stop now").is_err());
    assert!(p("bogus").is_err());
    let RecordCommand::Start(r) = p("start mainlr, bus/1-2 f32 /tmp/My Recordings").unwrap() else {
        panic!()
    };
    let names: Vec<_> = r.taps.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["mainlr", "bus/01-02"]);
    assert_eq!(r.format, SampleFormat::F32);
    assert_eq!(r.path.as_deref(), Some(Path::new("/tmp/My Recordings")));
    assert!(p("start").is_err());
    assert!(p("start mainlr main").is_err(), "twice");
    assert!(p("start bus/17").is_err());
    assert!(
        p("start mainlr rec /tmp/a.wav").is_err(),
        "one file, two taps"
    );
    assert!(p("start rec ./a.WAV").is_ok());
}

#[test]
fn utc_stamps() {
    assert_eq!(utc_stamp(0), "19700101-000000");
    assert_eq!(utc_stamp(1_793_000_000), "20261026-073320");
    assert_eq!(utc_stamp(951_782_400), "20000229-000000");
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(30), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// X32-Edit's Recorder panel: `/-stat/tape/state` REC / RPAUSE / REC / STOP records the `rec`
/// tap to `recordings/usb/R_*.wav`, with the elapsed time written back; PLAY is not emulated;
/// the X-Live `/-stat/urec/state` drives the same recorder (etime in ms).
#[test]
fn usb_recorder_follows_the_panel() {
    let dir = tmp("usb");
    let (s, bank) = console();
    let store = s.host.store().clone();
    let rec = Recorder::new(bank, &dir);
    let st = |p: &str| store.schema().lookup_param(p).unwrap();
    let (tstate, tetime, tpath) = (
        st("/-stat/tape/state"),
        st("/-stat/tape/etime"),
        st("/-stat/tape/path"),
    );
    let (ustate, uetime) = (st("/-stat/urec/state"), st("/-stat/urec/etime"));
    store.set_raw(tstate, tape::REC, ORIGIN_LOCAL).unwrap(); // stale state from a restore
    let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let usb = UsbRecorder::start(rec.clone(), store.clone(), log).unwrap();
    assert_eq!(store.get_raw(tstate), tape::STOP, "reset at start");
    assert_eq!(store.get_raw(st("/-stat/usbmounted")), 1);
    // the audio thread
    let stop = Arc::new(AtomicBool::new(false));
    let cycles = Arc::new(AtomicU64::new(0));
    let (s2, c2) = (stop.clone(), cycles.clone());
    let mut s = s;
    let audio = std::thread::spawn(move || {
        let mut t = 0;
        while !s2.load(Relaxed) {
            cycle(&mut s, &mut t, &[]);
            c2.fetch_add(1, Release);
            std::thread::sleep(Duration::from_micros(500));
        }
        s
    });
    // `n` more complete audio cycles (a cycle in flight when a flag flips may still see the old value)
    let cycles_pass = |n: u64| {
        let c0 = cycles.load(Acquire);
        wait("audio cycles", || cycles.load(Acquire) >= c0 + n);
    };
    let client = 7; // an OSC client's origin
    store.set_raw(tstate, tape::REC, client).unwrap();
    wait("usb REC", || rec.report().usb.state == "REC");
    let file = PathBuf::from(rec.report().usb.file.unwrap());
    assert!(file.starts_with(dir.join("recordings/usb")), "{file:?}");
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("R_") && name.ends_with(".wav"));
    // the worker names the file right after the recorder reports REC
    wait("tape path", || {
        store.with_str(tpath, |s| s == name).unwrap_or(false)
    });
    // etime is written tape first, then urec: wait until both show the same second
    wait("etime 1 s", || {
        let e = store.get_raw(tetime);
        e >= 1 && store.get_raw(uetime) == e * 1000
    });
    store.set_raw(tstate, tape::RPAUSE, client).unwrap();
    wait("usb PAUSE", || rec.report().usb.state == "PAUSE");
    cycles_pass(2);
    let paused_at = rec.report().usb.seconds;
    cycles_pass(100);
    assert_eq!(rec.report().usb.seconds, paused_at);
    store.set_raw(tstate, tape::REC, client).unwrap();
    wait("usb resumed", || rec.report().usb.seconds > paused_at);
    store.set_raw(tstate, tape::STOP, client).unwrap();
    wait("usb STOP", || rec.report().usb.state == "STOP");
    // the worker resets the clock after finalizing the file
    wait("etime reset", || store.get_raw(tetime) == 0);
    let last = rec.report().usb.last.unwrap();
    assert!(last.starts_with("recorded"), "{last}");
    let (info, data) = read_all(&file).unwrap();
    assert_eq!((info.channels, info.bits), (2, 24));
    assert!(data.len() as f64 / 2.0 / 48_000.0 >= paused_at);
    // playback is not emulated
    store.set_raw(tstate, tape::PLAY, client).unwrap();
    wait("PLAY reverted", || store.get_raw(tstate) == tape::STOP);
    // X-Live card recorder
    store.set_raw(ustate, urec::REC, client).unwrap();
    wait("urec REC", || rec.report().usb.state == "REC");
    wait("urec etime", || store.get_raw(uetime) >= 1000);
    store.set_raw(ustate, urec::PPAUSE, client).unwrap();
    wait("urec pause", || rec.report().usb.state == "PAUSE");
    store.set_raw(ustate, urec::STOP, client).unwrap();
    wait("urec STOP", || rec.report().usb.state == "STOP");
    assert_eq!(
        std::fs::read_dir(dir.join("recordings/usb"))
            .unwrap()
            .count(),
        2
    );
    // a recording running at shutdown is finalized
    store.set_raw(tstate, tape::REC, client).unwrap();
    wait("REC again", || rec.report().usb.state == "REC");
    drop(usb);
    assert_eq!(rec.report().usb.state, "STOP");
    assert_eq!(store.get_raw(tstate), tape::STOP);
    stop.store(true, Relaxed);
    drop(audio.join().unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn start_request_takes_windows_paths() {
    for p in [r"C:\Users\x\rec", "c:/rec/x.wav", r"\\host\share\rec"] {
        let req = StartRequest::parse(&format!("ch/1@in f32 {p}")).unwrap();
        assert_eq!(req.path.as_deref(), Some(std::path::Path::new(p)), "{p}");
        assert_eq!(req.taps.len(), 1);
    }
    // a tap is never taken for a path
    assert_eq!(StartRequest::parse("mainlr ch/01-02").unwrap().path, None);
}
