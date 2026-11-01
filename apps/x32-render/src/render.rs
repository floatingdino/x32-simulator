//! The offline render: the daemon's console driven by a free-running loop over file input.
//!
//! Console: [`x32_sim::session::standalone`], i.e. exactly what the `x32-sim` daemon builds for
//! an audio session (power-on store, stereo-link mirroring, scene recall, routing with virtual
//! soundcheck, the real X32 strip blocks, attach, [`x32_sim::session::WARM_UP_CYCLES`] silent
//! cycles), then [`x32_engine::Console::cycle`] per engine block with card in 1..32 from the input plan
//! instead of the driver ring. Nothing waits for a clock, so a render is faster than real time
//! and bit-identical to what the daemon outputs for the same input from session start
//! (`tests/live_equivalence.rs`). Engine worker threads do not change the result.
//!
//! Three stages overlap, chunk by chunk ([`CHUNK_BLOCKS`] engine blocks):
//!
//! ```text
//!  x32-render-in   files -> decode / convert (sources in parallel) -> card in 1..32 chunk
//!  (caller)        Console::cycle per block (+ engine workers) -> tap lanes chunk
//!  x32-render-out  WAV encode, sample / true peak, BS.1770 loudness
//! ```
//!
//! Buffers circulate between the stages (two in flight each way), so nothing allocates per
//! chunk after start-up.

use std::path::PathBuf;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::time::Instant;

use x32_dsp::loudness::{LoudnessMeter, TruePeakMeter};
use x32_engine::{ConsoleConfig, EngineConfig, Port};
use x32_sim::session::{standalone, Recall};

use crate::inputs::{InputPlan, InputReader, CARD_INPUTS};
use crate::taps::TapSpec;
use crate::wav::{SampleFormat, WavWriter};

/// Engine blocks per I/O chunk.
pub const CHUNK_BLOCKS: usize = 128;

/// Render rates (the X32's).
pub const RATES: [u32; 2] = [44_100, 48_000];

/// One output file.
#[derive(Debug, Clone)]
pub struct Output {
    pub tap: TapSpec,
    pub path: PathBuf,
}

/// Render settings.
#[derive(Debug, Clone)]
pub struct RenderConfig {
    /// Render (console) rate: 48000 (default) or 44100.
    pub rate: u32,
    /// Engine block (the daemon's default is 64; bit-identity needs the same block).
    pub block: usize,
    /// Engine worker threads besides the render thread.
    pub workers: usize,
    /// Threads decoding / converting input files.
    pub io_threads: usize,
    /// Timeline range in frames: `[start, end)`; `end = None`: the inputs' end plus `tail`.
    pub start: u64,
    pub end: Option<u64>,
    pub tail: u64,
    pub outputs: Vec<Output>,
    pub format: SampleFormat,
    /// Virtual soundcheck (the daemon's default: on).
    pub soundcheck: bool,
    /// Convert inputs at another sample rate (else they are an error).
    pub resample: bool,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            rate: 48_000,
            block: 64,
            workers: default_workers(),
            io_threads: 4,
            start: 0,
            end: None,
            tail: 0,
            outputs: Vec::new(),
            format: SampleFormat::F32,
            soundcheck: true,
            resample: true,
        }
    }
}

/// Engine workers by default: the daemon's (cores - 1, at most 7).
pub fn default_workers() -> usize {
    EngineConfig::default().workers
}

/// Per-output result.
#[derive(Debug, Clone)]
pub struct TapResult {
    pub name: String,
    pub file: PathBuf,
    pub channels: usize,
    /// Sample peak (dBFS) over all channels.
    pub peak_dbfs: f64,
    /// BS.1770-4 true peak (dBTP) over all channels.
    pub true_peak_dbtp: f64,
    /// Integrated loudness (LUFS), 1-2 channel taps with signal above the gate.
    pub lufs_integrated: Option<f64>,
    /// Loudness range (LU, EBU Tech 3342).
    pub lra: Option<f64>,
    /// Maximum short-term (3 s) loudness.
    pub short_term_max: Option<f64>,
}

/// What a render did.
#[derive(Debug, Clone)]
pub struct RenderReport {
    pub frames: u64,
    pub seconds: f64,
    /// Wall time of the processing loop (I/O included, console build excluded).
    pub render_seconds: f64,
    pub build_seconds: f64,
    pub speed_x_realtime: f64,
    pub taps: Vec<TapResult>,
    /// Scene load summary.
    pub scene: String,
    /// Routing summary (virtual soundcheck, card strips).
    pub routing: String,
    /// Input conversion notes.
    pub notes: Vec<String>,
    /// Busy seconds of the input (decode / convert), engine and output (encode / meter)
    /// stages; the slowest bounds the render speed.
    pub stage_seconds: [f64; 3],
}

/// Progress of a render (called per chunk).
#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub elapsed: f64,
    pub rate: u32,
}

impl Progress {
    /// Fraction done.
    pub fn fraction(&self) -> f64 {
        self.done as f64 / self.total.max(1) as f64
    }

    /// Speed so far (x real time).
    pub fn speed(&self) -> f64 {
        self.done as f64 / self.rate as f64 / self.elapsed.max(1e-9)
    }
}

struct InChunk {
    card: Vec<Vec<f32>>,
    frames: usize,
}

struct OutChunk {
    /// Per output, per lane.
    lanes: Vec<Vec<Vec<f32>>>,
    frames: usize,
}

struct Sink {
    writer: WavWriter,
    loud: Option<LoudnessMeter>,
    tp: TruePeakMeter,
    peak: f32,
    inter: Vec<f32>,
    name: String,
    file: PathBuf,
    channels: usize,
}

fn db(x: f64) -> f64 {
    if x > 0.0 {
        20.0 * x.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// Render `plan` through the console recalled by `recall`, writing `cfg.outputs`.
pub fn render(
    recall: &Recall<'_>,
    plan: &InputPlan,
    cfg: &RenderConfig,
    mut progress: impl FnMut(Progress),
) -> Result<RenderReport, String> {
    if !RATES.contains(&cfg.rate) {
        return Err(format!(
            "render rate {} Hz: the X32 runs at 44100 or 48000 Hz",
            cfg.rate
        ));
    }
    if !(16..=1024).contains(&cfg.block) {
        return Err("block must be 16..1024".into());
    }
    if cfg.outputs.is_empty() {
        return Err("no outputs".into());
    }
    let notes = plan.validate(cfg.rate, cfg.resample)?;
    let end = match cfg.end {
        Some(e) => e,
        None => plan.end_frame(cfg.rate)? + cfg.tail,
    };
    if end <= cfg.start {
        return Err(format!(
            "empty range: start frame {} >= end frame {end}",
            cfg.start
        ));
    }
    let total = end - cfg.start;

    let t_build = Instant::now();
    let mut s = standalone(
        recall,
        cfg.soundcheck,
        ConsoleConfig {
            sample_rate: cfg.rate,
            block: cfg.block,
            engine: EngineConfig {
                workers: cfg.workers,
                rt_workers: false,
                ..EngineConfig::default()
            },
            ..ConsoleConfig::default()
        },
    )?;
    let build_seconds = t_build.elapsed().as_secs_f64();
    let scene = match (&recall.scene, &s.report) {
        (Some(p), Some(r)) => format!(
            "{}: {} lines, {} values applied, {} unknown, {} rejected",
            p.display(),
            r.lines,
            r.values_applied,
            r.unknown.len(),
            r.rejected.len()
        ),
        _ => "X32 power-on state".into(),
    };
    let routing = s.host.summary();
    let console = &mut s.console;

    let mut sinks = Vec::new();
    let mut ports: Vec<Vec<Option<Port>>> = Vec::new();
    for o in &cfg.outputs {
        if let Some(d) = o.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let w = o.tap.width();
        ports.push(o.tap.ports(console.topology()));
        sinks.push(Sink {
            writer: WavWriter::create_as(&o.path, w as u16, cfg.rate, cfg.format)
                .map_err(|e| format!("{}: {e}", o.path.display()))?,
            loud: (w <= 2).then(|| LoudnessMeter::new(w, cfg.rate as f64)),
            tp: TruePeakMeter::new(w),
            peak: 0.0,
            inter: Vec::new(),
            name: o.tap.name.clone(),
            file: o.path.clone(),
            channels: w,
        });
    }

    let block = cfg.block;
    let chunk = block * CHUNK_BLOCKS;
    let mut reader = InputReader::open(plan, cfg.rate, cfg.start, cfg.io_threads)?;
    let (in_tx, in_rx) = sync_channel::<Result<InChunk, String>>(2);
    let (in_back_tx, in_back_rx) = channel::<InChunk>();
    let (out_tx, out_rx) = sync_channel::<OutChunk>(2);
    let (out_back_tx, out_back_rx) = channel::<OutChunk>();
    for _ in 0..3 {
        let _ = in_back_tx.send(InChunk {
            card: vec![vec![0.0f32; chunk]; CARD_INPUTS],
            frames: 0,
        });
        let _ = out_back_tx.send(OutChunk {
            lanes: ports
                .iter()
                .map(|p| vec![vec![0.0; chunk]; p.len()])
                .collect(),
            frames: 0,
        });
    }
    let silence = vec![0.0f32; block];
    let t0 = Instant::now();

    let (sinks, stage_seconds) = std::thread::scope(|sc| -> Result<_, String> {
        // input stage
        let input = std::thread::Builder::new()
            .name("x32-render-in".into())
            .spawn_scoped(sc, move || {
                let mut done = 0u64;
                let mut busy = 0.0;
                while done < total {
                    let Ok(mut c) = in_back_rx.recv() else { break };
                    let n = ((total - done) as usize).min(chunk);
                    let t = Instant::now();
                    let r = reader.read(&mut c.card, n).map(|_| {
                        c.frames = n;
                        c
                    });
                    busy += t.elapsed().as_secs_f64();
                    let failed = r.is_err();
                    if in_tx.send(r).is_err() || failed {
                        break;
                    }
                    done += n as u64;
                }
                busy
            })
            .map_err(|e| e.to_string())?;
        // output stage
        let output = std::thread::Builder::new()
            .name("x32-render-out".into())
            .spawn_scoped(sc, move || -> Result<(Vec<Sink>, f64), String> {
                write_stage(sinks, out_rx, out_back_tx)
            })
            .map_err(|e| e.to_string())?;
        // engine stage (this thread)
        let res = engine_stage(
            console,
            &ports,
            &silence,
            total,
            (in_rx, in_back_tx),
            (out_tx, out_back_rx),
            |done| {
                progress(Progress {
                    done,
                    total,
                    elapsed: t0.elapsed().as_secs_f64(),
                    rate: cfg.rate,
                })
            },
        );
        let t_in = input.join().unwrap_or(0.0);
        let (sinks, t_out) = output
            .join()
            .map_err(|_| "output thread panicked".to_string())??;
        let t_engine = res?;
        Ok((sinks, [t_in, t_engine, t_out]))
    })?;

    let mut taps = Vec::new();
    for s in sinks {
        s.writer
            .finish()
            .map_err(|e| format!("{}: {e}", s.file.display()))?;
        taps.push(TapResult {
            name: s.name,
            file: s.file,
            channels: s.channels,
            peak_dbfs: db(s.peak as f64),
            true_peak_dbtp: s.tp.peak_dbtp(),
            lufs_integrated: s.loud.as_ref().and_then(|m| m.integrated_lufs()),
            lra: s.loud.as_ref().and_then(|m| m.loudness_range()),
            short_term_max: s
                .loud
                .as_ref()
                .map(|m| m.short_term_max())
                .filter(|v| v.is_finite()),
        });
    }
    let render_seconds = t0.elapsed().as_secs_f64();
    let seconds = total as f64 / cfg.rate as f64;
    Ok(RenderReport {
        frames: total,
        seconds,
        render_seconds,
        build_seconds,
        speed_x_realtime: seconds / render_seconds.max(1e-9),
        taps,
        scene,
        routing,
        notes,
        stage_seconds,
    })
}

type InLink = (Receiver<Result<InChunk, String>>, Sender<InChunk>);
type OutLink = (std::sync::mpsc::SyncSender<OutChunk>, Receiver<OutChunk>);

fn engine_stage(
    console: &mut x32_engine::Console,
    ports: &[Vec<Option<Port>>],
    silence: &[f32],
    total: u64,
    (in_rx, in_back): InLink,
    (out_tx, out_back): OutLink,
    mut progress: impl FnMut(u64),
) -> Result<f64, String> {
    let block = console.block();
    let mut done = 0u64;
    let mut busy = 0.0;
    while done < total {
        let mut c = in_rx
            .recv()
            .map_err(|_| "input stage stopped".to_string())??;
        let mut o = out_back
            .recv()
            .map_err(|_| "output stage stopped".to_string())?;
        let n = c.frames;
        let t = Instant::now();
        // whole engine blocks; the last one is zero-padded and trimmed on output
        let cycles = n.div_ceil(block);
        for u in c.card.iter_mut() {
            u[n..cycles * block].fill(0.0);
        }
        for cy in 0..cycles {
            let off = cy * block;
            let card = &c.card;
            console.cycle(
                |ch, buf| buf.copy_from_slice(&card[ch][off..off + block]),
                |_, _| {},
            );
            let keep = block.min(n - off);
            for (lanes, ps) in o.lanes.iter_mut().zip(ports) {
                for (lane, p) in lanes.iter_mut().zip(ps) {
                    let s = p.map_or(silence, |p| console.port(p));
                    lane[off..off + keep].copy_from_slice(&s[..keep]);
                }
            }
        }
        o.frames = n;
        busy += t.elapsed().as_secs_f64();
        let _ = in_back.send(c);
        out_tx
            .send(o)
            .map_err(|_| "output stage stopped".to_string())?;
        done += n as u64;
        progress(done);
    }
    Ok(busy)
}

fn write_stage(
    mut sinks: Vec<Sink>,
    rx: Receiver<OutChunk>,
    back: Sender<OutChunk>,
) -> Result<(Vec<Sink>, f64), String> {
    let mut busy = 0.0;
    while let Ok(o) = rx.recv() {
        let t = Instant::now();
        let n = o.frames;
        for (s, lanes) in sinks.iter_mut().zip(&o.lanes) {
            let planes: Vec<&[f32]> = lanes.iter().map(|l| &l[..n]).collect();
            let w = planes.len();
            s.inter.clear();
            s.inter.resize(n * w, 0.0);
            for (k, p) in planes.iter().enumerate() {
                for (i, &v) in p.iter().enumerate() {
                    s.inter[i * w + k] = v;
                    s.peak = s.peak.max(v.abs());
                }
            }
            s.writer
                .write_interleaved(&s.inter)
                .map_err(|e| format!("{}: {e}", s.file.display()))?;
            s.tp.push_planar(&planes);
            if let Some(m) = &mut s.loud {
                m.push_planar(&planes);
            }
        }
        busy += t.elapsed().as_secs_f64();
        let _ = back.send(o);
    }
    Ok((sinks, busy))
}
