//! Detached minisign (Ed25519) and SHA-256 verification of downloaded bytes. Pure.

use minisign_verify::{PublicKey, Signature};

use crate::atomic::sha256_hex;
use crate::manifest::{Channel, DeltaPatch, Release};

/// Returns the signed trusted comment binding version, channel, file name, and
/// optional expiry timestamp (`expires_at`).
///
/// Because minisign's global signature covers the trusted comment, a validly
/// signed build cannot be replayed as another version, channel, file name, or
/// with a forged expiry date.
pub fn trusted_comment(
    version: &semver::Version,
    channel: Channel,
    file_name: &str,
    expires_at: Option<&str>,
) -> String {
    match expires_at {
        Some(exp) => {
            format!(
                "irui-autoupdate v1 version={version} channel={channel} file={file_name} expires={exp}"
            )
        }
        None => format!("irui-autoupdate v1 version={version} channel={channel} file={file_name}"),
    }
}

/// Returns the signed trusted comment for a binary delta patch.
pub fn delta_trusted_comment(
    from_version: &semver::Version,
    to_version: &semver::Version,
    channel: Channel,
    file_name: &str,
) -> String {
    format!(
        "irui-autoupdate-delta v1 from={from_version} to={to_version} channel={channel} file={file_name}"
    )
}

/// Verification failures. Any failure prevents writing to the install location or executing.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerifyError {
    /// Compiled-in public key is invalid base64 / minisign format.
    #[error(
        "the public key built into this app is malformed; rebuild with a key from `irui-bundle keygen`"
    )]
    PublicKey,
    /// Detached signature text is malformed.
    #[error("the update's signature file is malformed")]
    SignatureFormat,
    /// Bytes were modified or signed by a different key.
    #[error(
        "the update was not signed by this app's key, or its bytes were changed after signing"
    )]
    BadSignature,
    /// Trusted comment did not match the advertised version/channel/file/expiry.
    #[error(
        "the update's signature is for {found:?}, not {expected:?}; refusing a replayed or mislabelled build"
    )]
    WrongTrustedComment {
        /// Expected trusted comment derived from the feed.
        expected: String,
        /// Actual signed trusted comment inside the minisign signature.
        found: String,
    },
    /// SHA-256 digest mismatch.
    #[error("SHA-256 mismatch: expected {expected}, got {found}")]
    Sha256Mismatch {
        /// Expected hex digest.
        expected: String,
        /// Actual hex digest computed from the bytes.
        found: String,
    },
    /// macOS appcast update attempted with no Sparkle public key configured.
    #[error(
        "this app has no Sparkle public key configured, so a macOS appcast update cannot be verified"
    )]
    NoSparkleKey,
    /// macOS `.app` bundle `Info.plist` version did not match the advertised version.
    #[error(
        "the update archive contains version {found:?}, not the advertised {expected}; refusing a mislabelled build"
    )]
    BundleVersion {
        /// Advertised release version.
        expected: String,
        /// Version read from `Info.plist`.
        found: Option<String>,
    },
    /// macOS archive did not contain exactly one `.app` bundle directory.
    #[error("the update archive does not contain exactly one .app bundle")]
    BundleLayout,
    /// Multi-file archive manifest missing, malformed, or path escaped root.
    #[error("invalid archive manifest: {0}")]
    ArchiveManifest(String),
}

/// Verifies `bytes` against an expected lowercase hex SHA-256 digest.
pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), VerifyError> {
    let found = sha256_hex(bytes);
    let expected = expected_hex.trim().to_ascii_lowercase();
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::Sha256Mismatch { expected, found })
    }
}

fn verify_with_comment(
    public_key: &str,
    signature_text: &str,
    expected_comment: &str,
    bytes: &[u8],
) -> Result<(), VerifyError> {
    let key = PublicKey::from_base64(public_key.trim()).map_err(|_| VerifyError::PublicKey)?;
    let signature = Signature::decode(signature_text).map_err(|_| VerifyError::SignatureFormat)?;
    // allow_legacy = false: reject legacy non-prehashed signatures.
    key.verify(bytes, &signature, false)
        .map_err(|_| VerifyError::BadSignature)?;
    if signature.trusted_comment() != expected_comment {
        return Err(VerifyError::WrongTrustedComment {
            expected: expected_comment.to_owned(),
            found: signature.trusted_comment().to_owned(),
        });
    }
    Ok(())
}

/// Verifies `bytes` against `release`'s minisign signature, signed trusted comment,
/// and optional SHA-256 digest.
pub fn verify_artifact(
    public_key: &str,
    release: &Release,
    bytes: &[u8],
) -> Result<(), VerifyError> {
    let expected = trusted_comment(
        &release.version,
        release.channel,
        release.file_name(),
        release.expires_at.as_deref(),
    );
    verify_with_comment(public_key, &release.signature, &expected, bytes)?;
    if let Some(sha) = &release.sha256 {
        verify_sha256(bytes, sha)?;
    }
    Ok(())
}

/// Verifies `bytes` against every trusted key in `public_keys` (supports key rotation).
pub fn verify_artifact_with_any(
    public_keys: &[String],
    release: &Release,
    bytes: &[u8],
) -> Result<(), VerifyError> {
    let mut error = VerifyError::PublicKey;
    for key in public_keys {
        match verify_artifact(key, release, bytes) {
            Ok(()) => return Ok(()),
            Err(
                e @ (VerifyError::WrongTrustedComment { .. } | VerifyError::Sha256Mismatch { .. }),
            ) => {
                return Err(e);
            }
            Err(e) if error == VerifyError::PublicKey => error = e,
            Err(_) => {}
        }
    }
    Err(error)
}

/// Verifies delta patch bytes against any trusted key in `public_keys`.
pub fn verify_delta_with_any(
    public_keys: &[String],
    release: &Release,
    delta: &DeltaPatch,
    bytes: &[u8],
) -> Result<(), VerifyError> {
    let expected = delta_trusted_comment(
        &delta.from_version,
        &release.version,
        release.channel,
        delta.file_name(),
    );
    let mut error = VerifyError::PublicKey;
    for key in public_keys {
        match verify_with_comment(key, &delta.signature, &expected, bytes) {
            Ok(()) => return Ok(()),
            Err(e @ VerifyError::WrongTrustedComment { .. }) => return Err(e),
            Err(e) if error == VerifyError::PublicKey => error = e,
            Err(_) => {}
        }
    }
    Err(error)
}
