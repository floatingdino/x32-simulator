//! The X32 mix (X036): fader / mute / pan laws, the 16 sends with their taps, bus and matrix
//! linking, LR + M/C in LR+M and LCR modes, matrix sends, and the shared effective mute.
//!
//! ```text
//! store (X32-Edit, scene) --mix fields--> ParamPipeline --MixLogic::set--> MixLogic (RT)
//!                                                         MixLogic::flush (once per cycle, dirty strips)
//!   strip nodes:  FADER (fader x DCA), MUTE (effective mute), PAN_L / PAN_R (pan / LCR / balance legs)
//!   bus nodes:    SEND + bus_send(strip, tap)   per input strip, 7 taps (IN/LC..POST, L, R)
//!   main / M-C:   SEND + main_send_* (LR assign), SEND + mc_send_* (mlevel x LCR centre)
//!   matrices:     SEND + mtx_send_{bus,main,mc}(tap)
//! routing (+M taps): RoutingControl::config -> mute::MuteState::muted (the same function)
//! ```
//!
//! | sender | into | gain on input | notes |
//! |---|---|---|---|
//! | ch / aux / fxrtn send `NN` | bus `NN` unlinked | tap `type` x `level` | `type` from the odd send of the pair; `GRP` = `POST` at unity |
//! | ch / aux / fxrtn send odd `NN` | linked bus pair `NN`/`NN+1` | tap `type` x `level` x pan law(`pan`, or the strip pan with `panFollow`) | even send ignored; `GRP` = post-pan `L` / `R` taps at unity |
//! | ch / aux / fxrtn, bus | main LR | `st` (post-pan L/R taps) | pan: [`law::PAN_LAW`]; LCR mode: [`law::lcr_gains`] |
//! | ch / aux / fxrtn, bus | M/C | `mono` x `mlevel` (x LCR centre leg) | `POST` |
//! | bus, M/C | matrix (pair) | as bus sends (5 taps) | linked matrix pair: odd send + pan |
//! | main LR | matrix (pair) | `L`/`R` tap x `level` | linked pair: balance; mono matrix: `(L + R) / 2` |
//!
//! * **Fader** = `mix/fader` x every assigned DCA fader ([`mute::MuteState::dca_gain`]); acts on
//!   `POST` (and the post-pan taps) only.
//! * **Effective mute** ([`mute`]) = `mix/on` OFF, an active mute group or a muted DCA: zeroes
//!   `POST`, the LR / M/C assigns and, [`law::SENDS_FOLLOW_MUTE`], every send of the strip; the
//!   routing's `+M` output taps use the same [`mute::MuteState::muted`].
//! * **Linked pairs**: the X32 stores each side of a linked channel / bus pair as its own strip
//!   with mirrored parameters (`x32_blocks::assembly::link::LinkMirror`) and opposite pans
//!   (odd -100, even +100), so the engine needs no "stereo strip": each side is a mono strip with
//!   its own pan. Only *sends into* a linked bus / matrix pair change (odd send's level + pan).
//!   For the pair's shared dynamics detection (X037) [`MixLogic::flush`] also mirrors every send
//!   gain into a bus / matrix to its partner as `param::PAIR_SEND + n` and emits the link flags
//!   as `param::LINK_PAIR` (`StripNode::with_partner_sum`).
//! * **Smoothing**: the composer emits target gains; the strip nodes and send sums ramp every
//!   changed gain linearly across the next block (no steps; `tests/recall.rs`).
//! * **Automix** ([`automix`], X03B): Dugan-style gain sharing of ch 1-8 in groups X / Y, applied
//!   by the channel strip node on its post-fader path.
//! * **Solo / monitor / talkback / oscillator** (X038): [`monitor`] ([`monitor::MonitorLogic`]
//!   runs inside [`MixLogic`] on `MixField::Mon` bindings; DCA solo uses the same
//!   [`MuteState`] DCA bits) and [`generator`] (oscillator + talkback injected into the send sums).
//! * `/config/mono/link` (X065): M/C follows main LR (fader like a DCA, mute) [`compose`].

pub mod automix;
pub mod compose;
pub mod generator;
pub mod law;
pub mod monitor;
pub mod mute;

pub use compose::{MixField, MixLogic, MixNodes};
pub use law::PanLaw;
pub use monitor::{MonField, MonitorLogic};
pub use mute::MuteState;

#[cfg(test)]
mod tests;
