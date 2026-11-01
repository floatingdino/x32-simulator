//! X062 hardware verification kit, offline: no console exists here, so a "console" is the
//! simulator itself rendering the kit scenes with perturbed parameters (a device delay and a
//! noise floor added), and the kit must (a) pass an identical console, (b) flag the perturbed
//! one and (c) fit the perturbation back.
//!
//! Fast set (`make check`): kit generation (scenes load, REAPER session reads back), `.scn` vs
//! store-line renders, hypothesis ranking, an identical console through `compare`, a threshold fit.
//! `--include-ignored` (release, `make check-full`): every quick-tier scene against an identical
//! console, perturbed fits (gate release, comp threshold + release, HALL decay, DLY time, low-cut
//! corner) and a whole simulated REAPER session take.

use std::path::{Path, PathBuf};

use x32_render::rpp::{plan_from_rpp, RppMapping};
use x32_render::verify::scenes::{catalog, Hypo};
use x32_render::verify::suite::{self, Kind, FS};
use x32_render::verify::{
    self, add_noise, align, compare, find_scene, fit_param, hypothesis_curves, rank_alternatives,
    render, render_scene, scene_lines, simulate_recording, Alignment, AnalyseOptions, Recordings,
    Take,
};
use x32_render::Recall;

fn tmp(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("verify-kit-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `y` delayed by `d` samples plus 8 s of silence, both channels, with a -90 dBFS noise floor.
fn delayed(y: &Take, d: usize) -> Take {
    let pad = |x: &[f32]| {
        let mut v = vec![0.0f32; d];
        v.extend_from_slice(x);
        v.extend(std::iter::repeat_n(0.0, FS as usize * 8));
        add_noise(&mut v, 10f64.powf(-90.0 / 20.0));
        v
    };
    Take {
        main: pad(&y.main),
        dry: pad(&y.dry),
    }
}

#[test]
fn gen_writes_a_loadable_kit_and_a_reaper_session() {
    let kit = tmp("gen");
    let defs = verify::gen(&kit, true).unwrap();
    assert!(defs.len() >= 10 && defs.iter().all(|d| d.quick));
    let s = suite::build();
    // every scene file loads into a power-on store without a rejected line, and carries the
    // scene's own lines (re-applying them changes nothing)
    for d in &defs {
        let p = kit.join("scenes").join(format!("{}.scn", d.name));
        let store = x32_model::power_on();
        let (_, rep) = x32_sim::session::load_scene_file(&store, &p).unwrap();
        assert!(rep.rejected.is_empty(), "{}: {:?}", d.name, rep.rejected);
        let before = x32_model::save_scene(&store, &x32_model::Scene::new("x", ""));
        for l in scene_lines(d) {
            store.apply_line(&l, x32_model::ORIGIN_LOCAL).unwrap();
        }
        let after = x32_model::save_scene(&store, &x32_model::Scene::new("x", ""));
        assert_eq!(before, after, "{}: .scn does not hold its lines", d.name);
        assert!(kit
            .join("snippets")
            .join(format!("{}.txt", d.name))
            .exists());
    }
    // the REAPER session reads back (our own importer): suite.wav once per scene on card in 1,
    // at the manifest's slot times
    let plan = plan_from_rpp(&kit.join("session.RPP"), RppMapping::HwOut).unwrap();
    assert_eq!(plan.sources.len(), defs.len(), "{:?}", plan.notes);
    for (i, src) in plan.sources.iter().enumerate() {
        assert!(src.path.ends_with("suite.wav"));
        assert!(src.lanes.iter().all(|l| l.1 == 1), "{:?}", src.lanes);
        let want = verify::reaper::slot_start(i, s.seconds());
        assert!(
            (src.position - want).abs() < 1e-3,
            "{} vs {want}",
            src.position
        );
    }
    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(kit.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["suite_version"], suite::VERSION);
    assert_eq!(m["session"]["slots"].as_array().unwrap().len(), defs.len());
    let sheet = std::fs::read_to_string(kit.join("run-sheet.md")).unwrap();
    assert!(sheet.contains("`00-thru`"));
    let (info, x) = x32_render::wav::read_all(&kit.join("suite.wav")).unwrap();
    assert_eq!((info.sample_rate, info.channels), (FS, 1));
    assert_eq!(x.len(), s.samples.len());
}

#[test]
fn every_catalog_scene_applies_and_names_are_unique() {
    let all = catalog();
    for d in &all {
        verify::scene_scn(d).unwrap();
        assert!(!d.kinds.is_empty(), "{}", d.name);
        for f in &d.fits {
            assert!(
                f.kinds.iter().all(|k| d.kinds.contains(k)),
                "{}: {}",
                d.name,
                f.label
            );
            assert!(
                f.lo < f.nominal && f.nominal < f.hi,
                "{}: {}",
                d.name,
                f.label
            );
        }
        assert_eq!(all.iter().filter(|x| x.name == d.name).count(), 1);
    }
    let quick = all.iter().filter(|d| d.quick).count();
    // the quick tier fits ~20 minutes: (suite + recall gap) per scene
    let minutes = quick as f64 * (suite::build().seconds() + verify::reaper::GAP_S) / 60.0;
    assert!(minutes < 22.0, "quick tier {minutes:.1} min");
    assert!(verify::scenes_table().contains("| `00-thru` | quick |"));
}

#[test]
fn scene_file_renders_like_its_lines() {
    let mut n = 1u32;
    let x: Vec<f32> = (0..9600)
        .map(|_| {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            ((n >> 8) as f32 / 8.4e6 - 1.0) * 0.3
        })
        .collect();
    let kit = tmp("scn");
    for name in [
        "13-dyn-peak",
        "20-fx-hall",
        "08-eq-xover-main",
        "01-pan-centre",
    ] {
        let d = find_scene(name).unwrap();
        let p = kit.join(format!("{name}.scn"));
        std::fs::write(&p, verify::scene_scn(&d).unwrap()).unwrap();
        let a = render(
            &Recall {
                scene: Some(&p),
                lines: &[],
            },
            &x,
            0,
        )
        .unwrap();
        let lines = scene_lines(&d);
        let b = render(
            &Recall {
                scene: None,
                lines: &lines,
            },
            &x,
            0,
        )
        .unwrap();
        assert_eq!(a.main, b.main, "{name}");
        assert!(a.main.iter().any(|v| v.abs() > 1e-3), "{name}: silent");
        // the dry reference is the input on Main R (plus ch 1 when it is not hard left; main
        // LR processing applies to it too)
        if !["01-pan-centre", "08-eq-xover-main"].contains(&name) {
            let e = a
                .dry
                .iter()
                .zip(&x)
                .map(|(y, x)| (y - x).abs())
                .fold(0.0f32, f32::max);
            assert!(e < 2e-3, "{name}: dry path {e}");
        }
    }
}

#[test]
fn hypotheses_rank_the_matching_alternative_first() {
    let freqs: Vec<f64> = (-16..=13)
        .map(|k| 1000.0 * 2f64.powf(k as f64 / 3.0))
        .collect();
    for h in [
        Hypo::LowcutSlope {
            order: 2,
            fc: 101.4,
        },
        Hypo::EqDiscretisation {
            ty: x32_blocks::eq::BandType::Peq,
            f: 10_023.7,
            g: 12.0,
            q: 2.0,
        },
        Hypo::XoverEq2 {
            f: 1000.0,
            g: 12.0,
            q: 2.0,
        },
        Hypo::PanLaw,
    ] {
        let (_, alts) = hypothesis_curves(h, &freqs);
        assert!(alts.len() >= 2);
        assert!(alts[0].1.iter().all(|&v| v == 0.0), "simulator first");
        for (k, (label, curve)) in alts.iter().enumerate() {
            // a recording that behaves like alternative k, with 0.2 dB of measurement noise
            let resid: Vec<f64> = curve
                .iter()
                .enumerate()
                .map(|(i, v)| v + 0.2 * ((i * 7919 % 13) as f64 / 6.0 - 1.0))
                .collect();
            let r = rank_alternatives(&resid, alts.clone());
            assert_eq!(&r[0].0, label, "{h:?} alternative {k}: {r:?}");
        }
    }
    // the near-Nyquist question is real: matched vs bilinear differ by ~1.5 dB at 15 kHz
    let (_, alts) = hypothesis_curves(
        Hypo::EqDiscretisation {
            ty: x32_blocks::eq::BandType::Peq,
            f: 10_023.7,
            g: 12.0,
            q: 2.0,
        },
        &[15_000.0],
    );
    assert!((alts[1].1[0] - 1.55).abs() < 0.2, "{:?}", alts[1]);
}

#[test]
fn identical_console_passes_and_latency_is_measured() {
    let s = suite::build();
    let d = find_scene("13-dyn-peak").unwrap();
    let reference = render_scene(&d, None, &[], &s).unwrap();
    let rec = delayed(&reference, 517);
    let r = compare(&d, &s, &reference, &rec).unwrap();
    assert!(
        (r.latency_ms - 517.0 / 48.0).abs() < 0.03,
        "{}",
        r.latency_ms
    );
    assert_eq!(r.drift_frames, 0.0);
    assert!(r.ok(), "{:#?}", r.metrics);
    assert!(r.metrics.iter().any(|m| m.kind == Kind::Steps));
    // a mono recording (no dry channel) aligns on the processed signal's pilots
    let mono = Take {
        main: rec.main.clone(),
        dry: rec.main.clone(),
    };
    let al = align(&s, &reference, &mono).unwrap();
    assert_eq!(al.lag0, 517);
}

#[test]
fn fitter_recovers_a_perturbed_threshold() {
    // "console": the comp threshold 3 dB lower than the scene says; only the part of the suite
    // the threshold fit needs (sweep + stairs), with a known device delay
    let s = suite::build();
    let d = find_scene("13-dyn-peak").unwrap();
    let end = s.section(Kind::Stairs).end;
    let mut lines = scene_lines(&d);
    lines.push("/ch/01/dyn/thr -33".into());
    let y = render(
        &Recall {
            scene: None,
            lines: &lines,
        },
        &s.samples[..end],
        0,
    )
    .unwrap();
    let rec = delayed(&y, 300);
    let al = Alignment::fixed(&s, 300);
    let fit = d.fits.iter().find(|f| f.path == "/ch/01/dyn/thr").unwrap();
    let r = fit_param(&d, None, &[], fit, &s, &rec, al, 7).unwrap();
    assert!((r.fitted + 33.0).abs() <= 0.5, "{r:?}");
    assert!(r.rms_fitted < 0.1 && r.rms_nominal > 1.0, "{r:?}");
}

// ---- slow (release, make check-full) ----------------------------------------------------------

fn analyse_one(name: &str, perturb: &[&str]) -> verify::SceneReport {
    let s = suite::build();
    let d = find_scene(name).unwrap();
    let p: Vec<String> = perturb.iter().map(|x| x.to_string()).collect();
    let rec = simulate_recording(&d, &p, &s, 611, Some(-90.0)).unwrap();
    verify::analyse_scene(&d, None, &s, &rec, AnalyseOptions::default()).unwrap()
}

#[test]
#[ignore = "slow: run with make check-full"]
fn every_quick_scene_passes_an_identical_console() {
    let s = suite::build();
    for d in catalog().into_iter().filter(|d| d.quick) {
        let rec = simulate_recording(&d, &[], &s, 611, Some(-90.0)).unwrap();
        let r = verify::analyse_scene(
            &d,
            None,
            &s,
            &rec,
            AnalyseOptions {
                fit: false,
                fit_evals: 5,
            },
        )
        .unwrap();
        assert!(r.ok(), "{}: {:#?}", d.name, r.metrics);
        assert!(
            (r.latency_ms - 611.0 / 48.0).abs() < 0.03,
            "{}: {}",
            d.name,
            r.latency_ms
        );
        for h in &r.hypos {
            assert!(h.ranking[0].0.contains("simulator"), "{}: {h:?}", d.name);
        }
    }
}

#[test]
#[ignore = "slow: run with make check-full"]
fn fitter_recovers_perturbed_parameters() {
    let near = |r: &verify::SceneReport, path: &str, want: f64, rel: f64| {
        let f = r.fits.iter().find(|f| f.path == path).unwrap();
        assert!(
            (f.fitted / want - 1.0).abs() <= rel,
            "{}: {path} fitted {} want {want} ({f:?})",
            r.scene,
            f.fitted
        );
        assert!(!r.ok(), "{}: the perturbation must be flagged", r.scene);
    };
    let r = analyse_one("10-gate", &["/ch/01/gate/release 500"]);
    near(&r, "/ch/01/gate/release", 500.0, 0.1);
    near(&r, "/ch/01/gate/thr", -30.0, 0.02);
    let r = analyse_one(
        "13-dyn-peak",
        &["/ch/01/dyn/thr -33", "/ch/01/dyn/release 400"],
    );
    near(&r, "/ch/01/dyn/thr", -33.0, 0.02);
    near(&r, "/ch/01/dyn/release", 400.0, 0.12);
    let r = analyse_one("20-fx-hall", &["/fx/1/par/02 2.2"]);
    near(&r, "/fx/1/par/02", 2.2, 0.05);
    let r = analyse_one("30-fx-dly", &["/fx/1/par/02 250"]);
    near(&r, "/fx/1/par/02", 250.0, 0.01);
    let r = analyse_one("02-lowcut-12", &["/ch/01/preamp/hpf 80"]);
    near(&r, "/ch/01/preamp/hpf", 80.0, 0.03);
}

#[test]
#[ignore = "slow: run with make check-full"]
fn simulated_reaper_session_take_round_trips() {
    let kit = tmp("session");
    let defs = verify::gen(&kit, true).unwrap();
    let s = suite::build();
    let mut take = Take::default();
    for (i, d) in defs.iter().enumerate() {
        let p: Vec<String> = if d.name == "01-pan-centre" {
            vec!["/ch/01/mix/pan -20".into()]
        } else {
            vec![]
        };
        let y = simulate_recording(d, &p, &s, 0, None).unwrap();
        let start = (verify::reaper::slot_start(i, s.seconds()) * FS as f64) as usize + 200;
        take.main.resize(start + y.len(), 0.0);
        take.dry.resize(start + y.len(), 0.0);
        take.main[start..].copy_from_slice(&y.main);
        take.dry[start..].copy_from_slice(&y.dry);
    }
    let wav = kit.join("take.wav");
    x32_render::wav::write_pcm(&wav, 2, FS, 24, &take.interleaved()).unwrap();
    let rs = verify::analyse_all(
        &kit,
        Recordings::Session(Path::new(&wav)),
        &[],
        AnalyseOptions {
            fit: false,
            fit_evals: 5,
        },
    )
    .unwrap();
    assert_eq!(rs.len(), defs.len());
    for r in &rs {
        assert!(
            (r.latency_ms - 200.0 / 48.0).abs() < 0.05,
            "{}: {}",
            r.scene,
            r.latency_ms
        );
        assert_eq!(
            r.ok(),
            r.scene != "01-pan-centre",
            "{}: {:#?}",
            r.scene,
            r.metrics
        );
    }
    let doc = "a\n<!-- verify:results:begin -->\nold\n<!-- verify:results:end -->\nb\n";
    let new = verify::replace_block(doc, "results", &verify::results_table(&rs)).unwrap();
    assert!(new.contains("`01-pan-centre`") && !new.contains("old") && new.ends_with("b\n"));
}

#[test]
fn verify_doc_scene_table_is_current() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/VERIFY-ON-HARDWARE.md");
    let doc = std::fs::read_to_string(&p).unwrap();
    let want = verify::replace_block(&doc, "scenes", &verify::scenes_table()).unwrap();
    assert!(
        doc == want,
        "docs/VERIFY-ON-HARDWARE.md scene table is stale: run tools/verify-hardware/verify.sh scenes --update-doc"
    );
}
