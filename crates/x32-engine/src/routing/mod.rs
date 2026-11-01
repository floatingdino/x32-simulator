//! X32 I/O routing (X023): input blocks, user patch, channel sources, output patch and output
//! routing blocks, resolved off the RT thread and handed to two RT nodes with [`crate::swap`].
//! Design and the `fixtures/Rivers.scn` reference table: `docs/research/routing.md`.
//!
//! ```text
//!  externals (raw inputs)                  model (/config/routing, /config/userrout,
//!  card in 1-32 (DAW) | local in 1-32 |     /ch|auxin/NN/config source, /outputs/*,
//!  AES50-A/B 1-48 | aux jacks 1-6 |         mutes)  --RoutingControl (control thread)-->
//!  USB L/R | talkback int/ext |             RoutingTable --TableSender/TableReader-->
//!  FX 1L..4R returns, bus 1-16 POST (previous block)
//!        |
//!  L0  InputRouter: ch 1-32, aux in 1-8 strip inputs (IN or PLAY blocks + user-in + source)
//!  ...  strips, busses, main, matrices, FX (topology)
//!  L5  OutputRouter: card out 1-32, local out 1-16, aux out 1-6, P16 1-16, AES50-A/B 1-48,
//!      AES/EBU 1-2, USB recorder 1-2  <-  output blocks / user-out / /outputs src + tap (+M)
//! ```
//!
//! * [`addr`]: the console's routing enums decoded into signals ([`addr::Phys`] raw inputs,
//!   [`addr::OutSlot`] output-patch signals).
//! * [`table`]: [`RoutingConfig`] (raw model values) and [`RoutingTable::resolve`].
//! * [`model`]: [`RoutingControl`] reads the config from the `x32-model` store and publishes.
//! * [`nodes`]: [`InputRouter`] and [`OutputRouter`].
//! * [`soundcheck`]: virtual soundcheck (card in *N* plays into the strip whose source was
//!   recorded on card out *N*), applied by [`RoutingControl::set_soundcheck`].
//!
//! Local, AES50 and talkback inputs carry silence unless a caller fills their externals
//! ([`crate::Console::input_mut`], the test-signal hook). A mix bus used as a channel source
//! (`/ch/xx/config/source` Bus 01-16) is read one block late, like FX returns: the console
//! copies bus POST into the bus-feedback externals after every cycle. `+M` output taps follow
//! the strip's effective mute (mix/on, mute groups, DCA mute) as of the last refresh: the gain
//! is part of the table and ramps over one block when it changes.

pub mod addr;
pub mod model;
pub mod nodes;
pub mod soundcheck;
pub mod table;

pub use model::RoutingControl;
pub use nodes::{InputRouter, OutputRouter};
pub use table::{Route, RoutingConfig, RoutingTable, ROUTED_INPUTS};

use crate::swap::{TableReader, TableSender};

/// Control-side publisher of routing tables.
pub type RoutingSender = TableSender<RoutingTable>;
/// RT-side routing table reader (one per router node).
pub type RoutingReader = TableReader<RoutingTable>;
