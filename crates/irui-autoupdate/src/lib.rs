//! Framework-independent, signature-verified auto-updates with channels, staged
//! rollouts, emergency revocation, freeze-attack expiry, binary delta patching,
//! resumable downloads, offline packages, multi-file bundles, and crash rollback.
//!
//! Every artifact is verified against a minisign (Ed25519) signature over its
//! exact bytes plus a signed trusted comment naming its version, channel, file
//! name, and optional expiry timestamp before anything is written to the
//! install location or executed.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod appcast;
pub mod atomic;
pub mod channel;
#[cfg(feature = "delta")]
pub mod delta;
pub mod install;
pub mod kept;
pub mod manifest;
pub mod policy;
pub mod recovery;
pub mod slots;
pub mod updater;
pub mod verify;

pub use install::{relaunch, relaunch_command, InstallError, InstallOrigin};
pub use manifest::{
    parse_release, parse_rfc3339_utc, ArchiveFileEntry, ArchiveManifest, Channel, DeltaPatch,
    Format, ManifestError, Release,
};
pub use semver::Version;
pub use slots::{Pending, SlotError, Slots, Startup, State};
pub use updater::{
    app_bundle_of, current_target, feed_url, CheckOutcome, DownloadProgress, Fetch, Installed,
    UpdateError, Updater, UpdaterConfig,
};
#[cfg(feature = "http")]
pub use updater::{HttpFetch, HttpFetchConfig};
pub use verify::{
    delta_trusted_comment, trusted_comment, verify_artifact, verify_artifact_with_any,
    verify_delta_with_any, verify_sha256, VerifyError,
};
