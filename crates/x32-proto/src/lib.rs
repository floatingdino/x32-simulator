//! X32 control protocol: the OSC codec and the UDP 10023 server X32-Edit 4.4.1 talks to
//! (X012; spec docs/research/protocol.md, X002).
//!
//! - [`osc`]: OSC 1.0 message codec (`i f s b`), forked from wing-simulator wing-proto
//!   `osc/codec.rs` @ 957b406.
//! - [`service`]: the protocol, socket-free: discovery (`/xinfo /info /status`, fw 4.06), get/set
//!   of any parameter or node through the `x32-model` store, `/node` and `/` text lines,
//!   `/showdump`, `/xremote` clients with change pushes, `/subscribe /formatsubscribe
//!   /batchsubscribe /meters /renew /unsubscribe`, library command stubs ([`Library`], X015).
//! - [`meters`]: `/meters/0..16` blob layouts ([`meters::encode`] of a [`meters::MeterFrame`])
//!   and the [`MeterSource`]s: [`BankMeters`] (the engine's lock-free level bank),
//!   [`SyntheticMeters`] (moving test values), [`ZeroMeters`] (X013).
//! - [`server`]: the UDP socket and its receive and tick threads.
//!
//! Store changes reach the network through a lock-free coalescing [`service::ChangeFeed`]: the
//! store hook never blocks or allocates, whoever the setter is.

pub mod meters;
pub mod osc;
pub mod server;
pub mod service;

pub use meters::{
    BankMeters, FrameSource, MeterFrame, MeterSource, SyntheticMeters, ZeroMeters, METER_WORDS,
};
pub use osc::{Arg, DecodeError, Message};
pub use server::{detect_ip, Attachment, Server, ServerConfig, ServerHandle};
pub use service::{
    ChangeFeed, Identity, Library, Packet, Service, ServiceConfig, DEFAULT_LIFETIME, FIRMWARE,
    MODEL,
};

/// UDP port of the X32 OSC control server.
pub const X32_OSC_PORT: u16 = 10023;

#[cfg(test)]
mod tests {
    #[test]
    fn osc_port() {
        assert_eq!(super::X32_OSC_PORT, 10023);
    }
}
