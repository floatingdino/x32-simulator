//! `StripBlock` adapters between the engine's slot parameter numbering
//! (`x32_engine::params::console_map::layout`, what the store pipeline delivers) and the X031-X034
//! blocks' own numbering, plus the strip-assembly behaviour the blocks leave to X035: the Dyn slot's
//! external key (key bank -> [`DynBlock::process_keyed`]) and position, the EQ's state rescale on a
//! reorder, and the Insert slot (with the [`InsertRack`] hook the X040 FX rack implements).
//!
//! All adapters are allocation-, lock- and syscall-free after construction.

use x32_engine::params::console_map::layout;
use x32_engine::params::telemetry_kind;
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::{ProcessCtx, TelemetryWriter};

use crate::dynamics::{param as dp, DynBlock, DynParams, Position, RATIOS};
use crate::eq::{param as ep, Eq, EqKind};
use crate::input::{param as ip, InputBlock};
use crate::key::{keysrc_index, KeyBank, KeyIn};

/// Input slot: [`InputBlock`] behind the `layout::input` numbering.
pub struct InputSlot(pub InputBlock);

impl InputSlot {
    /// Block parameter of a layout parameter, and the converted value.
    pub fn map(p: u16, v: f32) -> Option<(u16, f32)> {
        use layout::input as l;
        Some(match p {
            l::TRIM => (ip::TRIM, v),
            l::INVERT => (ip::INVERT, v),
            l::HP_ON => (ip::HP_ON, v),
            // the store delivers the slope in dB/oct (12 / 18 / 24); the block takes the index
            l::HP_SLOPE => (ip::HP_SLOPE, ((v - 12.0) / 6.0).round().clamp(0.0, 2.0)),
            l::HP_FREQ => (ip::HPF, v),
            l::DELAY_ON => (ip::DELAY_ON, v),
            l::DELAY_MS => (ip::DELAY_TIME, v),
            _ => return None,
        })
    }
}

impl StripBlock for InputSlot {
    #[inline]
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        self.0.process(ctx, audio);
    }
    fn set_param(&mut self, p: u16, v: f32) {
        if let Some((p, v)) = Self::map(p, v) {
            self.0.set_param(p, v);
        }
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

/// Dyn slot: [`DynBlock`] behind the `layout::dynamics` numbering, with its external key read from
/// the [`KeyBank`] (`keysrc`, one block late like the gate's) and fed through
/// [`DynBlock::process_keyed`]; its `pos` drives the chain order (`StripBlock::post_eq`).
pub struct DynSlot {
    dyn_: DynBlock,
    key_in: Option<KeyIn>,
    key: Box<[f32]>,
}

impl DynSlot {
    /// `channels` 1 (mono strips) or 2 (main LR, input channels that may be stereo-linked);
    /// `bank`: external keys (`None` for strips without `keysrc`).
    pub fn new(fs: f64, max_block: usize, channels: usize, bank: Option<KeyBank>) -> Self {
        Self {
            dyn_: DynBlock::new(DynParams::default(), fs, channels),
            key_in: bank.map(KeyIn::new),
            key: vec![0.0; max_block.max(1)].into_boxed_slice(),
        }
    }

    /// The wrapped block.
    pub fn block(&self) -> &DynBlock {
        &self.dyn_
    }

    /// Block parameter of a layout parameter, and the converted value.
    pub fn map(p: u16, v: f32) -> Option<(u16, f32)> {
        use layout::dynamics as l;
        Some(match p {
            l::ON => (dp::ON, v),
            l::MODE => (dp::MODE, v),
            l::DET => (dp::DET, v),
            l::ENV => (dp::ENV, v),
            l::THR => (dp::THR, v),
            // the store delivers the ratio value (numeric enum); the block takes the RATIOS index
            l::RATIO => (dp::RATIO, ratio_index(v) as f32),
            l::KNEE => (dp::KNEE, v),
            l::MGAIN => (dp::MGAIN, v),
            l::ATTACK => (dp::ATTACK, v),
            l::HOLD => (dp::HOLD, v),
            l::RELEASE => (dp::RELEASE, v),
            l::POS => (dp::POS, v),
            l::KEYSRC => (dp::KEYSRC, v),
            l::MIX => (dp::MIX, v),
            l::AUTO => (dp::AUTO, v),
            l::FILTER_ON => (dp::FILTER_ON, v),
            l::FILTER_TYPE => (dp::FILTER_TYPE, v),
            l::FILTER_FREQ => (dp::FILTER_F, v),
            _ => return None,
        })
    }
}

/// Index of the [`RATIOS`] entry nearest to `r`.
pub fn ratio_index(r: f32) -> usize {
    let mut best = 0;
    for (i, x) in RATIOS.iter().enumerate() {
        if (x - r).abs() < (RATIOS[best] - r).abs() {
            best = i;
        }
    }
    best
}

impl StripBlock for DynSlot {
    #[inline]
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        let n = audio.frames().min(self.key.len());
        let key = &mut self.key[..n];
        if self.key_in.as_ref().is_some_and(|k| k.read(ctx.cycle, key)) {
            let k: &[f32] = key;
            self.dyn_.process_keyed(ctx, audio, Some(&[k]));
        } else {
            self.dyn_.process_keyed(ctx, audio, None);
        }
    }

    fn set_param(&mut self, p: u16, v: f32) {
        if !v.is_finite() {
            return;
        }
        if let Some((bp, bv)) = Self::map(p, v) {
            if bp == dp::KEYSRC {
                if let Some(k) = self.key_in.as_mut() {
                    k.route(keysrc_index(bv as i32));
                }
            }
            self.dyn_.set_param(bp, bv);
        }
    }

    fn commit(&mut self) {
        self.dyn_.commit();
    }

    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        self.dyn_.telemetry(block, out);
        let d = self.dyn_.dynamics();
        if d.params().on {
            out.push(block, telemetry_kind::DYN_KEY_DB, d.key_level_db());
        }
    }

    fn reset(&mut self) {
        self.dyn_.reset();
    }

    fn post_eq(&self) -> Option<bool> {
        Some(self.dyn_.position() == Position::Post)
    }

    fn current_gain(&self) -> f32 {
        self.dyn_.dynamics().current_gain()
    }
}

/// EQ slot: [`Eq`](struct@Eq) (X033) behind the `layout::eq` numbering (`ON`, `BAND + 4 b + {type,f,g,q}`).
pub struct EqSlot(pub Eq);

impl EqSlot {
    /// An EQ of `kind` at `fs`.
    pub fn new(kind: EqKind, fs: f64) -> Self {
        let mut eq = Eq::new(kind);
        eq.prepare(fs);
        Self(eq)
    }

    /// Block parameter of a layout parameter.
    pub fn map(p: u16) -> Option<u16> {
        use layout::eq as l;
        match p {
            l::ON => Some(ep::ON),
            p if p >= l::BAND => {
                let k = p - l::BAND;
                let band = (k / 4) as usize;
                (band < crate::eq::MAX_BANDS).then(|| ep::band(band, k % 4))
            }
            _ => None,
        }
    }
}

impl StripBlock for EqSlot {
    #[inline]
    fn process(&mut self, _ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        let (l, r) = audio.split();
        self.0.process(l, r);
    }
    fn set_param(&mut self, p: u16, v: f32) {
        if let Some(p) = Self::map(p) {
            self.0.set_param(p, v);
        }
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn scale_state(&mut self, k: f32) {
        self.0.scale_state(k as f64);
    }
}

/// What an insert runs (X040: [`crate::fx::FxInsert`] on the FX rack): process `audio` in place
/// through insert source `sel` (`/insert/sel` index: 1 = FX1L .. 16 = FX8R, 17.. = AUX1..6).
///
/// `audio` is stereo on main LR. On a mono strip (channel, bus, matrix) whose pair is linked with
/// shared detection, `audio` is `[own, partner]`: channel 1 is only the partner side recomputed
/// for detection (discarded after the chain), so a rack should process channel 0 through its
/// own FX half and may leave channel 1 alone (the partner strip runs its own insert).
pub trait InsertRack: Send {
    /// Process `audio` through `sel` (the insert is on).
    fn process(&mut self, sel: u16, ctx: &ProcessCtx, audio: &mut StripAudio<'_>);

    /// The insert's switch / selection after a parameter commit (driver thread, between cycles;
    /// the FX rack claims the selected slot half here). Default: nothing.
    fn configure(&mut self, on: bool, sel: u16) {
        let _ = (on, sel);
    }

    /// Called every block while a source is selected, on or off (the FX rack fades on/off
    /// changes). Default: [`InsertRack::process`] while on.
    fn process_insert(&mut self, on: bool, sel: u16, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        if on {
            self.process(sel, ctx, audio);
        }
    }

    /// Latency the insert adds (samples).
    fn latency(&self) -> usize {
        0
    }
}

/// Insert slot (`/insert {on, pos, sel}`): runs its [`InsertRack`] (X040 FX rack; no-op without); `pos`
/// orders the slot PRE / POST EQ (`StripBlock::post_eq`). Default POST, off.
pub struct InsertSlot {
    on: bool,
    post: bool,
    sel: u16,
    /// `(on, sel)` last handed to [`InsertRack::configure`].
    configured: Option<(bool, u16)>,
    rack: Option<Box<dyn InsertRack>>,
}

impl Default for InsertSlot {
    fn default() -> Self {
        Self::new(None)
    }
}

impl InsertSlot {
    /// An insert running through `rack` when on with a source selected.
    pub fn new(rack: Option<Box<dyn InsertRack>>) -> Self {
        Self {
            on: false,
            post: true,
            sel: 0,
            configured: None,
            rack,
        }
    }

    /// `(on, post, sel)`.
    pub fn state(&self) -> (bool, bool, u16) {
        (self.on, self.post, self.sel)
    }
}

impl StripBlock for InsertSlot {
    #[inline]
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        if self.sel != 0 {
            if let Some(r) = self.rack.as_mut() {
                r.process_insert(self.on, self.sel, ctx, audio);
            }
        }
    }
    fn set_param(&mut self, p: u16, v: f32) {
        use layout::insert as l;
        if !v.is_finite() {
            return;
        }
        match p {
            l::ON => self.on = v >= 0.5,
            l::POS => self.post = v >= 0.5,
            l::SEL => self.sel = v.max(0.0) as u16,
            _ => {}
        }
    }
    fn commit(&mut self) {
        let now = (self.on, self.sel);
        if self.configured != Some(now) {
            self.configured = Some(now);
            if let Some(r) = self.rack.as_mut() {
                r.configure(self.on, self.sel);
            }
        }
    }
    fn post_eq(&self) -> Option<bool> {
        Some(self.post)
    }
    fn latency(&self) -> usize {
        self.rack.as_ref().map_or(0, |r| r.latency())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_translation() {
        use layout::{dynamics as d, eq as e, input as i};
        assert_eq!(InputSlot::map(i::HP_SLOPE, 18.0), Some((ip::HP_SLOPE, 1.0)));
        assert_eq!(InputSlot::map(i::HP_SLOPE, 24.0), Some((ip::HP_SLOPE, 2.0)));
        assert_eq!(InputSlot::map(i::TRIM, -3.0), Some((ip::TRIM, -3.0)));
        assert_eq!(DynSlot::map(d::RATIO, 4.0), Some((dp::RATIO, 6.0)));
        assert_eq!(RATIOS[6], 4.0);
        assert_eq!(
            DynSlot::map(d::FILTER_FREQ, 100.0),
            Some((dp::FILTER_F, 100.0))
        );
        assert_eq!(EqSlot::map(e::ON), Some(ep::ON));
        assert_eq!(
            EqSlot::map(e::band(3, e::GAIN)),
            Some(ep::band(3, ep::GAIN))
        );
        assert_eq!(EqSlot::map(e::band(5, e::Q)), Some(ep::band(5, ep::Q)));
        assert_eq!(EqSlot::map(e::band(6, 0)), None);
        assert_eq!(EqSlot::map(3), None);
    }
}
