//! Raw-deflate (RFC 1951) compression of a session snapshot, for clients
//! that asked for it with `attach{accept:["deflate"]}`. The caller splits
//! the compressed bytes into `snapshot` / `snapshot_more` parts exactly as
//! it splits raw bytes; the client joins the parts and inflates the result.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::Compression;

/// Raw deflate of `raw` at the default level, or `None` when the compressed
/// form is not smaller than `raw`: the caller then sends the raw bytes and
/// no `enc` field.
pub(crate) fn deflate_snapshot(raw: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).ok()?;
    let packed = encoder.finish().ok()?;
    (packed.len() < raw.len()).then_some(packed)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::DeflateDecoder;

    use super::deflate_snapshot;

    fn inflate(packed: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        DeflateDecoder::new(packed)
            .read_to_end(&mut out)
            .expect("valid raw deflate stream");
        out
    }

    /// `count` lines of the same log-like text, as a terminal would show.
    fn repeated_lines(count: usize) -> Vec<u8> {
        (0..count)
            .map(|_| "INFO worker: heartbeat ok, queue=0 retries=0\r\n")
            .collect::<String>()
            .into_bytes()
    }

    /// Deterministic pseudo-random bytes (xorshift), which do not compress.
    fn noise(len: usize) -> Vec<u8> {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn repeated_lines_round_trip_and_shrink_below_a_quarter() {
        let raw = repeated_lines(1000);
        let packed = deflate_snapshot(&raw).expect("repetitive text compresses");
        assert_eq!(inflate(&packed), raw);
        assert!(
            packed.len() < raw.len() / 4,
            "packed {} not below a quarter of raw {}",
            packed.len(),
            raw.len()
        );
    }

    #[test]
    fn incompressible_bytes_are_not_deflated() {
        assert_eq!(deflate_snapshot(&noise(4096)), None);
    }

    #[test]
    fn empty_snapshot_is_sent_raw() {
        assert_eq!(deflate_snapshot(&[]), None);
    }
}
