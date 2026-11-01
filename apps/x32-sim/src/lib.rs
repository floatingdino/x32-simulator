//! `x32_sim` library: the parts of the daemon other programs reuse, so they run exactly the
//! live engine's processing (X050).
//!
//! * [`console_host`]: the daemon's single parameter store driving every audio session's
//!   console, live routing and virtual soundcheck (X025).
//! * [`session`]: how a session's console is built, attached, warmed up and serviced
//!   ([`session::build_console`], [`session::WARM_UP_CYCLES`], [`session::service`]) and
//!   [`session::standalone`], the daemon's console without the OSC server (used by
//!   `x32-render`, the offline renderer).
//! * [`workgroup`]: the daemon's audio work interval (`AudioWorkIntervalCreate`), shared with the
//!   perf suite (`x32-render`'s `perf`, X060) so paced measurements run like the live RT thread.
//! * [`taps`], [`wav`]: output tap syntax and WAV I/O shared by `x32-render` and the recorder
//!   (moved here from `apps/x32-render` by X051).
//! * [`record`]: record / bounce any outputs to WAV while the daemon runs, and the X32 USB
//!   recorder emulation (`/-stat/tape`, `/-stat/urec`) (X051).
//!
//! The daemon binary (`src/main.rs`) uses these modules; everything else (OSC, show library,
//! control socket, host outputs, MIDI) stays in the binary.

pub mod console_host;
pub mod record;
pub mod session;
pub mod taps;
pub mod wav;
pub mod workgroup;
