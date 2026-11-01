//! Read-only REAPER project (`.RPP`) import: which recording plays on which card input.
//!
//! Forked from wing-simulator `apps/wing-render/src/rpp.rs` @ 957b406 (tokenizer, block parser,
//! hardware-output decoding, file resolution); X050 adds every item per track and track-order
//! mapping.
//!
//! Two mappings ([`RppMapping`]):
//! * **Track order** (the usual X32 multitrack: one track per recorded card channel, played
//!   back into card in *N* by virtual soundcheck): the *N*-th track that has media items plays
//!   on card in *N*. Folder tracks without items do not count; muted tracks keep their number
//!   (and are skipped). A multichannel item plays its mono mix (L+R)/2 on card in *N*.
//! * **Hardware outputs** (Wing's importer): every unmuted `HWOUT` of a track (destination
//!   `index & 1023` = first output, 0-based; `| 1024` = mono, else a stereo pair; source-channel
//!   field `| 1024` = one mono source channel, `-1` = no audio, else the pair starting there).
//!   With REAPER on the "X32 Simulator" device, hardware output *n* is card in *n*.
//!
//! [`RppMapping::Auto`] uses hardware outputs when any track has one, else track order.
//!
//! Per track: `NAME`, `MUTESOLO` (muted tracks are skipped); per item: `POSITION`, `SOFFS`,
//! `LENGTH`, `MUTE` (muted items skipped), `PLAYRATE` (other than 1: noted, played at 1) and the
//! `<SOURCE WAVE>` `FILE`. Every item of a track is placed on the timeline (split items, edits);
//! overlapping items sum. Relative `FILE` paths are resolved against the project directory, then
//! its `RECORD_PATH`.
//!
//! Not imported (the X32 scene does the mixing): fades, item/take/track volume and pan, FX,
//! envelopes, `MASTERHWOUT`; non-WAV sources are skipped with a note. Files at another sample
//! rate than the render are converted ([`crate::inputs`]). The project file is never written.

use std::path::{Path, PathBuf};

use crate::inputs::{InputPlan, Pick, Source, CARD_INPUTS};

/// How tracks map to card inputs (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RppMapping {
    /// Hardware outputs if any track has one, else track order.
    #[default]
    Auto,
    /// The *N*-th track with items -> card in *N*.
    TrackOrder,
    /// Track hardware outputs.
    HwOut,
}

/// Split one RPP line into tokens (quotes `"`, `'` and `` ` `` delimit strings).
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = line.trim().chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_whitespace() {
            it.next();
            continue;
        }
        if c == '"' || c == '\'' || c == '`' {
            it.next();
            let mut s = String::new();
            for d in it.by_ref() {
                if d == c {
                    break;
                }
                s.push(d);
            }
            out.push(s);
        } else {
            let mut s = String::new();
            while let Some(&d) = it.peek() {
                if d.is_whitespace() {
                    break;
                }
                s.push(d);
                it.next();
            }
            out.push(s);
        }
    }
    out
}

#[derive(Debug, Default, Clone)]
struct Item {
    position: f64,
    soffs: f64,
    length: Option<f64>,
    playrate: Option<f64>,
    file: Option<String>,
    muted: bool,
    other_source: Option<String>,
}

#[derive(Debug, Default, Clone)]
struct Track {
    name: String,
    muted: bool,
    /// (dest field, src channel field)
    hwouts: Vec<(i64, i64)>,
    items: Vec<Item>,
}

/// A parsed project: tracks in order plus project settings.
#[derive(Debug, Default, Clone)]
struct Project {
    tracks: Vec<Track>,
    record_path: Option<String>,
    sample_rate: Option<u32>,
}

fn parse(text: &str) -> Project {
    let mut p = Project::default();
    let mut stack: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t == ">" {
            stack.pop();
            continue;
        }
        let tok = tokens(t);
        let Some(first) = tok.first() else { continue };
        if let Some(block) = first.strip_prefix('<') {
            let block = block.to_ascii_uppercase();
            match block.as_str() {
                "TRACK" => p.tracks.push(Track::default()),
                "ITEM" if stack.last().is_some_and(|b| b == "TRACK") => {
                    if let Some(tr) = p.tracks.last_mut() {
                        tr.items.push(Item::default());
                    }
                }
                "SOURCE" if stack.iter().any(|b| b == "ITEM") => {
                    let kind = tok
                        .get(1)
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();
                    if !matches!(kind.as_str(), "WAVE" | "SECTION") {
                        if let Some(it) = p.tracks.last_mut().and_then(|t| t.items.last_mut()) {
                            it.other_source.get_or_insert(kind);
                        }
                    }
                }
                _ => {}
            }
            stack.push(block);
            continue;
        }
        let num = |i: usize| tok.get(i).and_then(|s| s.parse::<f64>().ok());
        let int = |i: usize| tok.get(i).and_then(|s| s.parse::<i64>().ok());
        match (stack.last().map(String::as_str), first.as_str()) {
            (Some("REAPER_PROJECT"), "RECORD_PATH") => {
                p.record_path = tok.get(1).filter(|s| !s.is_empty()).cloned()
            }
            (Some("REAPER_PROJECT"), "SAMPLERATE") => p.sample_rate = num(1).map(|r| r as u32),
            (Some("TRACK"), "NAME") => {
                if let Some(tr) = p.tracks.last_mut() {
                    tr.name = tok.get(1).cloned().unwrap_or_default();
                }
            }
            (Some("TRACK"), "MUTESOLO") => {
                if let Some(tr) = p.tracks.last_mut() {
                    tr.muted = int(1).is_some_and(|m| m != 0);
                }
            }
            (Some("TRACK"), "HWOUT") => {
                // dest, mode, vol, pan, mute, phase, source channel, ...
                let muted = int(5).is_some_and(|m| m != 0);
                if let (Some(tr), Some(d), false) = (p.tracks.last_mut(), int(1), muted) {
                    tr.hwouts.push((d, int(7).unwrap_or(0)));
                }
            }
            (Some("ITEM"), k) => {
                if let Some(it) = p.tracks.last_mut().and_then(|t| t.items.last_mut()) {
                    match k {
                        "POSITION" => it.position = num(1).unwrap_or(0.0),
                        "SOFFS" => it.soffs = num(1).unwrap_or(0.0),
                        "LENGTH" => it.length = num(1),
                        "MUTE" => it.muted = int(1).is_some_and(|m| m != 0),
                        "PLAYRATE" => it.playrate = num(1),
                        _ => {}
                    }
                }
            }
            (Some("SOURCE"), "FILE") => {
                if let Some(it) = p.tracks.last_mut().and_then(|t| t.items.last_mut()) {
                    if it.file.is_none() && it.other_source.is_none() {
                        it.file = tok.get(1).cloned();
                    }
                }
            }
            _ => {}
        }
    }
    p
}

fn resolve(file: &str, dir: &Path, record_path: Option<&str>) -> PathBuf {
    let f = Path::new(file);
    if f.is_absolute() {
        return f.to_path_buf();
    }
    let mut cands = vec![dir.join(f)];
    if let Some(rp) = record_path {
        let rp = Path::new(rp);
        let base = if rp.is_absolute() {
            rp.to_path_buf()
        } else {
            dir.join(rp)
        };
        cands.push(base.join(f));
        if let Some(name) = f.file_name() {
            cands.push(base.join(name));
        }
    }
    cands
        .iter()
        .find(|p| p.exists())
        .cloned()
        .unwrap_or_else(|| cands[0].clone())
}

/// Lanes of one item: track order (`card`) or the track's hardware outputs.
fn lanes_for(
    tr: &Track,
    card: Option<u16>,
    channels: usize,
    name: &str,
    notes: &mut Vec<String>,
) -> Vec<(Pick, u16)> {
    if let Some(n) = card {
        return vec![(
            if channels == 1 {
                Pick::Channel(0)
            } else {
                Pick::Mix
            },
            n,
        )];
    }
    let mut lanes = Vec::new();
    for &(dest, src) in &tr.hwouts {
        let first = (dest & 1023) as u16 + 1;
        let mono_out = dest & 1024 != 0;
        if src < 0 {
            continue;
        }
        let (mono_src, sch) = (src & 1024 != 0, (src & 1023) as usize);
        let picks: Vec<Pick> = match (mono_out, mono_src) {
            (_, true) => vec![Pick::Channel(sch.min(channels - 1))],
            (true, false) if channels == 1 => vec![Pick::Channel(0)],
            (true, false) => {
                notes.push(format!(
                    "{name}: mono output {first} from a {channels}-channel source: mono mix"
                ));
                vec![Pick::Mix]
            }
            (false, false) if channels == 1 => vec![Pick::Channel(0), Pick::Channel(0)],
            (false, false) => vec![
                Pick::Channel(sch.min(channels - 1)),
                Pick::Channel((sch + 1).min(channels - 1)),
            ],
        };
        let picks = if mono_out { &picks[..1] } else { &picks[..] };
        for (k, &p) in picks.iter().enumerate() {
            let out = first + k as u16;
            if out as usize > CARD_INPUTS {
                notes.push(format!(
                    "{name}: hardware output {out} is beyond card in {CARD_INPUTS}: ignored"
                ));
                continue;
            }
            lanes.push((p, out));
        }
    }
    lanes
}

/// Build the card-input plan from the project at `path` (read-only).
pub fn plan_from_rpp(path: &Path, mapping: RppMapping) -> Result<InputPlan, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !text.trim_start().starts_with("<REAPER_PROJECT") {
        return Err(format!("{}: not a REAPER project", path.display()));
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    let proj = parse(&text);
    let mut plan = InputPlan::default();
    let hw = match mapping {
        RppMapping::HwOut => true,
        RppMapping::TrackOrder => false,
        RppMapping::Auto => proj.tracks.iter().any(|t| !t.hwouts.is_empty()),
    };
    plan.notes.push(if hw {
        "REAPER tracks mapped by their hardware outputs (hardware output n = card in n)".into()
    } else {
        "REAPER tracks mapped by order: the n-th track with items plays on card in n".into()
    });
    if let Some(r) = proj.sample_rate.filter(|&r| r > 0) {
        plan.notes.push(format!("project sample rate {r} Hz"));
    }
    let mut ordinal = 0u16;
    for (i, tr) in proj.tracks.iter().enumerate() {
        let name = if tr.name.is_empty() {
            format!("track {}", i + 1)
        } else {
            format!("track {} \"{}\"", i + 1, tr.name)
        };
        let card = if hw {
            if tr.hwouts.is_empty() {
                continue;
            }
            None
        } else {
            if tr.items.is_empty() {
                continue; // folder / empty track
            }
            ordinal += 1;
            if ordinal as usize > CARD_INPUTS {
                plan.notes.push(format!(
                    "{name}: track {ordinal} with items, only {CARD_INPUTS} card inputs: skipped"
                ));
                continue;
            }
            Some(ordinal)
        };
        if tr.muted {
            plan.notes.push(format!("{name}: muted, skipped"));
            continue;
        }
        let mut placed = 0;
        for (k, item) in tr.items.iter().enumerate() {
            if item.muted {
                plan.notes
                    .push(format!("{name}: item {} muted, skipped", k + 1));
                continue;
            }
            let Some(file) = item.file.as_deref() else {
                if let Some(s) = &item.other_source {
                    plan.notes.push(format!(
                        "{name}: {s} source not supported (WAV only), skipped"
                    ));
                }
                continue;
            };
            let file = resolve(file, dir, proj.record_path.as_deref());
            if !file.exists() {
                plan.notes
                    .push(format!("{name}: {} not found, skipped", file.display()));
                continue;
            }
            if item.playrate.is_some_and(|r| (r - 1.0).abs() > 1e-9) {
                plan.notes.push(format!(
                    "{name}: item {} play rate {} ignored (played at 1.0)",
                    k + 1,
                    item.playrate.unwrap_or(1.0)
                ));
            }
            let channels = crate::wav::WavReader::open(&file)
                .map_err(|e| format!("{}: {e}", file.display()))?
                .info()
                .channels as usize;
            if card.is_some() && channels > 1 && placed == 0 {
                plan.notes.push(format!(
                    "{name}: {channels}-channel media on one card input: mono mix"
                ));
            }
            let lanes = lanes_for(tr, card, channels, &name, &mut plan.notes);
            if lanes.is_empty() {
                continue;
            }
            placed += 1;
            let label = format!(
                "{name} ({})",
                file.file_name()
                    .map_or(String::new(), |n| n.to_string_lossy().into())
            );
            plan.sources.push(Source {
                path: file,
                position: item.position.max(0.0),
                src_offset: item.soffs.max(0.0),
                length: item.length,
                lanes,
                label,
            });
        }
    }
    if plan.sources.is_empty() {
        return Err(format!(
            "{}: no track with a WAV item to play{}",
            path.display(),
            if hw { " on a hardware output" } else { "" }
        ));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::WavWriter;

    #[test]
    fn tokenizer() {
        assert_eq!(
            tokens(r#"  NAME "Lead 'Vox'" 1 `a "b"` x"#),
            ["NAME", "Lead 'Vox'", "1", "a \"b\"", "x"]
        );
    }

    fn project_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32render-rpp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Media")).unwrap();
        for (f, ch) in [
            ("Media/kick.wav", 1u16),
            ("snare.wav", 1),
            ("keys.wav", 2),
            ("bass.wav", 1),
        ] {
            let mut w = WavWriter::create(&d.join(f), ch, 48_000).unwrap();
            w.write_interleaved(&vec![0.1; 4800 * ch as usize]).unwrap();
            w.finish().unwrap();
        }
        d
    }

    /// The X32 recording-template layout (as in the user's real session): folder tracks without
    /// items, one mono item per channel track, a muted track keeping its number, a split item.
    const TRACK_ORDER: &str = r#"<REAPER_PROJECT 0.1 "7.34/macOS-arm64" 1751155200
  RECORD_PATH "Media" ""
  SAMPLERATE 48000 0 0
  <TRACK {F}
    NAME DRUMS
    ISBUS 1 1
  >
  <TRACK {A}
    NAME KICK
    MUTESOLO 0 0 0
    <ITEM
      POSITION 0.5
      SOFFS 0.01
      LENGTH 0.05
      PLAYRATE 1 1 0 -1 0 0.0025
      <SOURCE WAVE
        FILE "kick.wav"
      >
    >
  >
  <TRACK {B}
    NAME "SNARE T"
    MUTESOLO 1 0 0
    <ITEM
      POSITION 0
      <SOURCE WAVE
        FILE "snare.wav"
      >
    >
  >
  <TRACK {C}
    NAME BASS
    <ITEM
      POSITION 0
      LENGTH 0.04
      <SOURCE WAVE
        FILE "bass.wav"
      >
    >
    <ITEM
      POSITION 0.04
      SOFFS 0.04
      LENGTH 0.06
      PLAYRATE 1.5 1 0 -1 0 0.0025
      <SOURCE WAVE
        FILE "bass.wav"
      >
    >
    <ITEM
      MUTE 1 0
      <SOURCE WAVE
        FILE "bass.wav"
      >
    >
  >
  <TRACK {D}
    NAME KEYS
    <ITEM
      <SOURCE WAVE
        FILE "keys.wav"
      >
    >
  >
  <TRACK {E}
    NAME Synth
    <ITEM
      <SOURCE MIDI
        HASDATA 1 960 QN
      >
    >
  >
>
"#;

    #[test]
    fn track_order_items_offsets_and_folders() {
        let d = project_dir("order");
        let p = d.join("show.RPP");
        std::fs::write(&p, TRACK_ORDER).unwrap();
        let plan = plan_from_rpp(&p, RppMapping::Auto).unwrap();
        let got: Vec<_> = plan
            .sources
            .iter()
            .map(|s| (s.lanes.clone(), s.position, s.src_offset, s.length))
            .collect();
        assert_eq!(
            got,
            [
                (vec![(Pick::Channel(0), 1)], 0.5, 0.01, Some(0.05)),
                // track 2 "SNARE T" is muted: card 2 stays silent, BASS keeps card 3
                (vec![(Pick::Channel(0), 3)], 0.0, 0.0, Some(0.04)),
                (vec![(Pick::Channel(0), 3)], 0.04, 0.04, Some(0.06)),
                (vec![(Pick::Mix, 4)], 0.0, 0.0, None),
            ]
        );
        assert!(plan.sources[0].path.ends_with("Media/kick.wav"));
        let notes = plan.notes.join("\n");
        for n in [
            "mapped by order",
            "\"SNARE T\": muted",
            "item 3 muted",
            "play rate 1.5 ignored",
            "MIDI source not supported",
            "\"KEYS\": 2-channel media on one card input: mono mix",
        ] {
            assert!(notes.contains(n), "{n}\n{notes}");
        }
        assert!(!notes.contains("play rate 1 "), "{notes}");
        // the split bass items play back to back on card 3; the kick from 0.5 s
        let mut card = vec![vec![0.0f32; 4800]; CARD_INPUTS];
        crate::inputs::InputReader::open(&plan, 48_000, 0, 2)
            .unwrap()
            .read(&mut card, 4800)
            .unwrap();
        assert_eq!(card[2][0], 0.1);
        assert_eq!(card[2][4799], 0.1);
        assert!(card[0].iter().all(|&x| x == 0.0), "kick starts at 0.5 s");
        assert!(card[1].iter().all(|&x| x == 0.0), "muted track");
        // read-only: the project is unchanged
        assert_eq!(std::fs::read_to_string(&p).unwrap(), TRACK_ORDER);
        assert!(plan_from_rpp(&d.join("kick.wav"), RppMapping::Auto).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hardware_outputs() {
        let d = project_dir("hw");
        let rpp = r#"<REAPER_PROJECT 0.1 "7.34/macOS-arm64" 1751155200
  RECORD_PATH "Media" ""
  MASTERHWOUT 0 0 1 0 0 0 0 -1
  <TRACK {A}
    NAME Kick
    HWOUT 1024 1 1 0 0 0 0 -1:U -1
    <ITEM
      POSITION 0.5
      <SOURCE WAVE
        FILE "kick.wav"
      >
    >
  >
  <TRACK {B}
    NAME "Snare top"
    HWOUT 1025 0 1 0 1 0 0 -1:U -1
    <ITEM
      <SOURCE WAVE
        FILE "snare.wav"
      >
    >
  >
  <TRACK {C}
    NAME Keys
    HWOUT 4 0 1 0 0 0 0 -1:U -1
    HWOUT 1030 0 1 0 0 0 0 -1:U -1
    HWOUT 31 0 1 0 0 0 0 -1:U -1
    <ITEM
      <SOURCE WAVE
        FILE "keys.wav"
      >
    >
  >
  <TRACK {D}
    NAME NoOut
    <ITEM
      <SOURCE WAVE
        FILE "bass.wav"
      >
    >
  >
>
"#;
        let p = d.join("hw.RPP");
        std::fs::write(&p, rpp).unwrap();
        let plan = plan_from_rpp(&p, RppMapping::Auto).unwrap();
        let lanes: Vec<_> = plan.sources.iter().map(|s| s.lanes.clone()).collect();
        assert_eq!(
            lanes,
            [
                vec![(Pick::Channel(0), 1)],
                vec![
                    (Pick::Channel(0), 5),
                    (Pick::Channel(1), 6),
                    (Pick::Mix, 7),
                    (Pick::Channel(0), 32)
                ],
            ]
        );
        let notes = plan.notes.join("\n");
        assert!(
            notes.contains("mapped by their hardware outputs"),
            "{notes}"
        );
        assert!(
            notes.contains("hardware output 33 is beyond card in 32"),
            "{notes}"
        );
        // forced track order ignores the hardware outputs
        let plan = plan_from_rpp(&p, RppMapping::TrackOrder).unwrap();
        let firsts: Vec<_> = plan.sources.iter().map(|s| s.lanes[0].1).collect();
        assert_eq!(firsts, [1, 2, 3, 4]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
