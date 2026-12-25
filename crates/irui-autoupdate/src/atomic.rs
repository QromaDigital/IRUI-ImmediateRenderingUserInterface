//! Crash-safe atomic file writes and SHA-256 helpers.
//!
//! Uses a sibling temp file, `sync_all()`, and atomic rename with Windows
//! sharing-violation retry backoff so power loss or antivirus scanners do not
//! corrupt update state files.

use std::io::Write;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Computes the lowercase hex-encoded SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Writes `bytes` to a sibling temp file, flushes it to disk (`sync_all`), and
/// atomically replaces `path`. On Windows, retries briefly if a scanner or
/// concurrent reader temporarily blocks replacement.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let temp = file.into_temp_path();

    #[cfg(windows)]
    let temp = {
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const RETRY_DELAYS_MS: [u64; 5] = [5, 10, 20, 40, 80];

        let mut temp = temp;
        for delay in RETRY_DELAYS_MS {
            match temp.persist(path) {
                Ok(_) => return Ok(()),
                Err(e)
                    if matches!(
                        e.error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    temp = e.path;
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                Err(e) => return Err(e.error),
            }
        }
        temp
    };

    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn write_atomic_replaces_existing_file_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("state.json");
        write_atomic(&target, b"{\"v\":1}").unwrap();
        write_atomic(&target, b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"v\":2}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
