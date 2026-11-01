//! Meter blobs (`/meters/N`, protocol.md section 7) and the [`MeterSource`] interface the meter
//! task (X013) fills. Until then [`ZeroMeters`] streams correctly sized all-zero blobs, which is
//! what Maillot's emulator does and what X32-Edit needs to stay happy.
//!
//! Blob layout: `<BE int32 size = 4 * (words + 1)> <LE int32 words> <words x 4 bytes LE>`; the
//! BE size is written by the OSC codec, this module builds the payload.

/// 32-bit words per `/meters/N` blob (protocol.md 7.3; `/meters/15` and `/16` carry packed LE
/// int16 pairs, the word count is still what goes in the header).
pub const METER_WORDS: [usize; 17] = [
    70, 96, 49, 22, 82, 27, 4, 16, 6, 32, 32, 5, 4, 48, 80, 50, 48,
];

/// Number of the meter's own int arguments in the `/meters ,s[i..]` form (`/meters/5` bank a/b,
/// `/meters/6` strip). `/batchsubscribe` always carries two.
pub fn meter_arg_count(n: usize) -> usize {
    match n {
        5 => 2,
        6 => 1,
        _ => 0,
    }
}

/// Meter number of `/meters/N` or `meters/N`.
pub fn parse_meter_path(path: &str) -> Option<usize> {
    let p = path.strip_prefix('/').unwrap_or(path);
    let n: usize = p.strip_prefix("meters/")?.parse().ok()?;
    (n < METER_WORDS.len()).then_some(n)
}

/// Supplier of meter values. Called on the server's subscription thread (never the audio
/// thread), once per due blob.
pub trait MeterSource: Send + Sync {
    /// Write the payload words of `/meters/<meter>` into `out` (`4 * METER_WORDS[meter]` bytes,
    /// zeroed, little-endian float32 or packed int16 per protocol.md 7.3). `args` are the
    /// request's own arguments (bank/strip), 0 when absent.
    fn fill(&self, meter: usize, args: [i32; 2], out: &mut [u8]);
}

/// All-zero meters (silence; gain reduction meters read "full reduction" until X013).
#[derive(Clone, Copy, Debug, Default)]
pub struct ZeroMeters;

impl MeterSource for ZeroMeters {
    fn fill(&self, _meter: usize, _args: [i32; 2], _out: &mut [u8]) {}
}

/// Build the blob payload of `/meters/<meter>` (LE word count + values).
pub fn meter_blob(src: &dyn MeterSource, meter: usize, args: [i32; 2]) -> Vec<u8> {
    let words = METER_WORDS[meter];
    let mut b = vec![0u8; 4 * (words + 1)];
    b[..4].copy_from_slice(&(words as i32).to_le_bytes());
    src.fill(meter, args, &mut b[4..]);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_paths() {
        assert_eq!(parse_meter_path("/meters/16"), Some(16));
        assert_eq!(parse_meter_path("meters/0"), Some(0));
        assert_eq!(parse_meter_path("/meters/17"), None);
        assert_eq!(parse_meter_path("/meter/1"), None);
        let b = meter_blob(&ZeroMeters, 6, [16, 0]);
        assert_eq!(b.len(), 20);
        assert_eq!(&b[..4], &[4, 0, 0, 0]);
        assert_eq!(meter_blob(&ZeroMeters, 0, [0; 2]).len(), 4 + 4 * 70);
    }

    #[test]
    fn source_fills_payload() {
        struct One;
        impl MeterSource for One {
            fn fill(&self, m: usize, a: [i32; 2], out: &mut [u8]) {
                assert_eq!((m, a), (6, [3, 0]));
                out[..4].copy_from_slice(&1.0f32.to_le_bytes());
            }
        }
        let b = meter_blob(&One, 6, [3, 0]);
        assert_eq!(f32::from_le_bytes(b[4..8].try_into().unwrap()), 1.0);
    }
}
