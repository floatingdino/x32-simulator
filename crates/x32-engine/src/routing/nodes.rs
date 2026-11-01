//! RT processors applying a [`RoutingTable`]: the [`InputRouter`] (engine externals -> the 40
//! routed input strips) and the [`OutputRouter`] (strip taps / inputs -> every physical output).
//! Each holds its own [`RoutingReader`] and adopts a newly published table at the start of its
//! block (wait-free, no allocation or free).

use crate::graph::{NodeIo, ProcessCtx, Processor};

use super::table::{RoutingTable, ROUTED_INPUTS};
use super::RoutingReader;

/// Level-0 node: input `e` is engine external `e` (all of them); output `i` is the source of
/// input strip `i` (ch 1-32, aux in 1-8) per [`RoutingTable::inputs`].
pub struct InputRouter {
    reader: RoutingReader,
}

impl InputRouter {
    /// A router reading tables from `reader`.
    pub fn new(reader: RoutingReader) -> Self {
        Self { reader }
    }

    /// Outputs of the node.
    pub const OUTPUTS: u32 = ROUTED_INPUTS as u32;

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
            if (e as usize) < ins.len() {
                o.copy_from_slice(ins.get(e as usize));
            } else {
                o.fill(0.0);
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
