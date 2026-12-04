//! Host output bridge: plays simulator outputs on a real CoreAudio device (any audio interface or the built-in speakers),
//! absorbing the clock drift between the virtual "X32 Simulator" device and the hardware.
//!
//! Forked from wing-simulator wing-hostio @ 957b406; X022 replaced the Wing tap set with the
//! X32 outputs and added [`router`](mod@router).
//!
//! ```text
//!  engine thread (virtual-device clock)          HAL IO thread (hardware clock)
//!  HostRouter::push_block (one producer per device)
//!  BridgeProducer::push_with(block) --SPSC ring--> BridgeConsumer::render(n frames)
//!                                                   ├─ fill estimate (burst stamps, sawtooth removed)
//!                                                   ├─ drift estimate + bounded phase correction
//!                                                   └─ polyphase sinc resampler -> device buffers
//! ```
//!
//! * [`ring`]: lock-free SPSC planar ring (wait-free both sides).
//! * [`resampler`]: variable-ratio polyphase windowed-sinc resampler, RT-safe.
//! * [`control`]: drift controller (ring fill -> ratio): frequency-locked drift estimate plus a
//!   bounded, deadbanded phase correction; clamped and slew-limited.
//! * [`bridge`](mod@bridge): ring + resampler + controller + lock-free [`BridgeStats`]; portable and
//!   tested with simulated drifting clocks (`tests/drift.rs`).
//! * [`config`]: route mapping from X32 output taps (`card/31-32 -> "default" 1/2`, `local/n`,
//!   `aux/n`, `aes50a/n`, `aes50b/n`, `p16/n`, `cr`, `phones`) to device channels, TOML parsing.
//! * [`router`](mod@router): tap -> engine port resolution and the RT-side feeding of every bridge, with
//!   lock-free, allocation-free (RT side) hot reconfiguration.
//! * [`mod@reference`] (X056): a reference track held in memory, looped, crossfaded in place of the
//!   monitor on the `cr` / `phones` lanes only (RT side inside [`HostRouter::push_block`]).
//! * `coreaudio` (macOS only): device enumeration and `coreaudio::HostOutput`, a HAL IO-proc
//!   client with automatic reconnect and sample-rate / buffer-size change handling.
//!
//! CoreAudio access is hand-written FFI against the HAL C API (`AudioDeviceCreateIOProcID`
//! etc.) rather than coreaudio-rs/coreaudio-sys (bindgen + libclang at build time) or AUHAL:
//! the IO proc is the lowest-latency path, gives direct multi-stream buffer access for
//! arbitrary channel mapping, and the device's IO thread is already in its `os_workgroup`.
//!
//! Examples: `cargo run -p x32-hostio --example list_devices`,
//! `cargo run -p x32-hostio --example tone_to_device -- "My Interface" 1 2`.

pub mod bridge;
pub mod config;
pub mod control;
#[cfg(target_os = "macos")]
pub mod coreaudio;
pub mod reference;
pub mod resampler;
pub mod ring;
pub mod router;

pub use bridge::{
    bridge, BridgeConfig, BridgeConsumer, BridgeProducer, BridgeState, BridgeStats, StatsSnapshot,
};
pub use config::{
    ConfigError, DevicePlan, HostIoConfig, Route, Tap, TapChannel, ALL_TAPS, DEFAULT_OUTPUT,
    EXAMPLE_TOML,
};
pub use control::DriftConfig;
pub use reference::{Clip, ReferenceControl, ReferenceDeck, ReferencePlayer};
pub use resampler::{Resampler, ResamplerConfig};
pub use router::{resolve, router, Feed, FeedSet, HostRouter, RouterControl};

/// Host time in nanoseconds: the clock CoreAudio timestamps use (`mach_absolute_time`) on
/// macOS, a process-local monotonic clock elsewhere. Producers stamp pushes with it.
pub fn host_time_ns() -> u64 {
    #[cfg(target_os = "macos")]
    {
        coreaudio::host_time_ns()
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::sync::OnceLock;
        use std::time::Instant;
        static T0: OnceLock<Instant> = OnceLock::new();
        T0.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
    }
}
