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
pub struct OutputRouter {
    reader: RoutingReader,
    last: Box<[(u16, f32)]>,
}

impl OutputRouter {
    /// A router with `outputs` outputs reading tables from `reader`.
    pub fn new(reader: RoutingReader, outputs: usize) -> Self {
        Self {
            reader,
            last: vec![(super::table::NONE, 0.0); outputs].into(),
        }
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
    }
}
