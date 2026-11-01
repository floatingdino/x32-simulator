//! An independent reference of the X32 mix rules (docs: `x32_engine::mix`), read straight from
//! the store by path. The tests compare the engine (composer messages and audio sums) against it.

#![allow(dead_code)]

use std::f32::consts::FRAC_PI_4;

use x32_model::{ParamStore, Value};

pub struct MixRef<'a>(pub &'a ParamStore);

/// Tap indices as in `x32_engine::strip::tap`.
pub const TAPS: usize = 7;
const POST: usize = 4;
const L: usize = 5;
const R: usize = 6;

impl MixRef<'_> {
    fn id(&self, path: &str) -> x32_model::ParamId {
        self.0
            .schema()
            .lookup_param(path)
            .unwrap_or_else(|| panic!("{path}"))
    }

    pub fn raw(&self, path: &str) -> i32 {
        self.0.get_raw(self.id(path))
    }

    pub fn on(&self, path: &str) -> bool {
        self.raw(path) != 0
    }

    pub fn has(&self, path: &str) -> bool {
        self.0.schema().lookup_param(path).is_some()
    }

    /// dB field as linear gain (-oo = 0).
    pub fn gain(&self, path: &str) -> f32 {
        match self.0.get(self.id(path)) {
            Some(Value::Float(db)) if db <= x32_model::FADER_MIN_DB => 0.0,
            Some(Value::Float(db)) => 10f32.powf(db / 20.0),
            v => panic!("{path}: {v:?}"),
        }
    }

    pub fn float(&self, path: &str) -> f32 {
        match self.0.get(self.id(path)) {
            Some(Value::Float(v)) => v,
            v => panic!("{path}: {v:?}"),
        }
    }

    /// Constant-power pan legs.
    pub fn pan(p: f32) -> (f32, f32) {
        let t = (p / 100.0 + 1.0) * FRAC_PI_4;
        if p <= -100.0 {
            (1.0, 0.0)
        } else if p >= 100.0 {
            (0.0, 1.0)
        } else {
            (t.cos(), t.sin())
        }
    }

    /// `/config/mono/link` ON ("M/C depends on Main LR").
    fn mc_link(&self) -> bool {
        self.raw("/config/mono/link") == 1
    }

    pub fn muted(&self, pre: &str) -> bool {
        if pre == "/main/m" && self.mc_link() && self.muted("/main/st") {
            return true;
        }
        let groups = (1..=6).fold(0, |m, k| {
            m | (self.on(&format!("/config/mute/{k}")) as i32) << (k - 1)
        });
        let dca_muted = (1..=8).fold(0, |m, k| {
            m | (!self.on(&format!("/dca/{k}/on")) as i32) << (k - 1)
        });
        !self.on(&format!("{pre}/mix/on"))
            || self.raw(&format!("{pre}/grp/mute")) & groups != 0
            || self.raw(&format!("{pre}/grp/dca")) & dca_muted != 0
    }

    pub fn dca_gain(&self, pre: &str) -> f32 {
        let bits = self.raw(&format!("{pre}/grp/dca"));
        (0..8)
            .filter(|k| bits >> k & 1 != 0)
            .map(|k| self.gain(&format!("/dca/{}/fader", k + 1)))
            .product()
    }

    /// Post-fader gain (fader x DCA, 0 when muted).
    pub fn post(&self, pre: &str) -> f32 {
        if self.muted(pre) {
            0.0
        } else {
            self.fader(pre)
        }
    }

    /// Fader-section gain: fader x DCAs (M/C with `/config/mono/link`: x main LR's).
    pub fn fader(&self, pre: &str) -> f32 {
        let follow = if pre == "/main/m" && self.mc_link() {
            self.fader("/main/st")
        } else {
            1.0
        };
        self.gain(&format!("{pre}/mix/fader")) * self.dca_gain(pre) * follow
    }

    fn lcr(&self) -> bool {
        self.raw("/config/mono/mode") == 1
    }

    /// `(L, R, C)` legs of a mono strip with LR pan and M/C.
    pub fn legs(&self, pre: &str) -> (f32, f32, f32) {
        let p = self.float(&format!("{pre}/mix/pan"));
        if self.lcr() && self.on(&format!("{pre}/mix/st")) && self.on(&format!("{pre}/mix/mono")) {
            let x = p / 100.0;
            let h = std::f32::consts::FRAC_PI_2;
            if x <= -1.0 {
                (1.0, 0.0, 0.0)
            } else if x >= 1.0 {
                (0.0, 1.0, 0.0)
            } else if x < 0.0 {
                let t = (x + 1.0) * h;
                (t.cos(), 0.0, t.sin())
            } else {
                let t = x * h;
                (0.0, t.sin(), t.cos())
            }
        } else {
            let (l, r) = Self::pan(p);
            (l, r, 1.0)
        }
    }

    fn linked(&self, kind: &str, d: usize) -> bool {
        let a = d / 2 * 2 + 1;
        self.on(&format!("/config/{kind}link/{a}-{}", a + 1))
    }

    /// Gain per tap (`IN/LC, <-EQ, EQ->, PRE, POST, L, R`) of send `d` (0-based) of strip
    /// `pre` into its destination (`kind` = "bus" or "mtx" for the link table), `src_pan` for
    /// `panFollow`.
    pub fn send(&self, pre: &str, kind: &str, d: usize) -> [f32; TAPS] {
        let mut g = [0.0; TAPS];
        if self.muted(pre) {
            return g;
        }
        let odd = format!("{pre}/mix/{:02}", d / 2 * 2 + 1);
        let own = format!("{pre}/mix/{:02}", d + 1);
        let linked = self.linked(kind, d);
        let sp = if linked { &odd } else { &own };
        let ty = self.raw(&format!("{odd}/type")) as usize;
        if !self.on(&format!("{sp}/on")) {
            return g;
        }
        let level = self.gain(&format!("{sp}/level"));
        if ty == 5 {
            // GRP: unity, POST (unlinked) or the post-pan leg (linked)
            g[if !linked {
                POST
            } else if d.is_multiple_of(2) {
                L
            } else {
                R
            }] = 1.0;
            return g;
        }
        if !linked {
            g[ty] = level;
            return g;
        }
        let pan = if self.raw(&format!("{odd}/panFollow")) != 0 {
            let p = format!("{pre}/mix/pan");
            if self.has(&p) {
                self.float(&p)
            } else {
                0.0
            }
        } else {
            self.float(&format!("{odd}/pan"))
        };
        let (pl, pr) = Self::pan(pan);
        g[ty] = level * if d.is_multiple_of(2) { pl } else { pr };
        g
    }
}
