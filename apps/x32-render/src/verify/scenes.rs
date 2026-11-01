//! The scene catalog: one scene per assumption (or model) the hardware run checks.
//!
//! Every scene is the X32 power-on state plus [`base_lines`] (card in 1 -> ch 1 -> main LR ->
//! Out 1/2 -> card out 1/2, nothing else live) plus its own lines. A scene says which suite
//! sections ([`Kind`]) it is judged on, which parameters `analyse` may fit to the recording
//! ([`Fit`]) and which discrete alternatives it tells apart ([`Hypo`]).
//!
//! Add a scene = one entry in [`catalog`]; `gen` checks every line against the schema.
//! Forked in spirit from wing-simulator `apps/wing-render/src/verify/scenes.rs` @ 957b406 (catalog
//! layout, tiers); the scenes are X32's (the X062 task log wishlist).

use super::suite::Kind;
use x32_blocks::eq::BandType;

/// A parameter `analyse` fits to the recording: the store line `"{path} {value}"`, searched in
/// `lo..=hi` (geometrically when `log`) to minimise the deviation over `kinds`.
#[derive(Clone, Debug)]
pub struct Fit {
    pub label: &'static str,
    pub path: String,
    /// The value the scene sets.
    pub nominal: f64,
    pub lo: f64,
    pub hi: f64,
    pub log: bool,
    pub kinds: Vec<Kind>,
}

/// Discrete alternatives a scene distinguishes (expected recording-minus-render per alternative,
/// computed analytically; the simulator's own choice is the zero curve).
#[derive(Clone, Copy, Debug)]
pub enum Hypo {
    /// Centre-pan level of a mono channel on main L (sim: -3 dB constant power).
    PanLaw,
    /// Channel low cut at `fc` with `order` (sim: Butterworth of that order).
    LowcutSlope { order: usize, fc: f64 },
    /// EQ band discretisation near Nyquist (sim: [`x32_blocks::eq::DEFAULT_DISCRETISATION`]).
    EqDiscretisation {
        ty: BandType,
        f: f64,
        g: f64,
        q: f64,
    },
    /// main/mtx eq/1 crossover type: is eq/2 (here a PEQ `f g q`) active? (sim: yes)
    XoverEq2 { f: f64, g: f64, q: f64 },
}

#[derive(Clone, Debug)]
pub struct SceneDef {
    pub name: String,
    /// Quick tier (~20 min run) or full only.
    pub quick: bool,
    pub area: &'static str,
    pub assumption: &'static str,
    /// Tasks whose assumption this is.
    pub source: &'static str,
    pub kinds: Vec<Kind>,
    /// Store lines on top of [`base_lines`].
    pub lines: Vec<String>,
    pub fits: Vec<Fit>,
    pub hypos: Vec<Hypo>,
}

/// The kit patch: PLAY routing (card in N -> In N), card out 1-16 = Out 1-16, Out 1/2 = Main L/R
/// post, main LR at 0 dB, channel 1 from In 1 at 0 dB, panned hard left (unity on Main L under
/// any constant-power law), every processing block off; channel 2 from the same In 1, unprocessed,
/// hard right (card out 2 = the dry alignment reference). Other channels stay at the power-on
/// state (faders at -oo).
pub fn base_lines() -> Vec<String> {
    [
        "/config/routing PLAY",
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
        "/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16",
        "/outputs/main/01 1 POST OFF",
        "/outputs/main/02 2 POST OFF",
        "/main/st/mix ON 0 +0",
        "/main/st/eq OFF",
        "/main/st/dyn/on OFF",
        "/main/st/insert OFF PRE OFF",
        "/ch/01/config \"VERIFY\" 1 YE 1",
        "/ch/01/delay OFF 0.3",
        "/ch/01/preamp +0.0 OFF OFF 24 20",
        "/ch/01/gate/on OFF",
        "/ch/01/dyn/on OFF",
        "/ch/01/insert OFF POST OFF",
        "/ch/01/eq OFF",
        "/ch/01/mix ON 0 ON -100 OFF -oo",
        "/ch/01/automix OFF +0.0",
        // ch 2: the same input, unprocessed, hard right -> Main R -> card out 2 (alignment)
        "/ch/02/config \"DRY\" 1 WH 1",
        "/ch/02/delay OFF 0.3",
        "/ch/02/preamp +0.0 OFF OFF 24 20",
        "/ch/02/gate/on OFF",
        "/ch/02/dyn/on OFF",
        "/ch/02/insert OFF POST OFF",
        "/ch/02/eq OFF",
        "/ch/02/mix ON 0 ON +100 OFF -oo",
        "/ch/02/automix OFF +0.0",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn l(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn fit(
    label: &'static str,
    path: &str,
    nominal: f64,
    lo: f64,
    hi: f64,
    log: bool,
    kinds: &[Kind],
) -> Fit {
    Fit {
        label,
        path: path.into(),
        nominal,
        lo,
        hi,
        log,
        kinds: kinds.to_vec(),
    }
}

/// FX type `token` in slot 1 as a post-fader insert on channel 1 (`FX1L`: the left / A half),
/// at its defaults plus `pars` (`(position 1-based, value)`).
fn fx(token: &str, pars: &[(usize, &str)]) -> Vec<String> {
    let mut v = vec![format!("/fx/1 {token}")];
    v.extend(pars.iter().map(|(p, x)| format!("/fx/1/par/{p:02} {x}")));
    v.push("/ch/01/insert ON POST FX1L".into());
    v
}

#[allow(clippy::too_many_arguments)]
fn scene(
    name: &str,
    quick: bool,
    area: &'static str,
    assumption: &'static str,
    source: &'static str,
    kinds: &[Kind],
    lines: Vec<String>,
    fits: Vec<Fit>,
    hypos: Vec<Hypo>,
) -> SceneDef {
    SceneDef {
        name: name.into(),
        quick,
        area,
        assumption,
        source,
        kinds: kinds.to_vec(),
        lines,
        fits,
        hypos,
    }
}

/// Every scene, quick tier first within each area.
pub fn catalog() -> Vec<SceneDef> {
    use Kind::*;
    let dynl = |line: &str| l(&[line, "/ch/01/dyn/filter OFF 3.0 990.9"]);
    vec![
        // ---- path, pan ------------------------------------------------------------------------
        scene("00-thru", true, "Path",
            "unity path: card in 1 -> ch 1 (hard left) -> Main L -> card out 1 at 0 dB, flat, no colouration; console I/O latency baseline for every other scene",
            "X050", &[Fr, Stairs, Tone], vec![], vec![], vec![]),
        scene("01-pan-centre", true, "Pan law",
            "PAN_LAW: mono channel panned centre is -3 dB on Main L (constant power); -20 dBFS in -> -23 dBFS out",
            "X036", &[Stairs], l(&["/ch/01/mix/pan 0"]), vec![], vec![Hypo::PanLaw]),
        // ---- low cut ---------------------------------------------------------------------------
        scene("02-lowcut-12", true, "Low cut",
            "channel low cut 12 dB/oct is a 2nd-order Butterworth at hpf (X32-Edit only ever draws 24 dB/oct)",
            "X007, X031", &[Fr], l(&["/ch/01/preamp +0.0 OFF ON 12 101.4"]),
            vec![fit("low-cut corner (Hz)", "/ch/01/preamp/hpf", 101.4, 50.0, 200.0, true, &[Fr])],
            vec![Hypo::LowcutSlope { order: 2, fc: 101.4 }]),
        scene("03-lowcut-18", false, "Low cut",
            "channel low cut 18 dB/oct is a 3rd-order Butterworth at hpf",
            "X007, X031", &[Fr], l(&["/ch/01/preamp +0.0 OFF ON 18 101.4"]),
            vec![fit("low-cut corner (Hz)", "/ch/01/preamp/hpf", 101.4, 50.0, 200.0, true, &[Fr])],
            vec![Hypo::LowcutSlope { order: 3, fc: 101.4 }]),
        scene("04-lowcut-24", false, "Low cut",
            "channel low cut 24 dB/oct is a 4th-order Butterworth (as X32-Edit draws it)",
            "X007, X031", &[Fr], l(&["/ch/01/preamp +0.0 OFF ON 24 101.4"]),
            vec![], vec![Hypo::LowcutSlope { order: 4, fc: 101.4 }]),
        // ---- EQ --------------------------------------------------------------------------------
        scene("05-eq-peq10k", true, "EQ discretisation",
            "EQ near Nyquist: PEQ +12 dB Q2 at 10 kHz reads +1.6 dB at 15 kHz (bilinear) vs +3.1 (matched) vs +3.0 (X32-Edit display)",
            "X007, X033", &[Fr], l(&["/ch/01/eq ON", "/ch/01/eq/3 PEQ 10k02 +12 2.0"]),
            vec![fit("PEQ gain (dB)", "/ch/01/eq/3/g", 12.0, 6.0, 15.0, false, &[Fr])],
            vec![Hypo::EqDiscretisation { ty: BandType::Peq, f: 10_023.7, g: 12.0, q: 2.0 }]),
        scene("06-eq-hshv10k", false, "EQ discretisation",
            "EQ near Nyquist: HShv +12 dB at 10 kHz reads 11.73 dB at 15 kHz (bilinear) vs 11.33 (matched)",
            "X007, X033", &[Fr], l(&["/ch/01/eq ON", "/ch/01/eq/4 HShv 10k02 +12 2.0"]),
            vec![], vec![Hypo::EqDiscretisation { ty: BandType::HShv, f: 10_023.7, g: 12.0, q: 2.0 }]),
        scene("07-eq-veq", false, "EQ",
            "VEQ asymmetric bell: +12 dB Q 2 at 1 kHz (pole Q fixed for boost, bell widens with gain)",
            "X007, X033", &[Fr], l(&["/ch/01/eq ON", "/ch/01/eq/2 VEQ 1k00 +12 2.0"]),
            vec![fit("VEQ Q", "/ch/01/eq/2/q", 2.0, 0.5, 6.0, true, &[Fr])], vec![]),
        scene("08-eq-xover-main", false, "EQ crossover",
            "main eq/1 = BU12 (1-section crossover) leaves eq/2 active on the console (X32-Edit does not draw it)",
            "X007, X033", &[Fr],
            l(&["/main/st/eq ON", "/main/st/eq/1 BU12 101.4 +0 1.0", "/main/st/eq/2 PEQ 1k00 +12 2.0"]),
            vec![], vec![Hypo::XoverEq2 { f: 1000.0, g: 12.0, q: 2.0 }]),
        // ---- gate ------------------------------------------------------------------------------
        scene("10-gate", true, "Gate",
            "GATE static law (X007 exact) and time constants: attack 10 ms = 10-90 % (dB), hold 50 ms, release 200 ms, 40 Hz detector",
            "X032", &[Stairs, Steps, Bursts],
            l(&["/ch/01/gate ON GATE -30.0 60.0 10 50 200 0", "/ch/01/gate/filter OFF 3.0 990.9"]),
            vec![
                fit("gate threshold (dB)", "/ch/01/gate/thr", -30.0, -40.0, -20.0, false, &[Stairs]),
                fit("gate release (ms)", "/ch/01/gate/release", 200.0, 20.0, 2000.0, true, &[Steps, Bursts]),
            ], vec![]),
        scene("11-gate-exp2", false, "Gate",
            "EXP2 expander: 2:1 below threshold, floor at range",
            "X032", &[Stairs, Steps],
            l(&["/ch/01/gate ON EXP2 -40.0 30.0 5 20 150 0", "/ch/01/gate/filter OFF 3.0 990.9"]),
            vec![], vec![]),
        scene("12-gate-duck", false, "Gate",
            "DUCK: -range at or above threshold",
            "X032", &[Stairs], l(&["/ch/01/gate ON DUCK -30.0 20.0 5 20 150 0", "/ch/01/gate/filter OFF 3.0 990.9"]),
            vec![], vec![]),
        // ---- dynamics --------------------------------------------------------------------------
        scene("13-dyn-peak", true, "Dynamics",
            "COMP PEAK LOG: static law with the 1.0034 threshold factor, PEAK follower, attack 10 / release 150 ms",
            "X034", &[Stairs, Steps],
            dynl("/ch/01/dyn ON COMP PEAK LOG -30.0 4.0 0 0.00 10 10 150 POST 0 100 OFF"),
            vec![
                fit("comp threshold (dB)", "/ch/01/dyn/thr", -30.0, -36.0, -24.0, false, &[Stairs]),
                fit("comp attack (ms)", "/ch/01/dyn/attack", 10.0, 1.0, 120.0, true, &[Steps]),
                fit("comp release (ms)", "/ch/01/dyn/release", 150.0, 10.0, 2000.0, true, &[Steps]),
            ], vec![]),
        scene("14-dyn-rms", true, "Dynamics",
            "COMP RMS LOG: RMS detector 20 ms (EXP 2 ms) vs averaging, same static law",
            "X034", &[Stairs, Steps],
            dynl("/ch/01/dyn ON COMP RMS LOG -30.0 4.0 0 0.00 10 10 150 POST 0 100 OFF"),
            vec![
                fit("comp attack (ms)", "/ch/01/dyn/attack", 10.0, 1.0, 120.0, true, &[Steps]),
                fit("comp release (ms)", "/ch/01/dyn/release", 150.0, 10.0, 2000.0, true, &[Steps]),
            ], vec![]),
        scene("15-dyn-lin", false, "Dynamics",
            "COMP LIN envelope: linear-time ballistics (100.183 dB/s per unit), same static law",
            "X034", &[Stairs, Steps],
            dynl("/ch/01/dyn ON COMP PEAK LIN -30.0 4.0 0 0.00 10 10 150 POST 0 100 OFF"),
            vec![fit("comp release (ms)", "/ch/01/dyn/release", 150.0, 10.0, 2000.0, true, &[Steps])], vec![]),
        scene("16-dyn-auto", false, "Dynamics",
            "COMP AUTO: programme-dependent attack/release constants",
            "X034", &[Steps, Bursts],
            dynl("/ch/01/dyn ON COMP PEAK LOG -30.0 4.0 0 0.00 10 10 150 POST 0 100 ON"),
            vec![], vec![]),
        scene("17-dyn-knee-makeup-mix", false, "Dynamics",
            "knee 5 (1.2 x knee bits wide), make-up +6 dB applied after the 50 % mix (order)",
            "X034", &[Stairs],
            dynl("/ch/01/dyn ON COMP PEAK LOG -30.0 4.0 5 6.00 10 10 150 POST 0 50 OFF"),
            vec![], vec![]),
        scene("18-dyn-exp", false, "Dynamics",
            "EXP mode: downward expansion below threshold and its floor",
            "X034", &[Stairs, Steps],
            dynl("/ch/01/dyn ON EXP PEAK LOG -30.0 3.0 0 0.00 10 10 150 POST 0 100 OFF"),
            vec![], vec![]),
        // ---- FX: reverbs -------------------------------------------------------------------------
        scene("20-fx-hall", true, "FX reverb",
            "HALL: Decay = mid-band RT60, PreDelay exact, voicing (insert on ch 1, FX1L)",
            "X041b", &[Ir], fx("HALL", &[]),
            vec![fit("HALL Decay (s)", "/fx/1/par/02", 1.57, 0.3, 6.0, true, &[Ir])], vec![]),
        scene("21-fx-plate", false, "FX reverb", "PLAT: Decay = RT60, PreDelay", "X041b", &[Ir], fx("PLAT", &[]),
            vec![fit("PLAT Decay (s)", "/fx/1/par/02", 2.11, 0.3, 6.0, true, &[Ir])], vec![]),
        scene("22-fx-room", false, "FX reverb", "ROOM: Decay = RT60, early reflections", "X041b", &[Ir], fx("ROOM", &[]),
            vec![fit("ROOM Decay (s)", "/fx/1/par/02", 0.43, 0.2, 3.0, true, &[Ir])], vec![]),
        scene("23-fx-ambi", false, "FX reverb", "AMBI: Decay = RT60", "X041b", &[Ir], fx("AMBI", &[]), vec![], vec![]),
        scene("24-fx-rplt", false, "FX reverb", "RPLT: Decay = RT60, echo taps", "X041b", &[Ir], fx("RPLT", &[]), vec![], vec![]),
        scene("25-fx-cham", false, "FX reverb", "CHAM: Decay = RT60, ER taps", "X041b", &[Ir], fx("CHAM", &[]), vec![], vec![]),
        scene("26-fx-vrev", true, "FX reverb",
            "VREV: Decay = RT60 (Vintage off), LO/HI MULT, PreDelay", "X041c", &[Ir], fx("VREV", &[]),
            vec![fit("VREV Decay (s)", "/fx/1/par/02", 3.0, 0.5, 8.0, true, &[Ir])], vec![]),
        scene("27-fx-vrm", false, "FX reverb", "VRM: Decay = RT60, ER delays", "X041c", &[Ir], fx("VRM", &[]), vec![], vec![]),
        scene("28-fx-gate-rev", false, "FX reverb", "GATE reverb: envelope cut at Decay, attack", "X041c", &[Ir], fx("GATE", &[]), vec![], vec![]),
        scene("29-fx-rvrs", false, "FX reverb", "RVRS: swell peaks at PreDelay + Decay, Rise", "X041c", &[Ir], fx("RVRS", &[]), vec![], vec![]),
        // ---- FX: delay -----------------------------------------------------------------------------
        scene("30-fx-dly", true, "FX delay",
            "DLY: tap = Time x Factor (+ Offset), feedback decay per repeat, LC/HC filters",
            "X041d", &[Ir], fx("DLY", &[]),
            vec![fit("DLY Time (ms)", "/fx/1/par/02", 223.0, 150.0, 300.0, false, &[Ir])], vec![]),
        scene("31-fx-3tap", false, "FX delay", "3TAP: tap times = Time x Factor", "X041d", &[Ir], fx("3TAP", &[]), vec![], vec![]),
        // ---- FX: EQ ------------------------------------------------------------------------------
        scene("32-fx-geq", true, "FX GEQ",
            "GEQ: band 1k +12 dB is a constant-Q 4.32 (1/3 oct) bell (WING law, [H] for X32)",
            "X041a", &[Fr], fx("GEQ", &[(18, "12")]), vec![], vec![]),
        scene("33-fx-teq", false, "FX GEQ", "TEQ: TruEQ solver, 1k +12 dB lands at the slider", "X041a", &[Fr], fx("TEQ", &[(18, "12")]), vec![], vec![]),
        scene("34-fx-p1a", false, "FX Pultec",
            "P1A: LoBoost 5 at 60 Hz + HiBoost 5 at 12 kHz curves, transformer colour",
            "X041i", &[Fr, Tone], fx("P1A", &[(3, "5"), (4, "60"), (7, "5")]), vec![], vec![]),
        scene("35-fx-pq5", false, "FX Pultec", "PQ5: EQ5 curves, transformer colour", "X041i", &[Fr, Tone], fx("PQ5", &[(4, "5"), (6, "5")]), vec![], vec![]),
        // ---- FX: dynamics ----------------------------------------------------------------------------
        scene("36-fx-lim", true, "FX dynamics",
            "LIM: ceiling = OutGain, Squeeze/Knee/Auto Gain, release, 64-sample look-ahead latency",
            "X041h", &[Stairs, Steps], fx("LIM", &[(1, "12")]), vec![], vec![]),
        scene("37-fx-fair", false, "FX dynamics", "FAC: vari-mu static curve and Time constants", "X041j", &[Stairs, Steps, Tone], fx("FAC", &[]), vec![], vec![]),
        scene("38-fx-leisure", false, "FX dynamics", "LEC: opto curve and release memory", "X041j", &[Stairs, Steps], fx("LEC", &[]), vec![], vec![]),
        scene("39-fx-ultimo", true, "FX dynamics",
            "ULC: FET curve, attack/release taper, 53-sample latency", "X041j", &[Stairs, Steps, Tone], fx("ULC", &[]), vec![], vec![]),
        scene("40-fx-deesser", false, "FX dynamics", "DES: side bands and range", "X041h", &[Fr, Bursts], fx("DES", &[(1, "20"), (2, "20")]), vec![], vec![]),
        scene("41-fx-wavd", false, "FX dynamics", "WAVD: attack/sustain dB mapping", "X041h", &[Steps, Bursts], fx("WAVD", &[(1, "10"), (2, "-10")]), vec![], vec![]),
        scene("42-fx-cmb", false, "FX dynamics", "CMB: crossover spacing, attack, band lock, SBC", "X041h", &[Fr, Stairs, Steps], fx("CMB", &[(12, "-20")]), vec![], vec![]),
        // ---- FX: colour ----------------------------------------------------------------------------
        scene("43-fx-enh", false, "FX enhancer", "ENH: band maps, harmonic shares, 46-sample latency", "X041k", &[Fr, Tone], fx("ENH", &[]), vec![], vec![]),
        scene("44-fx-exc", false, "FX enhancer", "EXC: tune/harmonics/timbre, latency", "X041k", &[Fr, Tone], fx("EXC", &[]), vec![], vec![]),
        scene("45-fx-amp", true, "FX amp", "AMP: voicing, cabinet, default level, latency", "X041l", &[Fr, Stairs, Tone], fx("AMP", &[]), vec![], vec![]),
        scene("46-fx-drv", false, "FX amp", "DRV: drive range/unity, Even=0 no H2, cut slopes", "X041l", &[Fr, Stairs, Tone], fx("DRV", &[]), vec![], vec![]),
        scene("47-fx-son", false, "FX enhancer", "SON: contours, low-band delay", "X041k", &[Fr, Tone], fx("SON", &[]), vec![], vec![]),
    ]
}
