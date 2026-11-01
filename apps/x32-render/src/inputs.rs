//! Input files -> card inputs 1..32 (the X-USB card the DAW plays into).
//!
//! Forked from wing-simulator `apps/wing-render/src/inputs.rs` @ 957b406 (USB 1..48 -> card
//! 1..32; timeline in seconds; any number of items per file; sample-rate conversion).
//!
//! An [`InputPlan`] is a list of [`Source`]s: a WAV file region placed on the timeline
//! (`position`, `src_offset`, optional `length`, in seconds) with lanes `file channel (or the
//! mono mix of all its channels) -> card input`. Lanes landing on the same card input are summed
//! (in plan order, so renders are deterministic). Plans come from:
//!
//! * [`plan_from_files`]: files (or every `*.wav` in a directory), sorted by name. If every file
//!   name carries a distinct track number (`03-Kick.wav`, `12 Vox.wav`, or the X32/REAPER
//!   recorder's `Name_12#01.wav`) that number is the first card input; otherwise files take card
//!   inputs in order. Mono files take one input, stereo files two (L, R), wider files one per
//!   channel.
//! * [`plan_from_map`]: explicit `card:1=kick.wav,card:3-4=keys.wav,card:5=ovh.wav:2` (`:N`
//!   picks channel N of the file, `:mix` the mono mix of all its channels).
//! * `crate::rpp`: a REAPER project's tracks.
//!
//! [`InputReader`] streams a plan as planar card-input chunks. Files at another sample rate than
//! the render are converted on the fly with the x32-hostio polyphase windowed-sinc resampler (64
//! taps, Kaiser beta 10; the host-output bridge's converter) at the exact ratio, the timeline
//! mapping computed in `f64` from the source's seconds; the source region is cut in the file's
//! own samples, so consecutive split items of one recording add up to one continuous conversion.
//! Sources are filled in parallel by up to `threads` threads per chunk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use x32_hostio::resampler::{Resampler, ResamplerConfig};

use crate::wav::WavReader;

/// Number of card inputs.
pub const CARD_INPUTS: usize = 32;

/// What a lane takes from its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// One channel (0-based).
    Channel(usize),
    /// The mean of all channels.
    Mix,
}

/// A file region on the timeline and where its channels go.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    /// Timeline position (seconds) where the file's `src_offset` plays.
    pub position: f64,
    /// First file second played.
    pub src_offset: f64,
    /// Seconds played at most (`None`: to the end of the file).
    pub length: Option<f64>,
    /// (what, card input 1-based).
    pub lanes: Vec<(Pick, u16)>,
    /// Label for reports (track name, file name).
    pub label: String,
}

impl Source {
    /// A whole file from timeline 0.
    pub fn whole(path: PathBuf, lanes: Vec<(Pick, u16)>) -> Self {
        Self {
            label: label(&path),
            path,
            position: 0.0,
            src_offset: 0.0,
            length: None,
            lanes,
        }
    }
}

/// All sources of a render.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputPlan {
    pub sources: Vec<Source>,
    /// Notes for the user (skipped tracks, approximations).
    pub notes: Vec<String>,
}

impl InputPlan {
    /// Timeline end (frames at `rate`), opening the files.
    pub fn end_frame(&self, rate: u32) -> Result<u64, String> {
        let mut end = 0;
        for s in &self.sources {
            let r = open(&s.path)?;
            end = end.max(Timing::new(s, &r, rate).end);
        }
        Ok(end)
    }

    /// One line per lane: `card  3 <- 03-Kick.wav ch1`.
    pub fn describe(&self) -> Vec<String> {
        let mut v: Vec<(u16, String)> = Vec::new();
        for s in &self.sources {
            for &(p, card) in &s.lanes {
                let what = match p {
                    Pick::Channel(c) => format!("ch{}", c + 1),
                    Pick::Mix => "mono mix".into(),
                };
                let mut at = String::new();
                if s.position > 0.0 || s.src_offset > 0.0 || s.length.is_some() {
                    at = format!(" (at {:.3} s, file from {:.3} s", s.position, s.src_offset);
                    if let Some(l) = s.length {
                        at.push_str(&format!(", {l:.3} s"));
                    }
                    at.push(')');
                }
                v.push((card, format!("card {card:2} <- {} {what}{at}", s.label)));
            }
        }
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    /// Check that every lane targets card 1..32 and every file opens; files at another rate
    /// than `rate` are an error unless `resample`. Returns notes about conversions.
    pub fn validate(&self, rate: u32, resample: bool) -> Result<Vec<String>, String> {
        if self.sources.is_empty() {
            return Err("no input files".into());
        }
        let mut converted: BTreeMap<u32, std::collections::BTreeSet<PathBuf>> = BTreeMap::new();
        for s in &self.sources {
            let r = open(&s.path)?;
            let info = r.info();
            if info.sample_rate != rate {
                if !resample {
                    return Err(format!(
                        "{}: sample rate {} Hz, render rate {rate} Hz (drop --no-resample to \
                         convert, or render with --rate {})",
                        s.path.display(),
                        info.sample_rate,
                        info.sample_rate
                    ));
                }
                converted
                    .entry(info.sample_rate)
                    .or_default()
                    .insert(s.path.clone());
            }
            for &(p, card) in &s.lanes {
                if card == 0 || card as usize > CARD_INPUTS {
                    return Err(format!(
                        "{}: card input {card} out of range 1..{CARD_INPUTS}",
                        s.label
                    ));
                }
                if let Pick::Channel(c) = p {
                    if c >= info.channels as usize {
                        return Err(format!(
                            "{}: has {} channel(s), channel {} requested",
                            s.path.display(),
                            info.channels,
                            c + 1
                        ));
                    }
                }
            }
        }
        Ok(converted
            .into_iter()
            .map(|(r, files)| {
                let n = files.len();
                let first = files.iter().next().map(|p| label(p)).unwrap_or_default();
                let what = if n == 1 {
                    first
                } else {
                    format!("{n} files ({first}, ...)")
                };
                format!("{what}: {r} Hz converted to {rate} Hz (64-tap polyphase sinc)")
            })
            .collect())
    }
}

fn open(p: &Path) -> Result<WavReader, String> {
    WavReader::open(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// `*.wav` files of `dir`, sorted by name.
pub fn wavs_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    v.sort();
    Ok(v)
}

/// Track number of a file name: leading digits (`03-Kick.wav`), else the recorder's
/// `<name>_<N>#<take>.wav` / `<name>_<N>.wav` suffix.
pub fn track_number(p: &Path) -> Option<u16> {
    let stem = p.file_stem()?.to_string_lossy().to_string();
    let lead: String = stem.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !lead.is_empty() {
        return lead.parse().ok();
    }
    let base = stem.split('#').next().unwrap_or(&stem);
    let (_, n) = base.rsplit_once('_')?;
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// A file name for reports.
pub fn label(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
}

/// Plan for `paths` (files or directories) by name order / track numbers.
pub fn plan_from_files(paths: &[PathBuf]) -> Result<InputPlan, String> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            files.extend(wavs_in(p)?);
        } else {
            files.push(p.clone());
        }
    }
    files.dedup();
    let nums: Vec<Option<u16>> = files.iter().map(|p| track_number(p)).collect();
    let numbered = !files.is_empty() && nums.iter().all(|n| n.is_some_and(|n| n >= 1)) && {
        let mut s: Vec<u16> = nums.iter().flatten().copied().collect();
        s.sort_unstable();
        s.windows(2).all(|w| w[0] != w[1])
    };
    let mut order: Vec<usize> = (0..files.len()).collect();
    if numbered {
        order.sort_by_key(|&i| nums[i]);
    } else {
        order.sort_by_key(|&i| label(&files[i]));
    }
    let mut plan = InputPlan::default();
    let mut next = 1u16;
    let mut used: BTreeMap<u16, String> = BTreeMap::new();
    for i in order {
        let p = &files[i];
        let ch = open(p)?.info().channels;
        let first = if numbered {
            nums[i].unwrap_or(next)
        } else {
            next
        };
        let lanes: Vec<(Pick, u16)> = (0..ch)
            .map(|c| (Pick::Channel(c as usize), first + c))
            .collect();
        for &(_, u) in &lanes {
            if let Some(prev) = used.insert(u, label(p)) {
                return Err(format!(
                    "card input {u} assigned twice ({prev} and {}); use --map",
                    label(p)
                ));
            }
        }
        next = first + ch;
        plan.sources.push(Source::whole(p.clone(), lanes));
    }
    if numbered {
        plan.notes
            .push("card inputs taken from the track numbers in the file names".into());
    }
    Ok(plan)
}

/// Plan for an explicit `--map` (`card:N=file[:chan|:mix]`, `card:N-M=file`), file names
/// relative to `base` unless absolute.
pub fn plan_from_map(map: &str, base: Option<&Path>) -> Result<InputPlan, String> {
    let mut plan = InputPlan::default();
    for item in map.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (dst, file) = item
            .split_once('=')
            .ok_or_else(|| format!("--map '{item}': expected card:N=file"))?;
        let dst = dst.trim().to_ascii_lowercase();
        let range = dst
            .strip_prefix("card:")
            .or_else(|| dst.strip_prefix("card/"))
            .ok_or_else(|| format!("--map '{item}': destination must be card:N or card:N-M"))?;
        let num = |s: &str| -> Result<u16, String> {
            s.trim()
                .parse::<u16>()
                .map_err(|_| format!("--map '{item}': bad card input '{s}'"))
        };
        let (a, b) = match range.split_once('-') {
            Some((a, b)) => (num(a)?, num(b)?),
            None => (num(range)?, num(range)?),
        };
        if a == 0 || b < a {
            return Err(format!("--map '{item}': bad range"));
        }
        // optional ":N" / ":mix" channel pick
        let (fname, pick) = match file.rsplit_once(':') {
            Some((f, "mix")) => (f, Some(Pick::Mix)),
            Some((f, c)) if c.parse::<usize>().is_ok_and(|c| c >= 1) => {
                (f, Some(Pick::Channel(c.parse::<usize>().unwrap_or(1) - 1)))
            }
            _ => (file, None),
        };
        let path = match base {
            Some(b) if !Path::new(fname).is_absolute() => b.join(fname),
            _ => PathBuf::from(fname),
        };
        let lanes: Vec<(Pick, u16)> = match pick {
            Some(p) => {
                if a != b {
                    return Err(format!("--map '{item}': a channel pick maps to one input"));
                }
                vec![(p, a)]
            }
            None => {
                let ch = open(&path)?.info().channels;
                let width = b - a + 1;
                if width == 1 && ch > 1 {
                    plan.notes.push(format!(
                        "{}: {ch} channels on one input (card {a}): mono mix",
                        label(&path)
                    ));
                    vec![(Pick::Mix, a)]
                } else if width != ch {
                    return Err(format!(
                        "--map '{item}': file has {ch} channel(s), range has {width}"
                    ));
                } else {
                    (0..ch)
                        .map(|c| (Pick::Channel(c as usize), a + c))
                        .collect()
                }
            }
        };
        plan.sources.push(Source::whole(path, lanes));
    }
    if plan.sources.is_empty() {
        return Err("--map is empty".into());
    }
    Ok(plan)
}

// ---- timing ---------------------------------------------------------------------------------

/// Resampler kernel (the host-output bridge's default: 64 taps, 512 phases, Kaiser beta 10).
fn resampler_config() -> ResamplerConfig {
    ResamplerConfig::default()
}

/// Where a source plays, in render frames and file frames.
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// File frames played: `[a, b)`.
    a: u64,
    b: u64,
    /// Same rate: render frame of file frame `a`.
    pos: u64,
    /// Different rate: input frames per render frame and file frame at render frame 0
    /// (`x(t) = x0 + t * step`).
    step: f64,
    x0: f64,
    native: bool,
    /// Render frames `[start, end)` where the source can be non-silent.
    start: u64,
    end: u64,
}

impl Timing {
    fn new(s: &Source, r: &WavReader, rate: u32) -> Self {
        let info = r.info();
        let fs = info.sample_rate as f64;
        let fr = rate as f64;
        let a = ((s.src_offset * fs).round().max(0.0) as u64).min(info.frames);
        let b = match s.length {
            Some(l) => {
                (((s.src_offset + l.max(0.0)) * fs).round().max(0.0) as u64).min(info.frames)
            }
            None => info.frames,
        }
        .max(a);
        if info.sample_rate == rate {
            let pos = (s.position * fr).round().max(0.0) as u64;
            return Self {
                a,
                b,
                pos,
                step: 1.0,
                x0: 0.0,
                native: true,
                start: pos,
                end: pos + (b - a),
            };
        }
        let step = fs / fr;
        let x0 = (s.src_offset - s.position) * fs;
        let half = resampler_config().taps as f64 / 2.0 + 1.0;
        let (start, end) = if b > a {
            (
                ((a as f64 - half - x0) / step).floor().max(0.0) as u64,
                ((b as f64 + half - x0) / step).ceil().max(0.0) as u64,
            )
        } else {
            (0, 0)
        };
        Self {
            a,
            b,
            pos: 0,
            step,
            x0,
            native: false,
            start,
            end,
        }
    }
}

// ---- streaming ------------------------------------------------------------------------------

/// File frames decoded per read.
const FILE_CHUNK: usize = 8192;

/// The file side of a resampled source: gated, buffered sequential pull.
struct Feed {
    r: WavReader,
    channels: usize,
    a: u64,
    b: u64,
    /// Next file frame to pull (may be negative / past the end: silence).
    next: i64,
    buf: Vec<f32>,
    buf_start: i64,
    buf_frames: usize,
    err: Option<String>,
}

impl Feed {
    fn pull(&mut self, frame: &mut [f32]) {
        let i = self.next;
        self.next += 1;
        if i < self.a as i64 || i >= self.b as i64 {
            frame.fill(0.0);
            return;
        }
        if i < self.buf_start || i >= self.buf_start + self.buf_frames as i64 {
            self.buf_start = i;
            self.buf_frames = 0;
            let want = FILE_CHUNK.min((self.b as i64 - i) as usize);
            self.buf.resize(want * self.channels, 0.0);
            let res = self
                .r
                .seek(i as u64)
                .and_then(|_| self.r.read_interleaved(&mut self.buf));
            match res {
                Ok(n) => self.buf_frames = n,
                Err(e) => {
                    self.err.get_or_insert(e.to_string());
                }
            }
            if self.buf_frames == 0 {
                frame.fill(0.0);
                return;
            }
        }
        let k = (i - self.buf_start) as usize * self.channels;
        frame.copy_from_slice(&self.buf[k..k + self.channels]);
    }
}

struct Stream {
    src: Source,
    t: Timing,
    feed: Feed,
    rs: Option<Resampler>,
    /// Render frame the resampler produces next (`None`: not primed).
    next_t: Option<u64>,
    /// This chunk's output, interleaved (`frames * channels`), and its active range.
    out: Vec<f32>,
    active: Option<(usize, usize)>,
}

impl Stream {
    /// Render frames `[t0, t0 + n)` into `out` (silence outside the source).
    fn fill(&mut self, t0: u64, n: usize) {
        let ch = self.feed.channels;
        self.active = None;
        let (s, e) = (self.t.start.max(t0), self.t.end.min(t0 + n as u64));
        if s >= e {
            return;
        }
        let (off, frames) = ((s - t0) as usize, (e - s) as usize);
        self.out.resize(n * ch, 0.0);
        let out = &mut self.out[off * ch..(off + frames) * ch];
        if self.t.native {
            let f = &mut self.feed;
            let file_frame = self.t.a + (s - self.t.pos);
            let res = f.r.seek(file_frame).and_then(|_| f.r.read_interleaved(out));
            match res {
                Ok(got) => out[got * ch..].fill(0.0),
                Err(e) => {
                    f.err.get_or_insert(e.to_string());
                    out.fill(0.0);
                }
            }
        } else {
            let rs = self
                .rs
                .get_or_insert_with(|| Resampler::new(ch, self.t.step, resampler_config()));
            if self.next_t != Some(s) {
                prime(rs, &mut self.feed, &self.t, s);
            }
            let step = self.t.step;
            for fr in out.chunks_exact_mut(ch) {
                fr.copy_from_slice(rs.next_frame(step, |x| self.feed.pull(x)));
            }
            self.next_t = Some(e);
        }
        self.active = Some((off, frames));
    }
}

/// Set up `rs` so that its next output is render frame `t`: history = file frames
/// `i0 - (taps/2 - 1) ..= i0 + taps/2` with `x(t) = i0 + f0`, phase `f0`.
fn prime(rs: &mut Resampler, feed: &mut Feed, tm: &Timing, t: u64) {
    let x = tm.x0 + t as f64 * tm.step;
    let i0 = x.floor();
    let f0 = x - i0;
    let taps = resampler_config().taps;
    rs.reset();
    feed.next = i0 as i64 - (taps as i64 / 2 - 1);
    for _ in 0..taps - 1 {
        rs.next_frame(1.0, |f| feed.pull(f));
    }
    rs.next_frame(1.0 + f0, |f| feed.pull(f));
}

/// Streams an [`InputPlan`] as planar card-input buffers.
pub struct InputReader {
    streams: Vec<Stream>,
    threads: usize,
    /// Next timeline frame.
    pos: u64,
}

impl InputReader {
    /// Open every file for a render at `rate`; the first frame read is timeline frame `start`.
    /// `threads` (>= 1) sources are filled in parallel.
    pub fn open(plan: &InputPlan, rate: u32, start: u64, threads: usize) -> Result<Self, String> {
        let mut streams = Vec::new();
        for s in &plan.sources {
            let r = open(&s.path)?;
            let channels = r.info().channels as usize;
            let t = Timing::new(s, &r, rate);
            streams.push(Stream {
                src: s.clone(),
                t,
                feed: Feed {
                    r,
                    channels,
                    a: t.a,
                    b: t.b,
                    next: 0,
                    buf: Vec::new(),
                    buf_start: 0,
                    buf_frames: 0,
                    err: None,
                },
                rs: None,
                next_t: None,
                out: Vec::new(),
                active: None,
            });
        }
        Ok(Self {
            streams,
            threads: threads.max(1),
            pos: start,
        })
    }

    /// Fill `card[i][..n]` (card input i+1) with the next `n` timeline frames (silence where no
    /// file plays).
    pub fn read(&mut self, card: &mut [Vec<f32>], n: usize) -> Result<(), String> {
        for u in card.iter_mut() {
            u[..n].fill(0.0);
        }
        let t0 = self.pos;
        for s in self.streams.iter_mut() {
            s.active = None;
        }
        let busy: Vec<&mut Stream> = self
            .streams
            .iter_mut()
            .filter(|s| s.t.start < t0 + n as u64 && s.t.end > t0)
            .collect();
        let threads = self.threads.min(busy.len());
        if threads <= 1 {
            for s in busy {
                s.fill(t0, n);
            }
        } else {
            let queue = Mutex::new(busy.into_iter());
            std::thread::scope(|sc| {
                for _ in 0..threads {
                    sc.spawn(|| loop {
                        let next = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
                        match next {
                            Some(s) => s.fill(t0, n),
                            None => break,
                        }
                    });
                }
            });
        }
        // mix in plan order (deterministic)
        for s in &mut self.streams {
            if let Some(e) = s.feed.err.take() {
                return Err(format!("{}: {e}", s.src.path.display()));
            }
            let Some((off, frames)) = s.active else {
                continue;
            };
            let ch = s.feed.channels;
            let src = &s.out[off * ch..(off + frames) * ch];
            for &(pick, u) in &s.src.lanes {
                let dst = &mut card[u as usize - 1][off..off + frames];
                match pick {
                    Pick::Channel(c) => {
                        for (d, fr) in dst.iter_mut().zip(src.chunks_exact(ch)) {
                            *d += fr[c];
                        }
                    }
                    Pick::Mix => {
                        let k = 1.0 / ch as f32;
                        for (d, fr) in dst.iter_mut().zip(src.chunks_exact(ch)) {
                            *d += fr.iter().sum::<f32>() * k;
                        }
                    }
                }
            }
        }
        self.pos = t0 + n as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{write_pcm, WavWriter};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32render-in-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mk(d: &Path, name: &str, ch: u16, frames: usize, v: f32) -> PathBuf {
        mk_at(d, name, ch, frames, v, 48_000)
    }

    fn mk_at(d: &Path, name: &str, ch: u16, frames: usize, v: f32, rate: u32) -> PathBuf {
        let p = d.join(name);
        let mut w = WavWriter::create(&p, ch, rate).unwrap();
        w.write_interleaved(&vec![v; frames * ch as usize]).unwrap();
        w.finish().unwrap();
        p
    }

    fn read(plan: &InputPlan, rate: u32, start: u64, n: usize, threads: usize) -> Vec<Vec<f32>> {
        let mut card = vec![vec![0.0f32; n]; CARD_INPUTS];
        InputReader::open(plan, rate, start, threads)
            .unwrap()
            .read(&mut card, n)
            .unwrap();
        card
    }

    #[test]
    fn track_numbers_from_names() {
        let n = |s: &str| track_number(Path::new(s));
        assert_eq!(n("03-Kick.wav"), Some(3));
        assert_eq!(n("12 Vox.wav"), Some(12));
        assert_eq!(n("P&W RECORDING TEMPLATE_17#01.wav"), Some(17));
        assert_eq!(n("Audio_5.wav"), Some(5));
        assert_eq!(n("Kick.wav"), None);
        assert_eq!(n("Kick_L.wav"), None);
    }

    #[test]
    fn numbered_and_sequential_assignment() {
        let d = dir("num");
        mk(&d, "03-Kick.wav", 1, 10, 0.1);
        mk(&d, "01-Bass.wav", 1, 10, 0.2);
        mk(&d, "05-OH.wav", 2, 10, 0.3);
        let p = plan_from_files(std::slice::from_ref(&d)).unwrap();
        let lanes: Vec<_> = p.sources.iter().map(|s| s.lanes.clone()).collect();
        assert_eq!(
            lanes,
            [
                vec![(Pick::Channel(0), 1)],
                vec![(Pick::Channel(0), 3)],
                vec![(Pick::Channel(0), 5), (Pick::Channel(1), 6)]
            ]
        );
        // a name without a number: sequential by name (stereo takes two inputs)
        mk(&d, "Click.wav", 1, 10, 0.4);
        let p = plan_from_files(std::slice::from_ref(&d)).unwrap();
        let firsts: Vec<_> = p.sources.iter().map(|s| s.lanes[0].1).collect();
        assert_eq!(firsts, [1, 2, 3, 5]);
        assert_eq!(p.describe()[0], "card  1 <- 01-Bass.wav ch1");
        // the recorder's naming sorts numerically (_2 before _10)
        let d = dir("rec");
        mk(&d, "T_10#01.wav", 1, 10, 0.1);
        mk(&d, "T_2#01.wav", 1, 10, 0.1);
        let p = plan_from_files(std::slice::from_ref(&d)).unwrap();
        let firsts: Vec<_> = p.sources.iter().map(|s| s.lanes[0].1).collect();
        assert_eq!(firsts, [2, 10]);
    }

    #[test]
    fn explicit_map_and_reader() {
        let d = dir("map");
        mk(&d, "kick.wav", 1, 100, 0.5);
        mk(&d, "keys.wav", 2, 50, 0.25);
        let p = plan_from_map(
            "card:1=kick.wav, card:3-4=keys.wav, card:7=keys.wav:2, card:8=keys.wav:mix, card:9=keys.wav",
            Some(&d),
        )
        .unwrap();
        assert!(p.validate(48_000, false).unwrap().is_empty());
        assert!(p.validate(44_100, false).is_err());
        let n = p.validate(44_100, true).unwrap();
        assert_eq!(n.len(), 1);
        assert!(
            n[0].starts_with("2 files (keys.wav, ...): 48000 Hz converted to 44100 Hz"),
            "{n:?}"
        );
        assert_eq!(p.end_frame(48_000).unwrap(), 100);
        assert_eq!(p.sources[3].lanes, [(Pick::Mix, 8)]);
        assert_eq!(p.sources[4].lanes, [(Pick::Mix, 9)]);
        assert!(plan_from_map("card:1-3=keys.wav", Some(&d)).is_err());
        assert!(plan_from_map("bus:1=keys.wav", Some(&d)).is_err());
        assert!(plan_from_map("card:33=kick.wav", Some(&d))
            .unwrap()
            .validate(48_000, false)
            .is_err());
        for threads in [1, 3] {
            let card = read(&p, 48_000, 20, 64, threads);
            assert_eq!(card[0][63], 0.5);
            assert_eq!(card[2][29], 0.25); // keys ends at frame 50 = offset 30
            assert_eq!(card[2][30], 0.0);
            assert_eq!(card[6][0], 0.25);
            assert_eq!(card[7][0], 0.25);
            assert_eq!(card[1][0], 0.0);
        }
    }

    #[test]
    fn positioned_source_and_pcm24() {
        let d = dir("pos");
        let p24 = d.join("t.wav");
        let s: Vec<f32> = (0..100).map(|i| i as f32 / 1024.0).collect();
        write_pcm(&p24, 1, 48_000, 24, &s).unwrap();
        let plan = InputPlan {
            sources: vec![Source {
                path: p24,
                position: 10.0 / 48_000.0,
                src_offset: 5.0 / 48_000.0,
                length: Some(20.0 / 48_000.0),
                lanes: vec![(Pick::Channel(0), 2)],
                label: "t".into(),
            }],
            notes: vec![],
        };
        assert_eq!(plan.end_frame(48_000).unwrap(), 30);
        let card = read(&plan, 48_000, 0, 40, 1);
        assert_eq!(card[1][9], 0.0);
        assert_eq!(card[1][10], 5.0 / 1024.0);
        assert_eq!(card[1][29], 24.0 / 1024.0);
        assert_eq!(card[1][30], 0.0);
    }

    fn sine(rate: u32, f: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (0.5 * (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin()) as f32)
            .collect()
    }

    /// 44.1 kHz -> 48 kHz: a 1 kHz sine comes out as a 1 kHz sine at 48 kHz (within the
    /// converter's accuracy), from any start frame and for any chunking; split items of one
    /// recording add up to the unsplit conversion.
    #[test]
    fn resampled_source_matches_the_signal_and_is_chunk_invariant() {
        let d = dir("rs");
        let f = d.join("s441.wav");
        let mut w = WavWriter::create(&f, 1, 44_100).unwrap();
        w.write_interleaved(&sine(44_100, 1000.0, 44_100)).unwrap();
        w.finish().unwrap();
        let plan = InputPlan {
            sources: vec![Source::whole(f.clone(), vec![(Pick::Channel(0), 1)])],
            notes: vec![],
        };
        let end = plan.end_frame(48_000).unwrap();
        assert!((48_000..48_000 + 40).contains(&end), "{end}");
        let want = sine(48_000, 1000.0, 48_000);
        let all = read(&plan, 48_000, 0, 48_000, 1);
        let err = (2_000..46_000)
            .map(|i| (all[0][i] - want[i]).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 2e-4, "max error {err}");
        // chunked from frame 1000 = the same samples
        let mut card = vec![vec![0.0f32; 777]; CARD_INPUTS];
        let mut r = InputReader::open(&plan, 48_000, 1000, 2).unwrap();
        let mut got = Vec::new();
        for _ in 0..10 {
            r.read(&mut card, 777).unwrap();
            got.extend_from_slice(&card[0]);
        }
        let primed = read(&plan, 48_000, 1000, 7770, 1);
        assert_eq!(got, primed[0]);
        for (i, (a, b)) in got.iter().zip(&all[0][1000..]).enumerate() {
            assert!((a - b).abs() < 1e-6, "{i}: {a} vs {b}");
        }
        // split at 0.4 s (as REAPER splits an item): same as the whole file
        let split = 0.4;
        let two = InputPlan {
            sources: vec![
                Source {
                    length: Some(split),
                    ..Source::whole(f.clone(), vec![(Pick::Channel(0), 1)])
                },
                Source {
                    position: split,
                    src_offset: split,
                    ..Source::whole(f.clone(), vec![(Pick::Channel(0), 1)])
                },
            ],
            notes: vec![],
        };
        let parts = read(&two, 48_000, 0, 48_000, 2);
        let err = (0..48_000)
            .map(|i| (parts[0][i] - all[0][i]).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-6, "split error {err}");
        // a mono 44.1k file mixed with a native one on the same card input
        let n = mk_at(&d, "dc.wav", 1, 100, 0.25, 48_000);
        let mixed = InputPlan {
            sources: vec![
                Source::whole(n, vec![(Pick::Channel(0), 1)]),
                Source::whole(f, vec![(Pick::Channel(0), 1)]),
            ],
            notes: vec![],
        };
        let m = read(&mixed, 48_000, 0, 200, 2);
        assert!((m[0][50] - 0.25 - all[0][50]).abs() < 1e-7);
        assert_eq!(m[0][150], all[0][150]);
    }
}
