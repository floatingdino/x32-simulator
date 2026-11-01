//! The REAPER session of a kit (`session.RPP`): one pass over every scene on one timeline.
//!
//! ```text
//! track 1 "STIMULUS"  suite.wav once per scene, hardware out 1 (mono) only, no master send
//! track 2 "RETURN"    armed, records stereo input 1/2, monitoring off
//! markers             "RECALL <scene>" GAP seconds before each slot; region <scene> per slot
//! ```
//! With REAPER's audio device on the X32 (X-USB), hardware out 1 is card in 1 and inputs 1/2 are
//! card outs 1/2 (Main L = the path under test, Main R = the dry alignment reference). Record the whole timeline in one take, recalling each scene
//! at its marker; `x32-verify analyse --session <take.wav>` cuts it up by the manifest's slot
//! times. The file is plain text: `crate::rpp` reads it back (tests).

use super::suite::FS;

/// Seconds before each slot (time to recall the next scene on the console).
pub const GAP_S: f64 = 15.0;
/// Seconds after the last slot.
pub const TAIL_S: f64 = 5.0;

/// Start time (s) of slot `i` for a suite of `suite_s` seconds.
pub fn slot_start(i: usize, suite_s: f64) -> f64 {
    GAP_S + i as f64 * (suite_s + GAP_S)
}

/// The project text for `scenes` (in order) and a suite of `suite_s` seconds stored as
/// `suite.wav` next to the project.
pub fn session_rpp(scenes: &[String], suite_s: f64) -> String {
    let mut s = String::new();
    s.push_str("<REAPER_PROJECT 0.1 \"6.0/x32-verify\" 0\n");
    s.push_str(&format!("  SAMPLERATE {FS} 1 0\n"));
    s.push_str("  RECORD_PATH \"rec\" \"\"\n");
    let mut idx = 1;
    for (i, name) in scenes.iter().enumerate() {
        let t = slot_start(i, suite_s);
        s.push_str(&format!(
            "  MARKER {idx} {:.3} \"RECALL {name}\" 0\n",
            t - GAP_S + 1.0
        ));
        idx += 1;
        s.push_str(&format!("  MARKER {idx} {t:.3} \"{name}\" 1\n"));
        s.push_str(&format!("  MARKER {idx} {:.3} \"\" 1\n", t + suite_s));
        idx += 1;
    }
    s.push_str("  <TRACK\n    NAME STIMULUS\n    MUTESOLO 0 0 0\n    MAINSEND 0 0\n");
    // dest 0 | 1024 (mono out 1), mode 0, vol 1, pan 0, mute 0, phase 0, source 1024 (mono ch 1)
    s.push_str("    HWOUT 1024 0 1 0 0 0 0 1024 -1:U -1\n");
    for (i, name) in scenes.iter().enumerate() {
        s.push_str(&format!(
            "    <ITEM\n      POSITION {:.6}\n      LENGTH {suite_s:.6}\n      NAME \"{name}\"\n      <SOURCE WAVE\n        FILE \"suite.wav\"\n      >\n    >\n",
            slot_start(i, suite_s)
        ));
    }
    s.push_str("  >\n");
    // armed (1), input 1024 = stereo in 1/2, monitor off (0), record mode 0 = input audio
    s.push_str(
        "  <TRACK\n    NAME RETURN\n    MAINSEND 0 0\n    NCHAN 2\n    REC 1 1024 0 0 0 0 0\n  >\n",
    );
    s.push_str(">\n");
    s
}
