//! RT processors applying a [`RoutingTable`]: the [`InputRouter`] (engine externals -> the 40
//! routed input strips) and the [`OutputRouter`] (strip taps / inputs -> every physical output).
//! Each holds its own [`RoutingReader`] and adopts a newly published table at the start of its
//! block (wait-free, no allocation or free).

use crate::graph::{NodeIo, ProcessCtx, Processor};
use crate::params::ParamMsg;
use crate::topology::{EXT_AES50B_IN, EXT_LOCAL_IN, OUT_REC};

use super::table::{RoutingTable, ROUTED_INPUTS};
use super::RoutingReader;

/// Level-0 node: input `e` is engine external `e` (all of them); output `i` is the source of
/// input strip `i` (ch 1-32, aux in 1-8) per [`RoutingTable::inputs`].
///
/// **Headamp gain** (X035): `/headamp/NNN/gain` belongs to the source, not the channel
/// (signal-flow.md 2). Headamp `h` (`0..128`: local 1-32, AES50-A 1-48, AES50-B 1-48) is
/// external `EXT_LOCAL_IN + h`; the router scales that external by the headamp's linear gain
/// ([`InputRouter::HEADAMP`] `+ h`, block `MIX`) wherever it routes it, so every strip fed by a
/// headamp gets its gain and card / USB / aux / FX / bus sources get 0 dB (virtual soundcheck
/// included). A gain change ramps linearly across one block.
pub struct InputRouter {
    reader: RoutingReader,
    /// Linear gain per headamp: target, and the value applied at the end of the last block.
    headamp: [(f32, f32); HEADAMPS],
}

/// Headamps (local 32 + AES50-A 48 + AES50-B 48).
pub const HEADAMPS: usize = 128;
const _: () = assert!(EXT_AES50B_IN + 48 == EXT_LOCAL_IN + HEADAMPS);

impl InputRouter {
    /// A router reading tables from `reader`.
    pub fn new(reader: RoutingReader) -> Self {
        Self {
            reader,
            headamp: [(1.0, 1.0); HEADAMPS],
        }
    }

    /// Outputs of the node.
    pub const OUTPUTS: u32 = ROUTED_INPUTS as u32;

    /// Parameter (block `MIX`) of headamp 0's linear gain; headamp `h` is `HEADAMP + h`.
    pub const HEADAMP: u16 = 0;

    /// Target linear gain of headamp `h`.
    pub fn headamp_gain(&self, h: usize) -> f32 {
        self.headamp.get(h).map_or(1.0, |g| g.0)
    }

    /// The table in use.
    pub fn table(&self) -> &RoutingTable {
        self.reader.get()
    }
}

impl Processor for InputRouter {
    #[inline]
    fn process(&mut self, _ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        self.reader.update();
        let ins = io.inputs();
        let t = self.reader.get();
        for (j, &e) in t.inputs.iter().enumerate() {
            let o = io.output(j);
            let e = e as usize;
            if e >= ins.len() {
                o.fill(0.0);
                continue;
            }
            let x = ins.get(e);
            match e
                .checked_sub(EXT_LOCAL_IN)
                .and_then(|h| self.headamp.get(h))
            {
                Some(&(g, g0)) if g != g0 => {
                    let step = (g - g0) / o.len().max(1) as f32;
                    for (k, (o, &x)) in o.iter_mut().zip(x).enumerate() {
                        *o = (g0 + step * (k + 1) as f32) * x;
                    }
                }
                Some(&(g, _)) if g != 1.0 => {
                    for (o, &x) in o.iter_mut().zip(x) {
                        *o = g * x;
                    }
                }
                _ => o.copy_from_slice(x),
            }
        }
        for h in &mut self.headamp {
            h.1 = h.0;
        }
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        if let ParamMsg::Set {
            block: crate::strip::block::MIX,
            param,
            value,
        } = *msg
        {
            if let Some(h) = self
                .headamp
                .get_mut(param.wrapping_sub(Self::HEADAMP) as usize)
            {
                if value.is_finite() && value >= 0.0 {
                    h.0 = value;
                }
            }
        }
    }
}

/// Output-patch node: output `j` = input `outputs[j].src` x `outputs[j].gain`. A gain change
/// with an unchanged source (a `+M` tap following a mute, a polarity flip) ramps linearly over
/// one block instead of stepping.
///
/// **Output delay** (X036, `/outputs/main/NN/delay/{on,time}`, local XLR outs only \[O]): the
/// signal of `/outputs/main/k+1` runs through delay line `k` (up to [`MAX_OUTPUT_DELAY_MS`],
/// [`OutputRouter::with_delay`]) after the tap and gain (signal-flow.md 8). The table's
/// [`RoutingTable::delay`] says which physical outputs carry that signal: the local XLR out it is
/// patched to and every AES50 / card copy of it (`OUT1-8`-style blocks, user patch; X037). The
/// first such output runs the line, the others copy it. A delay change crossfades linearly from
/// the old to the new read position across one block (no click, no pitch sweep). Parameters
/// (block `MIX`): [`OutputRouter::DELAY_ON`] `+ k` (0/1), [`OutputRouter::DELAY_MS`] `+ k` (ms)
/// for `/outputs/main/k+1`.
///
/// **USB recorder trim** (X065, `/config/tape/gainL|gainR`, -6..+24 dB: "the input trim for the
/// currently selected channel of the stereo recorder", X32 manual 7.11.2): outputs
/// [`OUT_REC`] L / R are also x [`OutputRouter::REC_GAIN`] `+ 0/1` (linear), ramped over one
/// block on change.
pub struct OutputRouter {
    reader: RoutingReader,
    last: Box<[(u16, f32)]>,
    delay: Option<Delays>,
    /// USB recorder trim: target and last applied gain, L / R.
    rec: [f32; 2],
    rec_applied: [f32; 2],
}

/// Longest output delay (`/outputs/main/NN/delay/time` 0.3..500 ms).
pub const MAX_OUTPUT_DELAY_MS: f32 = 500.0;

/// Most delay lines an [`OutputRouter`] carries (`/outputs/main/01..16`).
pub const MAX_DELAY_LINES: usize = 16;

struct Delays {
    sample_rate: f32,
    lines: Box<[DelayLine]>,
}

struct DelayLine {
    buf: Box<[f32]>,
    write: usize,
    on: bool,
    ms: f32,
    /// Delay in samples: target and the one applied in the last block.
    target: usize,
    cur: usize,
}

impl DelayLine {
    fn retarget(&mut self, sr: f32) {
        let d = if self.on {
            (self.ms.clamp(0.0, MAX_OUTPUT_DELAY_MS) * sr / 1000.0).round() as usize
        } else {
            0
        };
        self.target = d.min(self.buf.len().saturating_sub(1));
    }

    /// Delay `x` in place (RT-safe).
    #[inline]
    fn run(&mut self, x: &mut [f32]) {
        let len = self.buf.len();
        let n = x.len();
        let (d0, d1) = (self.cur, self.target);
        if d0 == 0 && d1 == 0 {
            // keep the history current so switching on is click-free
            for &v in x.iter() {
                self.buf[self.write] = v;
                self.write = (self.write + 1) % len;
            }
            return;
        }
        let inv = 1.0 / n.max(1) as f32;
        for (i, v) in x.iter_mut().enumerate() {
            self.buf[self.write] = *v;
            let at = |d: usize| self.buf[(self.write + len - d) % len];
            *v = if d0 == d1 {
                at(d1)
            } else {
                let k = (i + 1) as f32 * inv;
                at(d0) * (1.0 - k) + at(d1) * k
            };
            self.write = (self.write + 1) % len;
        }
        self.cur = d1;
    }
}

impl OutputRouter {
    /// A router with `outputs` outputs reading tables from `reader`.
    pub fn new(reader: RoutingReader, outputs: usize) -> Self {
        Self {
            reader,
            last: vec![(super::table::NONE, 0.0); outputs].into(),
            delay: None,
            rec: [1.0; 2],
            rec_applied: [1.0; 2],
        }
    }

    /// Give `/outputs/main/01..count` a delay line each (up to [`MAX_OUTPUT_DELAY_MS`] at
    /// `sample_rate`, blocks of up to `block`; at most [`MAX_DELAY_LINES`]). Allocates (control
    /// thread, build time).
    pub fn with_delay(mut self, count: usize, sample_rate: f32, block: usize) -> Self {
        let count = count.min(MAX_DELAY_LINES);
        let cap = (MAX_OUTPUT_DELAY_MS * sample_rate / 1000.0).ceil() as usize + block.max(1) + 1;
        let lines = (0..count)
            .map(|_| DelayLine {
                buf: vec![0.0; cap].into(),
                write: 0,
                on: false,
                ms: 0.3,
                target: 0,
                cur: 0,
            })
            .collect();
        self.delay = Some(Delays { sample_rate, lines });
        self
    }

    /// Parameter (block `MIX`) of delayed output 0's delay switch (0/1).
    pub const DELAY_ON: u16 = 0;
    /// Parameter (block `MIX`) of delayed output 0's delay time in ms.
    pub const DELAY_MS: u16 = 64;
    /// Parameter (block `MIX`) of the USB recorder L trim (linear; `+ 1` = R).
    pub const REC_GAIN: u16 = 128;

    /// Target delay of delayed output `k` in samples (0 = off).
    pub fn delay_samples(&self, k: usize) -> usize {
        self.delay
            .as_ref()
            .and_then(|d| d.lines.get(k))
            .map_or(0, |l| l.target)
    }

    /// The table in use.
    pub fn table(&self) -> &RoutingTable {
        self.reader.get()
    }
}

impl Processor for OutputRouter {
    #[inline]
    fn process(&mut self, _ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        self.reader.update();
        let ins = io.inputs();
        let n = io.block_size();
        let t = self.reader.get();
        for j in 0..io.num_outputs().min(t.outputs.len()) {
            let r = t.outputs[j];
            let o = io.output(j);
            let (src, prev) = self.last[j];
            self.last[j] = (r.src, r.gain);
            if (r.src as usize) >= ins.len() || (r.gain == 0.0 && (src != r.src || prev == 0.0)) {
                o.fill(0.0);
                continue;
            }
            let x = ins.get(r.src as usize);
            if src == r.src && prev != r.gain {
                let step = (r.gain - prev) / n as f32;
                for (i, (o, &x)) in o.iter_mut().zip(x).enumerate() {
                    *o = x * (prev + step * (i + 1) as f32);
                }
            } else if r.gain == 1.0 {
                o.copy_from_slice(x);
            } else {
                for (o, &x) in o.iter_mut().zip(x) {
                    *o = x * r.gain;
                }
            }
        }
        // USB recorder input trim (ramped)
        let outs = io.outputs();
        for c in 0..2 {
            let (g0, g1) = (self.rec_applied[c], self.rec[c]);
            self.rec_applied[c] = g1;
            let j = OUT_REC + c;
            if g0 == 1.0 && g1 == 1.0 || (j + 1) * n > outs.len() {
                continue;
            }
            let o = &mut outs[j * n..(j + 1) * n];
            let step = (g1 - g0) / n.max(1) as f32;
            for (i, v) in o.iter_mut().enumerate() {
                *v *= g0 + step * (i + 1) as f32;
            }
        }
        if let Some(d) = self.delay.as_mut() {
            // the first output carrying /outputs/main/k+1 runs line k, later ones copy it
            let mut first = [usize::MAX; MAX_DELAY_LINES];
            let outs = io.outputs();
            for (j, &k) in t.delay.iter().enumerate() {
                let Some(k) = (k as usize).checked_sub(1) else {
                    continue;
                };
                let (Some(line), Some(f)) = (d.lines.get_mut(k), first.get_mut(k)) else {
                    continue;
                };
                if (j + 1) * n > outs.len() {
                    break;
                }
                if *f == usize::MAX {
                    line.run(&mut outs[j * n..(j + 1) * n]);
                    *f = j;
                } else {
                    outs.copy_within(*f * n..(*f + 1) * n, j * n);
                }
            }
        }
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        let ParamMsg::Set {
            block: crate::strip::block::MIX,
            param,
            value,
        } = *msg
        else {
            return;
        };
        if (Self::REC_GAIN..Self::REC_GAIN + 2).contains(&param) {
            if value.is_finite() {
                self.rec[(param - Self::REC_GAIN) as usize] = value.max(0.0);
            }
            return;
        }
        let Some(d) = self.delay.as_mut() else {
            return;
        };
        let (k, ms) = if param >= Self::DELAY_MS {
            ((param - Self::DELAY_MS) as usize, true)
        } else {
            ((param - Self::DELAY_ON) as usize, false)
        };
        let sr = d.sample_rate;
        if let Some(l) = d.lines.get_mut(k) {
            if ms {
                if value.is_finite() {
                    l.ms = value;
                }
            } else {
                l.on = value >= 0.5;
            }
            l.retarget(sr);
        }
    }
}
