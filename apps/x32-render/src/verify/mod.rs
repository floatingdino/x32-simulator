//! Hardware verification kit (X062): compare recordings made through a real X32 with the
//! simulator's render of the same scene and signal, and fit the parameters the console really
//! behaves like.
//!
//! Workflow (`tools/verify-hardware/README.md`):
//! 1. `x32-verify gen --out kit` writes `suite.wav` (one mono test signal), one `.scn` per scene
//!    (`scenes/`) plus its store lines (`snippets/*.txt`), `session.RPP` (REAPER: every scene on
//!    one timeline), `manifest.json` and `run-sheet.md`.
//! 2. On the console: import the scenes, then per scene recall it, play `suite.wav` into card
//!    in 1 (X-USB) and record card out 1 (REAPER session or `capture.sh`).
//! 3. `x32-verify analyse --kit kit --recordings rec` (or `--session take.wav`) renders every
//!    scene through the simulator ([`render`]), aligns the recording on the pilot bursts,
//!    measures the deviation per suite section ([`Metric`]), fits the scene's [`scenes::Fit`]
//!    parameters to the recording and ranks its [`scenes::Hypo`] alternatives.
//!
//! Offline test of the whole chain without a console: `x32-verify simulate` renders the kit with
//! perturbed parameters ("a console that behaves differently") into recordings with a device
//! delay; `analyse` must flag them and recover the perturbation (`tests/verify_kit.rs`).
//!
//! Forked from wing-simulator `apps/wing-render/src/verify/mod.rs` @ 957b406 (gen, align, metrics,
//! reports); X32 adds the impulse section, session splitting, the fitter and hypotheses, and
//! renders in memory through [`x32_sim::session::standalone`] (the daemon's console).

pub mod analyze;
pub mod reaper;
pub mod scenes;
pub mod suite;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_model::{power_on, save_scene, Scene, ORIGIN_LOCAL};
use x32_sim::session::{standalone, Recall};

use crate::taps::TapSpec;
use crate::wav::{read_all, write_pcm};
use analyze::*;
use scenes::{base_lines, catalog, Fit, Hypo, SceneDef};
use suite::{Kind, Section, Suite, FS};

/// One measured deviation (recording minus render).
#[derive(Clone, Debug)]
pub struct Metric {
    pub kind: Kind,
    pub name: String,
    pub value: f64,
    pub tol: f64,
    /// `dB`, `ms`, `%`, `samples`.
    pub unit: &'static str,
    /// Where it was worst.
    pub at: String,
}

impl Metric {
    pub fn ok(&self) -> bool {
        self.value.is_finite() && self.value.abs() <= self.tol
    }
}

/// A fitted parameter.
#[derive(Clone, Debug)]
pub struct FitResult {
    pub label: String,
    pub path: String,
    pub nominal: f64,
    pub fitted: f64,
    /// RMS deviation (dB) of the fitted sections at the nominal and at the fitted value.
    pub rms_nominal: f64,
    pub rms_fitted: f64,
}

/// A ranked hypothesis.
#[derive(Clone, Debug)]
pub struct HypoResult {
    pub question: String,
    /// (alternative, RMS of recording-minus-render minus its expected curve, dB), best first.
    pub ranking: Vec<(String, f64)>,
}

/// Result for one scene.
#[derive(Clone, Debug)]
pub struct SceneReport {
    pub scene: String,
    pub area: &'static str,
    pub assumption: &'static str,
    /// Recording delay vs the render (ms): device latency + driver buffering.
    pub latency_ms: f64,
    /// Lag change between the start and end pilots (frames).
    pub drift_frames: f64,
    /// Pilot correlation score (1 = identical).
    pub align_score: f64,
    pub metrics: Vec<Metric>,
    pub fits: Vec<FitResult>,
    pub hypos: Vec<HypoResult>,
    pub notes: Vec<String>,
}

impl SceneReport {
    pub fn ok(&self) -> bool {
        self.metrics.iter().all(Metric::ok) && self.align_score > 0.3
    }
    pub fn worst(&self) -> Option<&Metric> {
        self.metrics
            .iter()
            .max_by(|a, b| (a.value.abs() / a.tol).total_cmp(&(b.value.abs() / b.tol)))
    }
}

// ---- scenes ---------------------------------------------------------------------------------------

/// Base patch plus the scene's lines.
pub fn scene_lines(def: &SceneDef) -> Vec<String> {
    let mut v = base_lines();
    v.extend(def.lines.iter().cloned());
    v
}

/// The scene as `.scn` text (power-on state + [`scene_lines`]); every line must apply.
pub fn scene_scn(def: &SceneDef) -> Result<String, String> {
    let store = power_on();
    for l in scene_lines(def) {
        store
            .apply_line(&l, ORIGIN_LOCAL)
            .map_err(|e| format!("{}: '{l}': {e:?}", def.name))?;
    }
    let notes: String = def
        .assumption
        .chars()
        .filter(|c| *c != '"')
        .take(60)
        .collect();
    Ok(save_scene(&store, &Scene::new(&def.name, &notes)))
}

/// Scene by name.
pub fn find_scene(name: &str) -> Option<SceneDef> {
    catalog().into_iter().find(|d| d.name == name)
}

// ---- gen ------------------------------------------------------------------------------------------

/// Write the kit into `out`: `suite.wav`, `scenes/*.scn`, `snippets/*.txt`, `session.RPP`,
/// `manifest.json`, `run-sheet.md`. Returns the scenes written.
pub fn gen(out: &Path, quick_only: bool) -> Result<Vec<SceneDef>, String> {
    let io = |e: std::io::Error| e.to_string();
    std::fs::create_dir_all(out.join("scenes")).map_err(io)?;
    std::fs::create_dir_all(out.join("snippets")).map_err(io)?;
    let suite = suite::build();
    write_pcm(&out.join("suite.wav"), 1, FS, 24, &suite.samples).map_err(io)?;
    let defs: Vec<SceneDef> = catalog()
        .into_iter()
        .filter(|s| s.quick || !quick_only)
        .collect();
    for d in &defs {
        std::fs::write(
            out.join("scenes").join(format!("{}.scn", d.name)),
            scene_scn(d)?,
        )
        .map_err(io)?;
        let mut snip = format!(
            "# {}: {}\n# X32 store lines on top of the power-on state (send them as OSC, or load scenes/{}.scn)\n",
            d.name, d.assumption, d.name
        );
        for l in scene_lines(d) {
            snip.push_str(&l);
            snip.push('\n');
        }
        std::fs::write(out.join("snippets").join(format!("{}.txt", d.name)), snip).map_err(io)?;
    }
    let names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
    std::fs::write(
        out.join("session.RPP"),
        reaper::session_rpp(&names, suite.seconds()),
    )
    .map_err(io)?;
    let manifest = json!({
        "suite_version": suite::VERSION,
        "sample_rate": FS,
        "suite_seconds": suite.seconds(),
        "capture_pad_seconds": 14,
        "session": {
            "gap_seconds": reaper::GAP_S,
            "slots": defs.iter().enumerate().map(|(i, d)| json!({
                "scene": d.name, "start_s": reaper::slot_start(i, suite.seconds()),
            })).collect::<Vec<_>>(),
        },
        "scenes": defs.iter().map(|d| json!({
            "name": d.name, "area": d.area, "assumption": d.assumption, "source": d.source,
            "tests": d.kinds.iter().map(|k| k.name()).collect::<Vec<_>>(),
            "fits": d.fits.iter().map(|f| f.label).collect::<Vec<_>>(),
            "quick": d.quick,
        })).collect::<Vec<_>>(),
        "sections": suite.sections.iter().map(|s| json!({
            "kind": s.kind.name(), "start_s": s.start as f64 / FS as f64, "end_s": s.end as f64 / FS as f64,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n",
    )
    .map_err(io)?;
    let mut sheet = format!(
        "# Run sheet\n\n{} scenes, suite {:.0} s. Save your current show first: recalling a kit scene replaces the \
         console's state (routing included).\n\nREAPER: open `session.RPP` (audio device = the X32's X-USB, 48 kHz), \
         record from the start; at each `RECALL <scene>` marker recall that scene on the console (all scopes, \
         safes off), the stimulus follows {:.0} s later. Or per scene: recall it and run \
         `tools/verify-hardware/capture.sh <kit> <scene> <recordings>`.\n\n",
        defs.len(),
        suite.seconds(),
        reaper::GAP_S
    );
    for (i, d) in defs.iter().enumerate() {
        sheet.push_str(&format!(
            "{}. [ ] `{}` (at {:.0} s) - {}: {}\n",
            i + 1,
            d.name,
            reaper::slot_start(i, suite.seconds()),
            d.area,
            d.assumption
        ));
    }
    std::fs::write(out.join("run-sheet.md"), sheet).map_err(io)?;
    Ok(defs)
}

// ---- render ---------------------------------------------------------------------------------------

/// A recording or render: card out 1 (Main L: the path under test) and card out 2 (Main R: channel
/// 2, the same input unprocessed, the alignment reference).
#[derive(Clone, Debug, Default)]
pub struct Take {
    pub main: Vec<f32>,
    pub dry: Vec<f32>,
}

impl Take {
    pub fn len(&self) -> usize {
        self.main.len()
    }
    pub fn is_empty(&self) -> bool {
        self.main.is_empty()
    }
    /// Frames `[a, b)` of both channels.
    pub fn slice(&self, a: usize, b: usize) -> Take {
        Take {
            main: self.main[a..b].to_vec(),
            dry: self.dry[a..b].to_vec(),
        }
    }
    /// Interleaved stereo (for WAV files).
    pub fn interleaved(&self) -> Vec<f32> {
        self.main
            .iter()
            .zip(&self.dry)
            .flat_map(|(a, b)| [*a, *b])
            .collect()
    }
}

/// Render `input` (card in 1) through the console recalled by `recall` (routing as the scene
/// sets it, no virtual soundcheck); returns card outs 1/2, `input.len() + tail` samples. The
/// daemon's console, single-threaded and deterministic.
pub fn render(recall: &Recall<'_>, input: &[f32], tail: usize) -> Result<Take, String> {
    let mut s = standalone(
        recall,
        false,
        ConsoleConfig {
            sample_rate: FS,
            block: 64,
            engine: EngineConfig {
                workers: 0,
                rt_workers: false,
                ..EngineConfig::default()
            },
            ..ConsoleConfig::default()
        },
    )?;
    let ports = TapSpec::parse("card/1-2")?.ports(s.console.topology());
    let (p1, p2) = (
        ports[0].ok_or("card out 1 has no port")?,
        ports[1].ok_or("card out 2 has no port")?,
    );
    let n = input.len() + tail;
    let block = s.console.block();
    let mut out = Vec::with_capacity(n + block);
    let mut dry = Vec::with_capacity(n + block);
    let mut i = 0;
    while i < n {
        s.console.cycle(
            |ch, b| {
                for (k, v) in b.iter_mut().enumerate() {
                    *v = if ch == 0 {
                        input.get(i + k).copied().unwrap_or(0.0)
                    } else {
                        0.0
                    };
                }
            },
            |_, _| {},
        );
        out.extend_from_slice(s.console.port(p1));
        dry.extend_from_slice(s.console.port(p2));
        i += block;
    }
    out.truncate(n);
    dry.truncate(n);
    Ok(Take { main: out, dry })
}

/// The scene's whole-suite render: from its `.scn` if given (what the user loaded), else from
/// its lines, plus `extra` lines (fits, perturbations).
pub fn render_scene(
    def: &SceneDef,
    scn: Option<&Path>,
    extra: &[String],
    suite: &Suite,
) -> Result<Take, String> {
    let mut lines = if scn.is_some() {
        Vec::new()
    } else {
        scene_lines(def)
    };
    lines.extend(extra.iter().cloned());
    render(
        &Recall {
            scene: scn,
            lines: &lines,
        },
        &suite.samples,
        FS as usize,
    )
}

/// Render the suite from 1 s before the section preceding the first of `kinds` to the end of
/// the last of them (card out 1, suite-length buffer, zero elsewhere): the fitter's render. The
/// preceding section reproduces the state carried into the fitted ones (a slow gate release
/// after the sweep, a reverb tail after the tones).
fn render_sections(
    def: &SceneDef,
    scn: Option<&Path>,
    extra: &[String],
    suite: &Suite,
    kinds: &[Kind],
) -> Result<Vec<f32>, String> {
    let mut lines = if scn.is_some() {
        Vec::new()
    } else {
        scene_lines(def)
    };
    lines.extend(extra.iter().cloned());
    let mut out = vec![0.0f32; suite.samples.len() + FS as usize];
    let end = kinds
        .iter()
        .map(|&k| suite.section(k).end)
        .max()
        .unwrap_or(0);
    // start one section early (its history: a gate still releasing after the sweep, a reverb
    // tail after the tones), or at the suite's start
    let first = kinds
        .iter()
        .filter_map(|&k| suite.sections.iter().position(|s| s.kind == k))
        .min()
        .unwrap_or(0);
    let start = if first == 0 {
        0
    } else {
        suite.sections[first - 1].start.saturating_sub(FS as usize)
    };
    let y = render(
        &Recall {
            scene: scn,
            lines: &lines,
        },
        &suite.samples[start..end],
        FS as usize / 2,
    )?
    .main;
    out[start..start + y.len()].copy_from_slice(&y);
    Ok(out)
}

/// A recording (48 kHz required): channel 1 = card out 1, channel 2 = card out 2 (a mono file
/// is used for both; alignment then relies on the processed signal's pilots).
pub fn read_recording(path: &Path) -> Result<Take, String> {
    let (info, v) = read_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if info.sample_rate != FS {
        return Err(format!(
            "{}: sample rate {} (need {FS}): set the recorder/console to 48 kHz",
            path.display(),
            info.sample_rate
        ));
    }
    let ch = info.channels as usize;
    Ok(Take {
        main: v.chunks(ch).map(|c| c[0]).collect(),
        dry: v.chunks(ch).map(|c| c[ch.min(2) - 1]).collect(),
    })
}

// ---- alignment ------------------------------------------------------------------------------------

/// Where the recording sits relative to the render.
#[derive(Clone, Copy, Debug)]
pub struct Alignment {
    /// Lag at the first pilot (recording index - render index).
    pub lag0: i64,
    pub drift: f64,
    pub score: f64,
    p0: usize,
    span: f64,
}

impl Alignment {
    /// A known constant lag (tests, recordings aligned by other means).
    pub fn fixed(suite: &Suite, lag: i64) -> Self {
        Self {
            lag0: lag,
            drift: 0.0,
            score: 1.0,
            p0: suite.pilot.0,
            span: (suite.end_pilot - suite.pilot.0) as f64,
        }
    }

    /// Lag at suite frame `t` (linear drift between the pilots).
    pub fn lag_at(&self, t: usize) -> i64 {
        (self.lag0 as f64 + self.drift * (t as f64 - self.p0 as f64) / self.span).round() as i64
    }
}

/// Align `rec` with `reference` on the pilots (the pilot is pre-roll noise: its render through
/// the scene is what the recording must contain).
pub fn align(suite: &Suite, reference: &Take, rec: &Take) -> Result<Alignment, String> {
    let (reference, rec) = if rec.dry.iter().any(|v| *v != 0.0) && rec.dry != rec.main {
        (&reference.dry[..], &rec.dry[..])
    } else {
        (&reference.main[..], &rec.main[..])
    };
    let (p0, pl) = suite.pilot;
    let needle = &reference[p0..p0 + pl];
    let hay_len = rec.len().min(FS as usize * 12);
    let (pos, score) = locate(&rec[..hay_len], needle).ok_or("recording too short")?;
    let lag0 = pos as i64 - p0 as i64;
    let pe = suite.end_pilot as i64 + lag0;
    let margin = (FS / 10) as i64;
    let (a, b) = (
        (pe - margin).max(0) as usize,
        (pe + pl as i64 + margin) as usize,
    );
    if b > rec.len() {
        return Err(
            "recording ends before the end pilot: record at least 8 s longer than the suite".into(),
        );
    }
    let reference_end = &reference[suite.end_pilot..suite.end_pilot + pl];
    let (pos_e, _) = locate(&rec[a..b], reference_end).ok_or("recording too short")?;
    let lag1 = (a + pos_e) as i64 - suite.end_pilot as i64;
    Ok(Alignment {
        lag0,
        drift: (lag1 - lag0) as f64,
        score,
        p0,
        span: (suite.end_pilot - p0) as f64,
    })
}

type Cut<'a> = dyn Fn(usize, usize) -> Option<(&'a [f32], &'a [f32])> + 'a;

/// `cut(s, e)`: the render's `[s, e)` and the recording's matching span.
fn cutter<'a>(
    reference: &'a [f32],
    rec: &'a [f32],
    al: Alignment,
    sec: &Section,
) -> impl Fn(usize, usize) -> Option<(&'a [f32], &'a [f32])> + 'a {
    let lag = al.lag_at((sec.start + sec.end) / 2);
    move |s: usize, e: usize| {
        let (rs, re) = (s as i64 + lag, e as i64 + lag);
        (rs >= 0 && re as usize <= rec.len() && e <= reference.len())
            .then(|| (&reference[s..e], &rec[rs as usize..re as usize]))
    }
}

// ---- compare --------------------------------------------------------------------------------------

/// Measure every section the scene lists.
pub fn compare(
    def: &SceneDef,
    suite: &Suite,
    reference: &Take,
    rec: &Take,
) -> Result<SceneReport, String> {
    let al = align(suite, reference, rec)?;
    let (reference, rec) = (&reference.main[..], &rec.main[..]);
    let mut notes = Vec::new();
    if al.drift.abs() > 2.0 {
        notes.push(format!(
            "clock drift {:+.0} frames over the suite: play and record on the same device clock",
            al.drift
        ));
    }
    if al.score < 0.5 {
        notes.push(format!(
            "weak pilot match (score {:.2}): wrong scene recalled or recording clipped?",
            al.score
        ));
    }
    let mut metrics = Vec::new();
    for &kind in &def.kinds {
        let sec = suite.section(kind);
        let cut = cutter(reference, rec, al, sec);
        let m = match kind {
            Kind::Fr => fr(sec, &cut),
            Kind::Stairs => stairs(sec, &cut),
            Kind::Steps => steps(sec, &cut),
            Kind::Bursts => bursts(sec, &cut),
            Kind::Tone => tone(sec, &cut),
            Kind::Ir => ir(sec, &cut),
        };
        match m {
            Some(m) => metrics.extend(m),
            None => notes.push(format!(
                "{}: recording too short for this section",
                kind.name()
            )),
        }
    }
    Ok(SceneReport {
        scene: def.name.clone(),
        area: def.area,
        assumption: def.assumption,
        latency_ms: al.lag0 as f64 / FS as f64 * 1e3,
        drift_frames: al.drift,
        align_score: al.score,
        metrics,
        fits: Vec::new(),
        hypos: Vec::new(),
        notes,
    })
}

fn metric(
    kind: Kind,
    name: &str,
    value: f64,
    tol: f64,
    unit: &'static str,
    at: impl Into<String>,
) -> Metric {
    Metric {
        kind,
        name: name.into(),
        value,
        tol,
        unit,
        at: at.into(),
    }
}

/// 1/3-octave band level differences (Hz, dB) over the sweep, bands within 60 dB of the top.
fn fr_residual(sec: &Section, cut: &Cut) -> Option<Vec<(f64, f64)>> {
    let (rf, rc) = cut(sec.start, sec.end)?;
    let ks = -16..=13; // 25 Hz .. 16 kHz
    let (pf, pr) = (
        third_octave_power(rf, FS as f64, ks.clone()),
        third_octave_power(rc, FS as f64, ks),
    );
    let top = pf.iter().map(|b| b.1).fold(0.0, f64::max);
    Some(
        pf.iter()
            .zip(&pr)
            .filter(|(a, _)| a.1 >= top * 1e-6)
            .map(|(a, b)| (a.0, 10.0 * (b.1.max(1e-30) / a.1).log10()))
            .collect(),
    )
}

fn fr(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let d = fr_residual(sec, cut)?;
    let w = d.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))?;
    let mean = d.iter().map(|x| x.1).sum::<f64>() / d.len().max(1) as f64;
    Some(vec![
        metric(
            Kind::Fr,
            "response, worst 1/3-octave band",
            w.1,
            1.0,
            "dB",
            format!("{:.0} Hz", w.0),
        ),
        metric(Kind::Fr, "response, mean level", mean, 1.0, "dB", ""),
    ])
}

/// Settled level difference per stair step: (dB, input level).
fn stairs_residual(sec: &Section, cut: &Cut) -> Option<Vec<(f64, f64)>> {
    let mut d = Vec::new();
    for &(_, e, lvl) in &sec.items {
        let (rf, rc) = cut(e - FS as usize * 15 / 100, e - FS as usize / 100)?;
        // gated / expanded steps count down to a -110 dBFS floor
        let (lr, lc) = (rms_db(rf).max(-110.0), rms_db(rc).max(-110.0));
        if lr.max(lc) > -100.0 {
            d.push((lc - lr, lvl));
        }
    }
    Some(d)
}

fn stairs(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let d = stairs_residual(sec, cut)?;
    let mean = d.iter().map(|x| x.0).sum::<f64>() / d.len().max(1) as f64;
    let w = d.iter().max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))?;
    let shape = d
        .iter()
        .max_by(|a, b| (a.0 - mean).abs().total_cmp(&(b.0 - mean).abs()))?;
    Some(vec![
        metric(
            Kind::Stairs,
            "static level, worst step",
            w.0,
            1.0,
            "dB",
            format!("{} dBFS in", w.1),
        ),
        metric(
            Kind::Stairs,
            "static level, mean offset",
            mean,
            1.0,
            "dB",
            "",
        ),
        metric(
            Kind::Stairs,
            "static curve shape (worst step minus mean)",
            shape.0 - mean,
            0.75,
            "dB",
            format!("{} dBFS in", shape.1),
        ),
    ])
}

/// 5 ms RMS envelope difference (dB) every `hop_ms`, where either side is above -75 dB.
fn envelope_residual(rf: &[f32], rc: &[f32], skip_ms: usize, hop_ms: usize) -> Vec<f64> {
    let (ef, ec) = (
        envelope_db(rf, FS as usize / 200, FS as usize / 1000),
        envelope_db(rc, FS as usize / 200, FS as usize / 1000),
    );
    ef.iter()
        .zip(&ec)
        .enumerate()
        .filter(|(i, (a, b))| *i >= skip_ms && i % hop_ms == 0 && (**a > -75.0 || **b > -75.0))
        .map(|(_, (a, b))| b - a)
        .collect()
}

fn envelope_dev(rf: &[f32], rc: &[f32], skip_ms: usize) -> (f64, f64) {
    let (ef, ec) = (
        envelope_db(rf, FS as usize / 200, FS as usize / 1000),
        envelope_db(rc, FS as usize / 200, FS as usize / 1000),
    );
    let mut worst = (0.0f64, 0.0f64);
    for (i, (a, b)) in ef.iter().zip(&ec).enumerate() {
        if i < skip_ms || (*a < -75.0 && *b < -75.0) {
            continue;
        }
        let d = b - a;
        if d.abs() > worst.0.abs() {
            worst = (d, i as f64);
        }
    }
    worst
}

fn steps(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let (mut up, mut down, mut fin) = (Vec::new(), Vec::new(), Vec::new());
    let mut worst_env = (0.0f64, 0.0f64);
    for (i, &(s, e, _)) in sec.items.iter().enumerate().skip(1) {
        let (rf, rc) = cut(s, e)?;
        let (ef, ec) = (
            envelope_db(rf, FS as usize / 200, FS as usize / 1000),
            envelope_db(rc, FS as usize / 200, FS as usize / 1000),
        );
        let (ef, ec) = (&ef[3..], &ec[3..]);
        if let (Some(a), Some(b)) = (settle_time_ms(ef, 1.0, 1.5), settle_time_ms(ec, 1.0, 1.5)) {
            let r = 20.0 * (b.max(0.5) / a.max(0.5)).log10();
            if i % 2 == 1 {
                up.push(r)
            } else {
                down.push(r)
            }
        }
        let tail = ef.len() * 4 / 5;
        let mean = |x: &[f64]| x[tail..].iter().sum::<f64>() / (x.len() - tail) as f64;
        fin.push(mean(ec) - mean(ef));
        let (d, at) = envelope_dev(rf, rc, 8);
        if d.abs() > worst_env.0.abs() {
            worst_env = (d, at + i as f64 * 1500.0);
        }
    }
    let avg = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    let mut m = Vec::new();
    if let Some(v) = avg(&up) {
        m.push(metric(
            Kind::Steps,
            "settling time after +30 dB step (rec/ref)",
            v,
            6.0,
            "dB",
            "",
        ));
    }
    if let Some(v) = avg(&down) {
        m.push(metric(
            Kind::Steps,
            "settling time after -30 dB step (rec/ref)",
            v,
            6.0,
            "dB",
            "",
        ));
    }
    m.push(metric(
        Kind::Steps,
        "settled level after step",
        avg(&fin)?,
        1.0,
        "dB",
        "",
    ));
    m.push(metric(
        Kind::Steps,
        "envelope, worst point",
        worst_env.0,
        4.0,
        "dB",
        format!("{:.0} ms into the section", worst_env.1),
    ));
    Some(m)
}

fn bursts(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let mut worst = (0.0f64, 0.0f64);
    for &(s, e, lvl) in &sec.items {
        let (m0, m1) = (s + (e - s) / 10, e - (e - s) / 10);
        let (rf, rc) = cut(m0, m1)?;
        let (lr, lc) = (rms_db(rf), rms_db(rc));
        if lr > -80.0 && (lc - lr).abs() > worst.0.abs() {
            worst = (lc - lr, lvl);
        }
    }
    let (rf, rc) = cut(sec.start, sec.end)?;
    let (d, at) = envelope_dev(rf, rc, 8);
    Some(vec![
        metric(
            Kind::Bursts,
            "burst level, worst burst",
            worst.0,
            1.5,
            "dB",
            format!("{} dBFS in", worst.1),
        ),
        metric(
            Kind::Bursts,
            "envelope, worst point",
            d,
            4.0,
            "dB",
            format!("{at:.0} ms into the section"),
        ),
    ])
}

/// (f0, harmonic number, ref dB re fundamental, rec dB re fundamental, rec - ref level dB).
type Harmonic = (f64, usize, f64, f64, f64);

/// Harmonics H2..H5 (dB re fundamental, floored at -100) of both tones, rec and ref.
fn tone_harmonics(sec: &Section, cut: &Cut) -> Option<Vec<Harmonic>> {
    let mut v = Vec::new();
    for &(s, e, f0) in &sec.items {
        let (a, b) = (s + FS as usize * 6 / 10, e - FS as usize / 10);
        let (rf, rc) = cut(a, b)?;
        let n = (b - a).next_power_of_two();
        let (pf, pc) = (power_spectrum(rf, n), power_spectrum(rc, n));
        let lvl = rms_db(rc) - rms_db(rf);
        for h in 2..=5 {
            if let (Some(x), Some(y)) = (
                harmonic_db(&pf, n, FS as f64, f0, h),
                harmonic_db(&pc, n, FS as f64, f0, h),
            ) {
                v.push((f0, h, x.max(-100.0), y.max(-100.0), lvl));
            }
        }
    }
    Some(v)
}

fn tone(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let hs = tone_harmonics(sec, cut)?;
    let mut m = Vec::new();
    for &(_, _, f0) in &sec.items {
        let mine: Vec<_> = hs.iter().filter(|x| x.0 == f0).collect();
        let worst = mine
            .iter()
            .filter(|x| x.2.max(x.3) > -90.0)
            .max_by(|a, b| (a.3 - a.2).abs().total_cmp(&(b.3 - b.2).abs()));
        let thd = |sel: fn(&&Harmonic) -> f64| {
            mine.iter().map(|x| 10f64.powf(sel(x) / 10.0)).sum::<f64>()
        };
        let (tf, tc) = (thd(|x| x.2), thd(|x| x.3));
        let name = format!("{f0:.0} Hz");
        m.push(metric(
            Kind::Tone,
            &format!("{name}: worst harmonic (rec minus ref, dB re fundamental)"),
            worst.map_or(0.0, |w| w.3 - w.2),
            6.0,
            "dB",
            worst.map_or(String::new(), |w| format!("H{}", w.1)),
        ));
        m.push(metric(
            Kind::Tone,
            &format!("{name}: THD H2-H5 (rec/ref)"),
            10.0 * (tc.max(1e-12) / tf.max(1e-12)).log10(),
            6.0,
            "dB",
            format!(
                "ref {:.4} %, rec {:.4} %",
                tf.sqrt() * 100.0,
                tc.sqrt() * 100.0
            ),
        ));
        m.push(metric(
            Kind::Tone,
            &format!("{name}: level"),
            mine.first().map_or(0.0, |x| x.4),
            1.0,
            "dB",
            "",
        ));
    }
    Some(m)
}

/// Schroeder curve differences (dB every 10 ms while the render's curve is above -40 dB) of
/// every impulse.
fn ir_residual(sec: &Section, cut: &Cut) -> Option<Vec<f64>> {
    let hop = FS as usize / 100;
    let mut v = Vec::new();
    for &(s, e, _) in &sec.items {
        let (rf, rc) = cut(s, e)?;
        let (cf, cc) = (
            schroeder_mid_db(rf, FS as f64, hop),
            schroeder_mid_db(rc, FS as f64, hop),
        );
        v.extend(
            cf.iter()
                .zip(&cc)
                .take_while(|(a, _)| **a > -40.0)
                .map(|(a, b)| b - a),
        );
    }
    Some(v)
}

fn ir(sec: &Section, cut: &Cut) -> Option<Vec<Metric>> {
    let hop = FS as usize / 100;
    let mut m = Vec::new();
    let &(s, e, _) = sec.items.first()?;
    let (rf, rc) = cut(s, e)?;
    let (cf, cc) = (
        schroeder_mid_db(rf, FS as f64, hop),
        schroeder_mid_db(rc, FS as f64, hop),
    );
    match (
        rt60_from_schroeder(&cf, FS as f64, hop),
        rt60_from_schroeder(&cc, FS as f64, hop),
    ) {
        (Some(a), Some(b)) => m.push(metric(
            Kind::Ir,
            "RT60 500 Hz-2 kHz (rec/ref - 1)",
            (b / a - 1.0) * 100.0,
            15.0,
            "%",
            format!("ref {a:.2} s, rec {b:.2} s"),
        )),
        (a, b) => m.push(metric(
            Kind::Ir,
            "RT60 500 Hz-2 kHz",
            if a.is_some() == b.is_some() {
                0.0
            } else {
                f64::INFINITY
            },
            15.0,
            "%",
            "no decay to -25 dB in one of them",
        )),
    }
    if let (Some(a), Some(b)) = (first_arrival(rf, 0.1), first_arrival(rc, 0.1)) {
        m.push(metric(
            Kind::Ir,
            "first arrival (-20 dB re peak), rec minus ref",
            (b as f64 - a as f64) / FS as f64 * 1000.0,
            1.0,
            "ms",
            format!("ref {:.2} ms", a as f64 / FS as f64 * 1000.0),
        ));
    }
    let d = ir_residual(sec, cut)?;
    let w = d
        .iter()
        .fold(0.0f64, |a, &x| if x.abs() > a.abs() { x } else { a });
    m.push(metric(
        Kind::Ir,
        "energy decay curve, worst point",
        w,
        3.0,
        "dB",
        "",
    ));
    Some(m)
}

/// RMS of the recording's noise floor: card out 1 in the silence before the first pilot.
pub fn noise_floor_rms(suite: &Suite, rec: &Take, al: Alignment) -> f64 {
    let (a, b) = (
        FS as i64 / 20 + al.lag0,
        suite.pilot.0 as i64 - FS as i64 / 20 + al.lag0,
    );
    if a < 0 || b <= a || b as usize > rec.main.len() {
        return 0.0;
    }
    10f64.powf(rms_db(&rec.main[a as usize..b as usize]) / 20.0)
}

/// Add deterministic white noise of RMS `rms` (no-op below -140 dBFS).
pub fn add_noise(x: &mut [f32], rms: f64) {
    if rms < 1e-7 {
        return;
    }
    let a = rms * 3f64.sqrt();
    let mut s = 0x9e37_79b9u32;
    for v in x.iter_mut() {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        *v += (a * (s as f64 / u32::MAX as f64 * 2.0 - 1.0)) as f32;
    }
}

// ---- fit / hypotheses -----------------------------------------------------------------------------

/// The fitter's objective over `kinds`: one residual vector (dB) per section.
fn residuals(
    kinds: &[Kind],
    suite: &Suite,
    reference: &[f32],
    rec: &[f32],
    al: Alignment,
) -> Vec<f64> {
    let mut v = Vec::new();
    for &k in kinds {
        let sec = suite.section(k);
        let cut = cutter(reference, rec, al, sec);
        let r: Option<Vec<f64>> = match k {
            Kind::Fr => fr_residual(sec, &cut).map(|d| d.into_iter().map(|x| x.1).collect()),
            Kind::Stairs => {
                stairs_residual(sec, &cut).map(|d| d.into_iter().map(|x| x.0).collect())
            }
            Kind::Steps | Kind::Bursts => {
                cut(sec.start, sec.end).map(|(a, b)| envelope_residual(a, b, 8, 2))
            }
            Kind::Tone => tone_harmonics(sec, &cut)
                .map(|h| h.into_iter().flat_map(|x| [x.3 - x.2, x.4]).collect()),
            Kind::Ir => ir_residual(sec, &cut),
        };
        v.extend(r.unwrap_or_default());
    }
    v
}

fn rms(v: &[f64]) -> f64 {
    (v.iter().map(|x| x * x).sum::<f64>() / v.len().max(1) as f64).sqrt()
}

/// Fit one parameter (`fixed`: lines applied first, e.g. earlier fits): coarse grid then
/// golden-section refinement around the best point. `evals` bounds the renders (>= 5).
#[allow(clippy::too_many_arguments)]
pub fn fit_param(
    def: &SceneDef,
    scn: Option<&Path>,
    fixed: &[String],
    fit: &Fit,
    suite: &Suite,
    rec: &Take,
    al: Alignment,
    evals: usize,
) -> Result<FitResult, String> {
    let noise_rms = noise_floor_rms(suite, rec, al);
    let to_u = |x: f64| if fit.log { x.ln() } else { x };
    let from_u = |u: f64| if fit.log { u.exp() } else { u };
    let (lo, hi) = (to_u(fit.lo), to_u(fit.hi));
    let mut cache: Vec<(f64, f64)> = Vec::new();
    let mut eval = |u: f64| -> Result<f64, String> {
        let x = from_u(u);
        let mut lines = fixed.to_vec();
        lines.push(format!("{} {}", fit.path, fmt_value(x)));
        let mut reference = render_sections(def, scn, &lines, suite, &fit.kinds)?;
        add_noise(&mut reference, noise_rms);
        let r = rms(&residuals(&fit.kinds, suite, &reference, &rec.main, al));
        cache.push((x, r));
        Ok(r)
    };
    let grid = 5.min(evals);
    let mut best = (lo, f64::INFINITY);
    let step = (hi - lo) / (grid - 1) as f64;
    for i in 0..grid {
        let u = lo + step * i as f64;
        let r = eval(u)?;
        if r < best.1 {
            best = (u, r);
        }
    }
    // golden section on [best - step, best + step]
    let (mut a, mut b) = ((best.0 - step).max(lo), (best.0 + step).min(hi));
    let g = (5f64.sqrt() - 1.0) / 2.0;
    let (mut c, mut d) = (b - g * (b - a), a + g * (b - a));
    let mut left = evals.saturating_sub(grid);
    if left >= 2 {
        let (mut fc, mut fd) = (eval(c)?, eval(d)?);
        left -= 2;
        while left > 0 {
            if fc < fd {
                b = d;
                d = c;
                fd = fc;
                c = b - g * (b - a);
                fc = eval(c)?;
            } else {
                a = c;
                c = d;
                fc = fd;
                d = a + g * (b - a);
                fd = eval(d)?;
            }
            left -= 1;
        }
    }
    let (fitted, rms_fitted) = cache
        .iter()
        .copied()
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .unwrap_or((fit.nominal, f64::NAN));
    let mut reference = render_sections(def, scn, fixed, suite, &fit.kinds)?;
    add_noise(&mut reference, noise_rms);
    let rms_nominal = rms(&residuals(&fit.kinds, suite, &reference, &rec.main, al));
    Ok(FitResult {
        label: fit.label.into(),
        path: fit.path.clone(),
        nominal: fit.nominal,
        fitted,
        rms_nominal,
        rms_fitted,
    })
}

/// A value as store-line text.
fn fmt_value(x: f64) -> String {
    if x.abs() >= 100.0 {
        format!("{x:.1}")
    } else {
        format!("{x:.3}")
    }
}

/// Expected recording-minus-render per alternative (label, (Hz or 0, dB)); the simulator's own
/// choice first (all zero).
pub fn hypothesis_curves(h: Hypo, freqs: &[f64]) -> (String, Vec<(String, Vec<f64>)>) {
    use x32_blocks::eq::{param as p, Eq, EqKind, DEFAULT_DISCRETISATION};
    use x32_dsp::biquad::{butterworth, CutKind};
    use x32_dsp::design::Discretisation;
    let fs = FS as f64;
    let eq_db = |kind: EqKind,
                 band: usize,
                 ty: x32_blocks::eq::BandType,
                 f: f64,
                 g: f64,
                 q: f64,
                 rate: f64,
                 d: Discretisation| {
        let mut e = Eq::new(kind);
        e.prepare(rate);
        e.set_discretisation(d);
        for b in 0..kind.bands() {
            e.set_param(p::band(b, p::GAIN), 0.0);
        }
        e.set_param(p::ON, 1.0);
        e.set_param(p::band(band, p::TYPE), ty as usize as f32);
        e.set_param(p::band(band, p::FREQ), f as f32);
        e.set_param(p::band(band, p::GAIN), g as f32);
        e.set_param(p::band(band, p::Q), q as f32);
        freqs
            .iter()
            .map(|&x| e.magnitude_db(x))
            .collect::<Vec<f64>>()
    };
    let zero = vec![0.0; freqs.len()];
    match h {
        Hypo::PanLaw => (
            "centre pan law on Main L".into(),
            vec![
                ("-3 dB constant power (simulator)".into(), zero.clone()),
                (
                    "0 dB (no centre attenuation)".into(),
                    vec![3.0; freqs.len()],
                ),
                ("-4.5 dB".into(), vec![-1.5; freqs.len()]),
                ("-6 dB (linear)".into(), vec![-3.0; freqs.len()]),
            ],
        ),
        Hypo::LowcutSlope { order, fc } => {
            let resp = |o: usize| -> Vec<f64> {
                let s = butterworth(CutKind::Highpass, fs, fc, o);
                freqs
                    .iter()
                    .map(|&f| 20.0 * s.response(fs, f).norm().max(1e-12).log10())
                    .collect()
            };
            let sim = resp(order);
            let mut alts = vec![(
                format!("{} dB/oct Butterworth (simulator)", order * 6),
                zero.clone(),
            )];
            for o in [2, 3, 4].into_iter().filter(|&o| o != order) {
                alts.push((
                    format!("{} dB/oct Butterworth", o * 6),
                    resp(o).iter().zip(&sim).map(|(a, b)| a - b).collect(),
                ));
            }
            (format!("low-cut slope at {fc:.0} Hz"), alts)
        }
        Hypo::EqDiscretisation { ty, f, g, q } => {
            let sim = eq_db(EqKind::Input, 2, ty, f, g, q, fs, DEFAULT_DISCRETISATION);
            let mut alts = vec![(
                format!("{DEFAULT_DISCRETISATION:?} (simulator)"),
                zero.clone(),
            )];
            for d in [Discretisation::Bilinear, Discretisation::Matched] {
                if d != DEFAULT_DISCRETISATION {
                    let c = eq_db(EqKind::Input, 2, ty, f, g, q, fs, d);
                    alts.push((
                        format!("{d:?}"),
                        c.iter().zip(&sim).map(|(a, b)| a - b).collect(),
                    ));
                }
            }
            let disp = eq_db(
                EqKind::Input,
                2,
                ty,
                f,
                g,
                q,
                96_000.0,
                Discretisation::Bilinear,
            );
            alts.push((
                "as X32-Edit draws it (96 kHz design)".into(),
                disp.iter().zip(&sim).map(|(a, b)| a - b).collect(),
            ));
            (format!("{} discretisation near Nyquist", ty.key()), alts)
        }
        Hypo::XoverEq2 { f, g, q } => {
            let peq = eq_db(
                EqKind::MainMatrix,
                1,
                x32_blocks::eq::BandType::Peq,
                f,
                g,
                q,
                fs,
                DEFAULT_DISCRETISATION,
            );
            (
                "eq/2 under a 1-section crossover on eq/1".into(),
                vec![
                    ("eq/2 active (simulator)".into(), zero.clone()),
                    ("eq/2 disabled".into(), peq.iter().map(|x| -x).collect()),
                ],
            )
        }
    }
}

/// Rank the alternatives of `h` against the recording.
fn rank_hypothesis(
    h: Hypo,
    suite: &Suite,
    reference: &[f32],
    rec: &[f32],
    al: Alignment,
) -> Option<HypoResult> {
    let (freqs, resid): (Vec<f64>, Vec<f64>) = match h {
        Hypo::PanLaw => {
            let sec = suite.section(Kind::Stairs);
            let d = stairs_residual(sec, &cutter(reference, rec, al, sec))?;
            d.into_iter().map(|x| (0.0, x.0)).unzip()
        }
        _ => {
            let sec = suite.section(Kind::Fr);
            fr_residual(sec, &cutter(reference, rec, al, sec))?
                .into_iter()
                .unzip()
        }
    };
    let (q, alts) = hypothesis_curves(h, &freqs);
    Some(HypoResult {
        question: q,
        ranking: rank_alternatives(&resid, alts),
    })
}

/// Rank alternatives by the RMS of (measured residual - expected curve), best first.
pub fn rank_alternatives(resid: &[f64], alts: Vec<(String, Vec<f64>)>) -> Vec<(String, f64)> {
    let mut ranking: Vec<(String, f64)> = alts
        .into_iter()
        .map(|(l, c)| {
            let d: Vec<f64> = resid.iter().zip(&c).map(|(r, e)| r - e).collect();
            (l, rms(&d))
        })
        .collect();
    ranking.sort_by(|a, b| a.1.total_cmp(&b.1));
    ranking
}

// ---- analyse --------------------------------------------------------------------------------------

/// Options of [`analyse_scene`].
#[derive(Clone, Copy, Debug)]
pub struct AnalyseOptions {
    /// Run the scene's fits.
    pub fit: bool,
    /// Renders per fitted parameter.
    pub fit_evals: usize,
}

impl Default for AnalyseOptions {
    fn default() -> Self {
        Self {
            fit: true,
            fit_evals: 13,
        }
    }
}

/// Compare, fit and rank one scene's recording.
pub fn analyse_scene(
    def: &SceneDef,
    scn: Option<&Path>,
    suite: &Suite,
    rec: &Take,
    opt: AnalyseOptions,
) -> Result<SceneReport, String> {
    let mut reference = render_scene(def, scn, &[], suite)?;
    let al = align(suite, &reference, rec)?;
    // the render is noiseless: give it the recording's noise floor, so gated / decayed parts and
    // reverb tails compare like for like
    add_noise(&mut reference.main, noise_floor_rms(suite, rec, al));
    let mut r = compare(def, suite, &reference, rec)?;
    for &h in &def.hypos {
        if let Some(x) = rank_hypothesis(h, suite, &reference.main, &rec.main, al) {
            r.hypos.push(x);
        }
    }
    if opt.fit {
        // coordinate descent in catalog order (static parameters first): each fit keeps the
        // values fitted before it
        // (two passes when several parameters interact, e.g. a gate release seen in the stairs)
        let passes = if def.fits.len() > 1 { 2 } else { 1 };
        let mut fixed: Vec<String> = Vec::new();
        let mut results: Vec<FitResult> = Vec::new();
        for pass in 0..passes {
            for (i, f) in def.fits.iter().enumerate() {
                let others: Vec<String> = fixed
                    .iter()
                    .filter(|l| !l.starts_with(&format!("{} ", f.path)))
                    .cloned()
                    .collect();
                let mut res = fit_param(def, scn, &others, f, suite, rec, al, opt.fit_evals)?;
                fixed.retain(|l| !l.starts_with(&format!("{} ", f.path)));
                fixed.push(format!("{} {}", f.path, fmt_value(res.fitted)));
                if pass == 0 {
                    results.push(res);
                } else {
                    res.rms_nominal = results[i].rms_nominal;
                    results[i] = res;
                }
            }
        }
        r.fits = results;
    }
    Ok(r)
}

/// Recordings per scene: `<dir>/<scene>.wav`, or cut from one session take (REAPER, the kit's
/// `session.RPP` recorded from timeline 0).
pub enum Recordings<'a> {
    Dir(&'a Path),
    Session(&'a Path),
}

/// Analyse every kit scene that has a recording (`only`: just these scenes).
pub fn analyse_all(
    kit: &Path,
    recs: Recordings<'_>,
    only: &[String],
    opt: AnalyseOptions,
) -> Result<Vec<SceneReport>, String> {
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(kit.join("manifest.json"))
            .map_err(|e| format!("{}: {e}", kit.display()))?,
    )
    .map_err(|e| e.to_string())?;
    if manifest["suite_version"] != json!(suite::VERSION) {
        return Err(
            "kit was generated by another suite version: run `gen` again and re-record".into(),
        );
    }
    let suite = suite::build();
    let mut offsets: Vec<(String, f64)> = Vec::new();
    let session = match recs {
        Recordings::Session(p) => Some(read_recording(p)?),
        Recordings::Dir(_) => None,
    };
    let mut out = Vec::new();
    for def in catalog() {
        if !only.is_empty() && !only.contains(&def.name) {
            continue;
        }
        let scn = kit.join("scenes").join(format!("{}.scn", def.name));
        if !scn.exists() {
            continue;
        }
        let rec = match (&recs, &session) {
            (Recordings::Dir(d), _) => {
                let wav: PathBuf = d.join(format!("{}.wav", def.name));
                if !wav.exists() {
                    continue;
                }
                read_recording(&wav)?
            }
            (Recordings::Session(_), Some(take)) => {
                let Some(start) = manifest["session"]["slots"]
                    .as_array()
                    .and_then(|v| v.iter().find(|s| s["scene"] == json!(def.name)))
                    .and_then(|s| s["start_s"].as_f64())
                else {
                    continue;
                };
                let a = ((start - 2.0) * FS as f64).max(0.0) as usize;
                let b = (((start + suite.seconds() + 8.0) * FS as f64) as usize).min(take.len());
                if a >= b {
                    continue;
                }
                offsets.push((
                    def.name.clone(),
                    start * 1000.0 - a as f64 / FS as f64 * 1000.0,
                ));
                take.slice(a, b)
            }
            _ => unreachable!(),
        };
        out.push(
            analyse_scene(&def, Some(&scn), &suite, &rec, opt)
                .map_err(|e| format!("{}: {e}", def.name))?,
        );
    }
    if out.is_empty() {
        return Err("no recordings for the kit's scenes".into());
    }
    // session takes: latency relative to the slot start, not to the cut
    for (name, ms) in offsets {
        if let Some(r) = out.iter_mut().find(|r| r.scene == name) {
            r.latency_ms -= ms;
        }
    }
    // console latency of each scene relative to the unity path (FX/insert latency the
    // simulator does not model shows here)
    if let Some(thru) = out
        .iter()
        .find(|r| r.scene == "00-thru")
        .map(|r| r.latency_ms)
    {
        for r in out.iter_mut().filter(|r| r.scene != "00-thru") {
            r.metrics.push(metric(
                Kind::Fr,
                "latency vs 00-thru beyond the simulator's (console-only delay)",
                (r.latency_ms - thru) * FS as f64 / 1000.0,
                1.0,
                "samples",
                "",
            ));
        }
    }
    Ok(out)
}

// ---- simulate (offline console stand-in) ------------------------------------------------------------

/// A "console" for offline tests: the scene rendered with `perturb` lines on top, delayed by
/// `delay` samples, with `pre` samples of silence before the stimulus and white noise at
/// `noise_db` dBFS RMS (`None`: none).
pub fn simulate_recording(
    def: &SceneDef,
    perturb: &[String],
    suite: &Suite,
    delay: usize,
    noise_db: Option<f64>,
) -> Result<Take, String> {
    let y = render_scene(def, None, perturb, suite)?;
    let mut s = 0x2545_f491u32;
    let mut pad = |x: &[f32]| {
        let mut out = vec![0.0f32; delay];
        out.extend_from_slice(x);
        out.extend(std::iter::repeat_n(0.0, FS as usize * 8));
        if let Some(db) = noise_db {
            let a = 10f64.powf(db / 20.0) * 3f64.sqrt();
            for v in out.iter_mut() {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                *v += (a * (s as f64 / u32::MAX as f64 * 2.0 - 1.0)) as f32;
            }
        }
        out
    };
    Ok(Take {
        main: pad(&y.main),
        dry: pad(&y.dry),
    })
}

// ---- reports --------------------------------------------------------------------------------------

/// Full Markdown report.
pub fn report_md(rs: &[SceneReport]) -> String {
    let mut s = String::from(
        "# Hardware verification report\n\nDeviation = recording minus `x32-render` (dB unless stated); OK when within the tolerance.\n\n",
    );
    let bad = rs.iter().filter(|r| !r.ok()).count();
    s.push_str(&format!(
        "{} scenes compared, {} deviate.\n\n",
        rs.len(),
        bad
    ));
    for r in rs {
        s.push_str(&format!(
            "## `{}` - {}\n\n{}\n\nlatency {:.2} ms (device, vs render), drift {:+.0} frames, pilot match {:.2}\n\n",
            r.scene, r.area, r.assumption, r.latency_ms, r.drift_frames, r.align_score
        ));
        for n in &r.notes {
            s.push_str(&format!("- note: {n}\n"));
        }
        s.push_str("\n| Test | Metric | Deviation | Tolerance | Worst at | Result |\n|---|---|---|---|---|---|\n");
        for m in &r.metrics {
            s.push_str(&format!(
                "| {} | {} | {:+.2} {} | {} {} | {} | {} |\n",
                m.kind.name(),
                m.name,
                m.value,
                m.unit,
                m.tol,
                m.unit,
                m.at,
                if m.ok() { "OK" } else { "DEVIATES" }
            ));
        }
        if !r.fits.is_empty() {
            s.push_str("\n| Fitted parameter | Scene sets | Console behaves like | RMS dev at nominal | at fit |\n|---|---|---|---|---|\n");
            for f in &r.fits {
                s.push_str(&format!(
                    "| {} (`{}`) | {:.3} | **{:.3}** | {:.2} dB | {:.2} dB |\n",
                    f.label, f.path, f.nominal, f.fitted, f.rms_nominal, f.rms_fitted
                ));
            }
        }
        for h in &r.hypos {
            s.push_str(&format!("\n{}: ", h.question));
            s.push_str(
                &h.ranking
                    .iter()
                    .enumerate()
                    .map(|(i, (l, v))| {
                        if i == 0 {
                            format!("**{l}** ({v:.2} dB RMS)")
                        } else {
                            format!("{l} ({v:.2})")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", then "),
            );
            s.push('\n');
        }
        s.push('\n');
    }
    s
}

/// The per-scene results block for `docs/VERIFY-ON-HARDWARE.md`.
pub fn results_table(rs: &[SceneReport]) -> String {
    let mut s = String::from("| Scene | Area | Worst deviation | Fits / best hypothesis | Latency | Result |\n|---|---|---|---|---|---|\n");
    for r in rs {
        let w = r
            .worst()
            .map(|m| format!("{:+.2} {} ({}, {})", m.value, m.unit, m.name, m.at))
            .unwrap_or_else(|| "-".into());
        let mut f: Vec<String> = r
            .fits
            .iter()
            .map(|f| format!("{} {:.3} (sets {:.3})", f.label, f.fitted, f.nominal))
            .collect();
        f.extend(
            r.hypos
                .iter()
                .filter_map(|h| h.ranking.first().map(|b| b.0.clone())),
        );
        s.push_str(&format!(
            "| `{}` | {} | {} | {} | {:.1} ms | {} |\n",
            r.scene,
            r.area,
            w.replace('|', "/"),
            if f.is_empty() {
                "-".into()
            } else {
                f.join("; ")
            },
            r.latency_ms,
            if r.ok() { "OK" } else { "DEVIATES" }
        ));
    }
    s
}

/// The scene/assumption map for the docs (static).
pub fn scenes_table() -> String {
    let mut s = String::from(
        "| Scene | Tier | Tests | Fits / hypotheses | Area | Assumption under test | Source |\n|---|---|---|---|---|---|---|\n",
    );
    for d in catalog() {
        let mut f: Vec<String> = d.fits.iter().map(|f| f.label.to_string()).collect();
        f.extend(d.hypos.iter().map(|h| hypothesis_curves(*h, &[]).0));
        s.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} |\n",
            d.name,
            if d.quick { "quick" } else { "full" },
            d.kinds
                .iter()
                .map(|k| k.name())
                .collect::<Vec<_>>()
                .join(", "),
            if f.is_empty() {
                "-".into()
            } else {
                f.join("; ")
            },
            d.area,
            d.assumption,
            d.source
        ));
    }
    s
}

/// Replace the text between `<!-- verify:<tag>:begin -->` and `<!-- verify:<tag>:end -->`.
pub fn replace_block(doc: &str, tag: &str, body: &str) -> Result<String, String> {
    let (b, e) = (
        format!("<!-- verify:{tag}:begin -->"),
        format!("<!-- verify:{tag}:end -->"),
    );
    let i = doc.find(&b).ok_or(format!("marker {b} not found"))? + b.len();
    let j = doc.find(&e).ok_or(format!("marker {e} not found"))?;
    if j < i {
        return Err("markers out of order".into());
    }
    Ok(format!(
        "{}\n\n{}\n{}",
        &doc[..i],
        body.trim_end(),
        &doc[j..]
    ))
}
