//! Pure-Rust bsdiff + gzip binary delta creation and application (feature `delta`).
//!
//! Format: 8-byte magic `b"IRUIDLT1"`, 8-byte little-endian target byte length,
//! followed by a gzip-compressed `bsdiff` patch stream. The target length header
//! is checked against `max_output_bytes` before allocation so a malformed patch
//! cannot exhaust memory.

use std::io::{Cursor, Read, Write};

const MAGIC: &[u8; 8] = b"IRUIDLT1";

/// Errors produced during binary delta creation or patching.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DeltaError {
    /// Generating a delta patch failed.
    #[error("failed to create delta patch: {0}")]
    Create(String),
    /// Applying a delta patch failed.
    #[error("failed to apply delta patch: {0}")]
    Apply(String),
    /// Patch expanded past the configured safety cap.
    #[error("delta patch output exceeds maximum allowed size of {max_bytes} bytes")]
    OutputTooLarge {
        /// Configured byte limit.
        max_bytes: u64,
    },
}

/// Generates a compressed binary delta patch transforming `old_bytes` into `new_bytes`.
pub fn create_patch(old_bytes: &[u8], new_bytes: &[u8]) -> Result<Vec<u8>, DeltaError> {
    let mut raw_patch = Vec::new();
    bsdiff::diff(old_bytes, new_bytes, &mut raw_patch)
        .map_err(|e| DeltaError::Create(e.to_string()))?;

    let mut out = Vec::with_capacity(16 + raw_patch.len() / 2);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(new_bytes.len() as u64).to_le_bytes());

    let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::default());
    gz.write_all(&raw_patch)
        .map_err(|e| DeltaError::Create(e.to_string()))?;
    gz.finish().map_err(|e| DeltaError::Create(e.to_string()))
}

/// Applies `patch_bytes` to `old_bytes`, refusing outputs larger than `max_output_bytes`.
pub fn apply_patch(
    old_bytes: &[u8],
    patch_bytes: &[u8],
    max_output_bytes: u64,
) -> Result<Vec<u8>, DeltaError> {
    if patch_bytes.len() < 16 || &patch_bytes[..8] != MAGIC {
        return Err(DeltaError::Apply("invalid delta patch header".into()));
    }
    let expected = u64::from_le_bytes(patch_bytes[8..16].try_into().expect("8 bytes"));
    if expected > max_output_bytes {
        return Err(DeltaError::OutputTooLarge {
            max_bytes: max_output_bytes,
        });
    }
    let mut decompressed = Vec::new();
    let max_patch_stream = expected.saturating_mul(2).max(1024 * 1024);
    flate2::read::GzDecoder::new(&patch_bytes[16..])
        .take(max_patch_stream.saturating_add(1))
        .read_to_end(&mut decompressed)
        .map_err(|e| DeltaError::Apply(e.to_string()))?;
    if decompressed.len() as u64 > max_patch_stream {
        return Err(DeltaError::OutputTooLarge {
            max_bytes: max_output_bytes,
        });
    }

    check_output_len(&decompressed, expected)?;

    let mut target = Vec::with_capacity(expected as usize);
    bsdiff::patch(old_bytes, &mut Cursor::new(&decompressed), &mut target)
        .map_err(|e| DeltaError::Apply(e.to_string()))?;
    if target.len() as u64 != expected {
        return Err(DeltaError::Apply(format!(
            "patched size {} did not match header {}",
            target.len(),
            expected
        )));
    }
    Ok(target)
}

/// `bsdiff::patch` appends every control record's bytes to the output without
/// any limit of its own, so add the records up before running it. The stream is
/// a run of `[mix u64][copy u64][seek i64]` followed by `mix + copy` bytes.
fn check_output_len(stream: &[u8], expected: u64) -> Result<(), DeltaError> {
    let mut rest = stream;
    let mut output = 0u64;
    while rest.len() >= 24 {
        let word = |at: usize| u64::from_le_bytes(rest[at..at + 8].try_into().expect("8 bytes"));
        let data = word(0).saturating_add(word(8));
        output = output.saturating_add(data);
        if output > expected {
            return Err(DeltaError::Apply(format!(
                "patch writes more than the {expected} bytes its header declares"
            )));
        }
        // A truncated record is reported by `bsdiff::patch` itself.
        let Some(next) = usize::try_from(data)
            .ok()
            .and_then(|d| d.checked_add(24))
            .filter(|&n| n <= rest.len())
        else {
            break;
        };
        rest = &rest[next..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_round_trips_and_shrinks_similar_binaries() {
        let mut old = vec![0x42u8; 64 * 1024];
        for (i, b) in old.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31) & 0xff) as u8;
        }
        let mut new = old.clone();
        new[1024..1040].copy_from_slice(b"IRUI v1.1.0-new!");
        let patch = create_patch(&old, &new).unwrap();
        assert!(
            patch.len() < new.len() / 4,
            "patch should be much smaller: {}",
            patch.len()
        );
        let rebuilt = apply_patch(&old, &patch, 128 * 1024).unwrap();
        assert_eq!(rebuilt, new);
    }

    #[test]
    fn rejects_patch_writing_past_its_declared_size() {
        // Header says 16 bytes; the records inside write 1024.
        let mut patch = create_patch(&[0u8; 8], &[7u8; 1024]).unwrap();
        patch[8..16].copy_from_slice(&16u64.to_le_bytes());
        let err = apply_patch(&[0u8; 8], &patch, 4096).unwrap_err();
        assert!(err.to_string().contains("declares"), "{err}");
    }

    #[test]
    fn rejects_patch_exceeding_size_cap() {
        let old = vec![1u8; 1024];
        let new = vec![2u8; 2048];
        let patch = create_patch(&old, &new).unwrap();
        assert!(matches!(
            apply_patch(&old, &patch, 512),
            Err(DeltaError::OutputTooLarge { max_bytes: 512 })
        ));
    }
}
