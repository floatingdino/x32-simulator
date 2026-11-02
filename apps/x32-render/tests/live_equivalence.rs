//! X050 acceptance: an offline render equals the live engine's output, bit for bit, for the same
//! input.
//!
//! Live path: the daemon's session console ([`x32_sim::session::standalone`]: power-on store,
//! `Rivers.scn`, routing + virtual soundcheck, real strip blocks, warm-up) fed through the
//! driver ring exactly as `x32-sim` runs it: `x32_shm::sim::DriverSim` (the HAL driver's ring
//! logic) on a private shm name writes the DAW's playback, [`x32_sim::session::service`] (the
//! daemon's per-block RT function) processes it, the taps are read from the console after every
//! block and the card outs come back through the ring to the "DAW". One 64-frame engine block
//! per HAL cycle, lock-step.
//!
//! Offline path: [`x32_render::render`] from WAV files (24-bit and float, mono and stereo, a
//! length that is neither a block nor a chunk multiple) with 2 engine workers and 2 input threads.
//!
//! Compared: main LR, M/C, the bus 1-2 stem, matrix 1, control room, a channel's pre-fader tap,
//! and (second scene variant, PLAY routing with card outs patched from the outputs) card out
//! 1-32. Also: a render with 0 workers / 1 input thread / other chunking is byte-identical.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use x32_engine::{ConsoleConfig, EngineConfig, Port};
use x32_render::inputs::{plan_from_files, InputPlan, InputReader, CARD_INPUTS};
use x32_render::wav::{read_all, write_pcm, WavWriter};
use x32_render::{render, Output, Recall, RenderConfig, TapSpec};
use x32_shm::sim::DriverSim;
use x32_shm::{DaemonLink, OpenOptions, Segment, WakeMode, CHANNELS};

const FS: u32 = 48_000;
const FRAMES: usize = 48_000 + 1_000; // ~1 s, not a multiple of the block or the chunk
const BLOCK: usize = 64;

fn rivers() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn")
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("x32render-live-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Deterministic test material: bursts, tones, noise.
fn signal(kind: usize, i: usize) -> f32 {
    let t = i as f64 / FS as f64;
    let mut seed = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ kind as u64;
    seed ^= seed >> 29;
    let noise = (seed % 2001) as f64 / 1000.0 - 1.0;
    let v = match kind {
        0 => noise * (-(t % 0.25) * 30.0).exp() * 0.8, // kick-ish bursts
        1 => 0.5 * (2.0 * std::f64::consts::PI * 55.0 * t).sin(),
        2 => 0.3 * (2.0 * std::f64::consts::PI * 440.0 * t).sin() + 0.05 * noise,
        3 => 0.4 * (2.0 * std::f64::consts::PI * 220.0 * t).sin() * (t * 3.0).sin(),
        _ => 0.2 * noise,
    };
    v as f32
}

/// Card in 1 (24-bit), 3 (float), 5-6 (stereo float), 24 and 28 (24-bit).
fn inputs(dir: &Path) -> InputPlan {
    let mono24 = |name: &str, kind: usize| {
        let s: Vec<f32> = (0..FRAMES).map(|i| signal(kind, i)).collect();
        write_pcm(&dir.join(name), 1, FS, 24, &s).unwrap();
    };
    mono24("01-Kick.wav", 0);
    mono24("24-Vox.wav", 3);
    mono24("28-MD.wav", 4);
    let mut w = WavWriter::create(&dir.join("03-Bass.wav"), 1, FS).unwrap();
    w.write_interleaved(&(0..FRAMES).map(|i| signal(1, i)).collect::<Vec<_>>())
        .unwrap();
    w.finish().unwrap();
    let mut w = WavWriter::create(&dir.join("05-Keys.wav"), 2, FS).unwrap();
    let st: Vec<f32> = (0..FRAMES)
        .flat_map(|i| [signal(2, i), signal(3, i + 7)])
        .collect();
    w.write_interleaved(&st).unwrap();
    w.finish().unwrap();
    let plan = plan_from_files(&[dir.to_path_buf()]).unwrap();
    assert_eq!(plan.sources.len(), 5);
    plan
}

fn console_cfg(workers: usize) -> ConsoleConfig {
    ConsoleConfig {
        sample_rate: FS,
        block: BLOCK,
        engine: EngineConfig {
            workers,
            rt_workers: false,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    }
}

struct TmpName(String);
impl TmpName {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = format!("/x32r.{}.{}", std::process::id(), N.fetch_add(1, SeqCst));
        let _ = Segment::unlink(&n);
        Self(n)
    }
}
impl Drop for TmpName {
    fn drop(&mut self) {
        let _ = Segment::unlink(&self.0);
    }
}

/// The live path (see the module docs). Returns, per tap, planar lanes of `FRAMES` frames, and
/// card out 1-32 as received by the DAW (planar, aligned to the timeline).
fn live(
    plan: &InputPlan,
    recall: &Recall<'_>,
    soundcheck: bool,
    taps: &[TapSpec],
) -> (Vec<Vec<Vec<f32>>>, Vec<Vec<f32>>) {
    let mut s = x32_sim::session::standalone(recall, soundcheck, console_cfg(2)).unwrap();
    let ports: Vec<Vec<Option<Port>>> =
        taps.iter().map(|t| t.ports(s.console.topology())).collect();
    let name = TmpName::new();
    let create = OpenOptions {
        create: true,
        ..Default::default()
    };
    let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), FS);
    let mut link = DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
    let mut router = x32_hostio::router(x32_hostio::FeedSet::default(), BLOCK).1;
    drv.begin_epoch(FS);
    // the epoch's wake: the daemon adopts it before the first IO cycle, so the driver relies on
    // it from the first read (X069: DriverSim models the driver's join hysteresis)
    assert_eq!(
        x32_sim::session::service(&mut link, &mut s.console, &mut router),
        0
    );
    let delay = drv.segment().header().input_delay_frames as usize;

    // the DAW's playback: the same files through the same reader as a DAW would play them
    let total = FRAMES.div_ceil(BLOCK) * BLOCK + delay + 4 * BLOCK;
    let mut card = vec![vec![0.0f32; total]; CARD_INPUTS];
    InputReader::open(plan, FS, 0, 1)
        .unwrap()
        .read(&mut card, FRAMES)
        .unwrap();

    let mut out: Vec<Vec<Vec<f32>>> = ports.iter().map(|p| vec![Vec::new(); p.len()]).collect();
    let mut card_out = vec![vec![0.0f32; total]; CARD_INPUTS];
    let mut io = vec![0.0f32; BLOCK * CHANNELS];
    let mut processed = 0;
    let cycles = total / BLOCK;
    // the first HAL cycle writes device time 0 = timeline frame 0
    for k in -1..cycles as i64 {
        let now = k * BLOCK as i64;
        // HAL cycle: ReadInput(now - BLOCK) (what the DAW records), WriteMix(now + BLOCK)
        let ti = now - BLOCK as i64;
        drv.read_input(ti, &mut io, BLOCK, CHANNELS);
        for f in 0..BLOCK {
            // device time ti + f carries the card out of timeline frame ti + f - delay
            let d = ti + f as i64 - delay as i64;
            if (0..total as i64).contains(&d) {
                for (c, o) in card_out.iter_mut().enumerate() {
                    o[d as usize] = io[f * CHANNELS + c];
                }
            }
        }
        // timeline frame d plays at device time d
        let to = now + BLOCK as i64;
        let d0 = to as usize;
        for f in 0..BLOCK {
            for c in 0..CHANNELS {
                io[f * CHANNELS + c] = if c < CARD_INPUTS && d0 + f < total {
                    card[c][d0 + f]
                } else {
                    0.0
                };
            }
        }
        drv.write_output(to, &io, BLOCK, CHANNELS);
        link.heartbeat();
        let n = x32_sim::session::service(&mut link, &mut s.console, &mut router);
        assert!(n == 0 || n == BLOCK, "one block per HAL cycle, got {n}");
        if n == BLOCK {
            processed += 1;
            for (lanes, ps) in out.iter_mut().zip(&ports) {
                for (lane, p) in lanes.iter_mut().zip(ps) {
                    match p {
                        Some(p) => lane.extend_from_slice(s.console.port(*p)),
                        None => lane.extend_from_slice(&[0.0; BLOCK]),
                    }
                }
            }
        }
    }
    assert!(processed * BLOCK >= FRAMES, "{processed} blocks");
    assert_eq!(link.stats().underruns, 0);
    for lanes in &mut out {
        for l in lanes.iter_mut() {
            l.truncate(FRAMES);
        }
    }
    for o in &mut card_out {
        o.truncate(FRAMES);
    }
    (out, card_out)
}

fn offline(
    plan: &InputPlan,
    recall: &Recall<'_>,
    soundcheck: bool,
    taps: &[TapSpec],
    dir: &Path,
    workers: usize,
    io_threads: usize,
) -> Vec<Vec<Vec<f32>>> {
    let cfg = RenderConfig {
        rate: FS,
        block: BLOCK,
        workers,
        io_threads,
        outputs: taps
            .iter()
            .map(|t| Output {
                tap: t.clone(),
                path: dir.join(t.file_name()),
            })
            .collect(),
        soundcheck,
        ..RenderConfig::default()
    };
    let rep = render(recall, plan, &cfg, |_| {}).unwrap();
    assert_eq!(rep.frames, FRAMES as u64);
    taps.iter()
        .map(|t| {
            let (info, s) = read_all(&dir.join(t.file_name())).unwrap();
            let w = info.channels as usize;
            assert_eq!(info.frames as usize, FRAMES);
            (0..w)
                .map(|c| s.iter().skip(c).step_by(w).copied().collect())
                .collect()
        })
        .collect()
}

fn peak(v: &[f32]) -> f32 {
    v.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

fn assert_bit_exact(what: &str, a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len(), "{what}: length");
    if let Some(i) = (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits()) {
        panic!(
            "{what}: first difference at frame {i}: render {} vs live {}",
            a[i], b[i]
        );
    }
}

/// Rivers.scn (REC as saved) + virtual soundcheck (the daemon's default): mixes and stems.
#[test]
fn render_equals_live_engine_rivers_soundcheck() {
    let dir = tmp("sc");
    let plan = inputs(&tmp("sc-in"));
    let scene = rivers();
    // Rivers was saved with DCAs 1-5, 7, 8 muted (end of service): unmute them, as an engineer
    // would with `--set`, so main LR carries the mix
    let lines: Vec<String> = (1..=8).map(|n| format!("/dca/{n}/on ON")).collect();
    let recall = Recall {
        scene: Some(&scene),
        lines: &lines,
    };
    let taps: Vec<TapSpec> = ["mainlr", "mc", "bus/01-02", "mtx/1", "cr", "ch/24@pre"]
        .iter()
        .map(|t| TapSpec::parse(t).unwrap())
        .collect();
    let off = offline(&plan, &recall, true, &taps, &dir, 2, 2);
    let (live, _) = live(&plan, &recall, true, &taps);
    for ((t, a), b) in taps.iter().zip(&off).zip(&live) {
        for (k, (x, y)) in a.iter().zip(b).enumerate() {
            assert_bit_exact(&format!("{} lane {}", t.name, k + 1), x, y);
        }
    }
    let main_peak = peak(&off[0][0]).max(peak(&off[0][1]));
    eprintln!(
        "peaks: main {main_peak}, bus 1 {}, bus 2 {}, ch 24 pre {}",
        peak(&off[2][0]),
        peak(&off[2][1]),
        peak(&off[5][0])
    );
    assert!(main_peak > 1e-3, "main LR carries the mix: {main_peak}");
    assert!(peak(&off[5][0]) > 1e-3, "ch 24 hears card in 28");

    // engine workers, input threads and chunk phase do not change a render
    let dir2 = tmp("sc0");
    let again = offline(&plan, &recall, true, &taps, &dir2, 0, 1);
    for t in &taps {
        assert_eq!(
            std::fs::read(dir.join(t.file_name())).unwrap(),
            std::fs::read(dir2.join(t.file_name())).unwrap(),
            "{} differs between 2 and 0 workers",
            t.name
        );
    }
    assert_eq!(off, again);
}

/// Rivers in PLAY (card in N -> In N) without virtual soundcheck, card outs patched from the
/// outputs (`/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16`): card out 1-32 through the
/// driver ring equal the render's `card/1-32`.
#[test]
fn render_equals_live_engine_card_outs() {
    let dir = tmp("card");
    let plan = inputs(&tmp("card-in"));
    let scene = rivers();
    let lines = [
        "/config/routing PLAY".to_string(),
        "/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16".to_string(),
    ];
    let recall = Recall {
        scene: Some(&scene),
        lines: &lines,
    };
    let taps = vec![
        TapSpec::parse("card/1-32").unwrap(),
        TapSpec::parse("mainlr").unwrap(),
    ];
    let off = offline(&plan, &recall, false, &taps, &dir, 2, 2);
    let (live_taps, card_out) = live(&plan, &recall, false, &taps);
    for (k, (x, y)) in off[0].iter().zip(&card_out).enumerate() {
        assert_bit_exact(&format!("card out {} (ring)", k + 1), x, y);
    }
    for (k, (x, y)) in off[0].iter().zip(&live_taps[0]).enumerate() {
        assert_bit_exact(&format!("card out {} (port)", k + 1), x, y);
    }
    let active = card_out.iter().filter(|c| peak(c) > 1e-4).count();
    eprintln!("card outs with signal: {active}");
    assert!(active >= 2, "card outs carry the outputs: {active}");
}
