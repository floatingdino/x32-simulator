//! X32 control protocol: OSC codec and the UDP 10023 server X32-Edit talks to (discovery `/xinfo`,
//! `/status`, `/xremote` subscriptions, `/meters`).
//!
//! Stub (X001); the codec is ported from wing-simulator wing-proto/osc in a later task.

/// UDP port of the X32 OSC control server.
pub const X32_OSC_PORT: u16 = 10023;

#[cfg(test)]
mod tests {
    #[test]
    fn osc_port() {
        assert_eq!(super::X32_OSC_PORT, 10023);
    }
}
