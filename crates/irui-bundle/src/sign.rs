//! Minisign key generation, artifact & delta signing, and JSON feed generation.

use std::io::Cursor;

use irui_autoupdate::atomic::sha256_hex;
use irui_autoupdate::{delta_trusted_comment, trusted_comment, Channel, DeltaPatch, Format};
use minisign::{KeyAlgorithm, KeyPair, SecretKey, SecretKeyBox};
use semver::Version;

#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("could not generate signing key: {0}")]
    Keygen(String),
    #[error("could not decrypt secret key (wrong password or corrupt key file): {0}")]
    SecretKey(String),
    #[error("could not sign bytes: {0}")]
    Sign(String),
}

pub struct GeneratedKeys {
    pub secret_key_box: String,
    pub public_key: String,
}

pub fn keygen(password: String) -> Result<GeneratedKeys, SignError> {
    let kp = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(password))
        .map_err(|e| SignError::Keygen(e.to_string()))?;
    let secret_key_box = kp
        .sk
        .to_box(Some("irui-bundle secret key"))
        .map_err(|e| SignError::Keygen(e.to_string()))?
        .into_string();
    Ok(GeneratedKeys {
        secret_key_box,
        public_key: kp.pk.to_base64(),
    })
}

pub fn load_secret_key(secret_box: &str, password: String) -> Result<SecretKey, SignError> {
    let sk_box =
        SecretKeyBox::from_string(secret_box).map_err(|e| SignError::SecretKey(e.to_string()))?;
    sk_box
        .into_secret_key(Some(password))
        .map_err(|e| SignError::SecretKey(e.to_string()))
}

pub fn sign_artifact(
    key: &SecretKey,
    bytes: &[u8],
    version: &Version,
    channel: Channel,
    file_name: &str,
    expires_at: Option<&str>,
) -> Result<String, SignError> {
    let comment = trusted_comment(version, channel, file_name, expires_at);
    let sig = minisign::sign(
        None,
        key,
        Cursor::new(bytes),
        Some(&comment),
        Some("signed by irui-bundle"),
    )
    .map_err(|e| SignError::Sign(e.to_string()))?;
    Ok(sig.into_string())
}

pub fn sign_delta(
    key: &SecretKey,
    bytes: &[u8],
    from_version: &Version,
    to_version: &Version,
    channel: Channel,
    file_name: &str,
) -> Result<String, SignError> {
    let comment = delta_trusted_comment(from_version, to_version, channel, file_name);
    let sig = minisign::sign(
        None,
        key,
        Cursor::new(bytes),
        Some(&comment),
        Some("signed by irui-bundle"),
    )
    .map_err(|e| SignError::Sign(e.to_string()))?;
    Ok(sig.into_string())
}

pub struct FeedEntry<'a> {
    pub version: &'a Version,
    pub channel: Channel,
    pub format: Format,
    pub url: &'a str,
    pub signature: &'a str,
    pub artifact_bytes: &'a [u8],
    pub notes: Option<&'a str>,
    pub pub_date: Option<&'a str>,
    pub expires_at: Option<&'a str>,
    pub min_version: Option<&'a Version>,
    pub rollout_percent: Option<u8>,
    pub yanked: bool,
    pub revoked_versions: &'a [Version],
    pub deltas: &'a [DeltaPatch],
}

pub fn feed_json(entry: &FeedEntry<'_>) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert(
        "version".into(),
        serde_json::json!(entry.version.to_string()),
    );
    obj.insert("channel".into(), serde_json::json!(entry.channel));
    obj.insert("format".into(), serde_json::json!(entry.format));
    obj.insert("url".into(), serde_json::json!(entry.url));
    obj.insert("signature".into(), serde_json::json!(entry.signature));
    obj.insert(
        "sha256".into(),
        serde_json::json!(sha256_hex(entry.artifact_bytes)),
    );
    if let Some(notes) = entry.notes {
        obj.insert("notes".into(), serde_json::json!(notes));
    }
    if let Some(pub_date) = entry.pub_date {
        obj.insert("pub_date".into(), serde_json::json!(pub_date));
    }
    if let Some(expires_at) = entry.expires_at {
        obj.insert("expires_at".into(), serde_json::json!(expires_at));
    }
    if let Some(min_v) = entry.min_version {
        obj.insert("min_version".into(), serde_json::json!(min_v.to_string()));
    }
    if let Some(pct) = entry.rollout_percent {
        obj.insert("rollout_percent".into(), serde_json::json!(pct));
    }
    if entry.yanked {
        obj.insert("yanked".into(), serde_json::json!(true));
    }
    if !entry.revoked_versions.is_empty() {
        let vs: Vec<String> = entry
            .revoked_versions
            .iter()
            .map(ToString::to_string)
            .collect();
        obj.insert("revoked_versions".into(), serde_json::json!(vs));
    }
    if !entry.deltas.is_empty() {
        obj.insert("deltas".into(), serde_json::json!(entry.deltas));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(obj)).expect("JSON object serializes")
}
