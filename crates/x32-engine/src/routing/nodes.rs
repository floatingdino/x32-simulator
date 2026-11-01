//! RT processors applying a [`RoutingTable`]: the [`InputRouter`] (engine externals -> the 40
//! routed input strips) and the [`OutputRouter`] (strip taps / inputs -> every physical output).
//! Each holds its own [`RoutingReader`] and adopts a newly published table at the start of its
//! block (wait-free, no allocation or free).

use crate::graph::{NodeIo, ProcessCtx, Processor};
use crate::params::ParamMsg;
use crate::topology::{EXT_AES50B_IN, EXT_LOCAL_IN};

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
/// **Output delay** (X036, `/outputs/main/NN/delay/{on,time}`, local XLR outs only [O]): outputs
/// configured with [`OutputRouter::with_delay`] run through a delay line of up to
/// [`MAX_OUTPUT_DELAY_MS`] after the tap and gain (signal-flow.md 8). A delay change crossfades
/// linearly from the old to the new read position across one block (no click, no
/// pitch sweep). Parameters (block `MIX`): [`OutputRouter::DELAY_ON`] `+ k` (0/1),
/// [`OutputRouter::DELAY_MS`] `+ k` (ms) for delayed output `k`.
pub struct OutputRouter {
    reader: RoutingReader,
    last: Box<[(u16, f32)]>,
    delay: Option<Delays>,
}

/// Longest output delay (`/outputs/main/NN/delay/time` 0.3..500 ms).
pub const MAX_OUTPUT_DELAY_MS: f32 = 500.0;

struct Delays {
    /// First delayed output.
    first: usize,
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
        }
    }

    /// Give outputs `first..first + count` a delay line (up to [`MAX_OUTPUT_DELAY_MS`] at
    /// `sample_rate`, blocks of up to `block`). Allocates (control thread, build time).
    pub fn with_delay(
        mut self,
        first: usize,
        count: usize,
        sample_rate: f32,
        block: usize,
    ) -> Self {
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
        self.delay = Some(Delays {
            first,
            sample_rate,
            lines,
        });
        self
    }

    /// Parameter (block `MIX`) of delayed output 0's delay switch (0/1).
    pub const DELAY_ON: u16 = 0;
    /// Parameter (block `MIX`) of delayed output 0's delay time in ms.
    pub const DELAY_MS: u16 = 64;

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
        if let Some(d) = self.delay.as_mut() {
            for (k, line) in d.lines.iter_mut().enumerate() {
                let j = d.first + k;
                if j < io.num_outputs() {
                    line.run(io.output(j));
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
