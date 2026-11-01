//! `x32-sim`: the X32 Simulator daemon (RT engine, OSC control, host output bridge).
//!
//! Stub (X001): prints its version.

fn version_line() -> String {
    format!("x32-sim {}", env!("CARGO_PKG_VERSION"))
}

fn main() {
    println!("{}", version_line());
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_line_names_binary_and_version() {
        let v = super::version_line();
        assert!(v.starts_with("x32-sim "));
        assert!(v.ends_with(env!("CARGO_PKG_VERSION")));
    }
}
