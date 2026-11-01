//! X32 parameter model: node tree schema, typed values and float<->value tapers, `.scn` and
//! preset load/save, shows/scenes/snippets.
//!
//! Stub (X001); filled in by the model tasks.

/// Scene file extension used by the X32 (`.scn`).
pub const SCENE_EXT: &str = "scn";

#[cfg(test)]
mod tests {
    #[test]
    fn scene_ext() {
        assert_eq!(super::SCENE_EXT, "scn");
    }
}
