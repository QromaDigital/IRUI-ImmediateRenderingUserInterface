//! `[package.metadata.irui-bundle]`, read from `cargo metadata` output.

use irui_autoupdate::Channel;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct BundleConfig {
    pub identifier: String,
    #[serde(default)]
    pub product_name: Option<String>,
    #[serde(default)]
    pub icons: Vec<String>,
    /// Extra resource files or directories copied into the bundle (`D37`).
    #[serde(default)]
    pub resources: Vec<String>,
    /// Sidecar binaries bundled alongside the main executable (`D37`).
    #[serde(default)]
    pub external_binaries: Vec<String>,
    /// Package format names (`nsis`, `wix`, `deb`, `rpm`, `appimage`, `app`, `dmg`, `archive`).
    #[serde(default)]
    pub formats: Vec<String>,
    pub update: Option<UpdateConfig>,
    #[serde(default)]
    pub windows: WindowsConfig,
    #[serde(default)]
    pub macos: MacOsConfig,
    #[serde(default)]
    pub linux: LinuxConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct UpdateConfig {
    /// Minisign public key (base64 line).
    pub pubkey: String,
    /// Feed URL template with `{channel}` and `{target}`.
    pub endpoint: String,
    /// First entry is the default channel.
    pub channels: Vec<Channel>,
    /// Sparkle `SUPublicEDKey` for macOS appcasts.
    #[serde(default)]
    pub sparkle_pubkey: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallerMode {
    #[default]
    PerUser,
    PerMachine,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct WindowsConfig {
    #[serde(default)]
    pub installer_mode: InstallerMode,
    /// `env:NAME` only.
    pub certificate_thumbprint: Option<SecretRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct MacOsConfig {
    /// `env:NAME` only.
    pub signing_identity: Option<SecretRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct LinuxConfig {
    /// Libraries left out of the AppImage, passed to cargo-packager's `excludedLibs`.
    #[serde(default)]
    pub appimage_exclude_libs: Vec<String>,
}

/// Environment variable reference (`env:NAME`) so signing secrets can never be
/// committed literally to `Cargo.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRef(pub String);

impl SecretRef {
    pub fn resolve(&self) -> Result<String, MetadataError> {
        std::env::var(&self.0).map_err(|_| MetadataError::MissingEnv(self.0.clone()))
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        match raw.strip_prefix("env:") {
            Some(name) if !name.is_empty() => Ok(SecretRef(name.to_owned())),
            _ => Err(serde::de::Error::custom(
                "signing settings must be written as \"env:VARIABLE_NAME\"; never put the value in Cargo.toml",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub name: String,
    pub version: semver::Version,
    pub license: Option<String>,
    pub description: Option<String>,
    pub manifest_path: String,
    pub config: BundleConfig,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MetadataError {
    #[error("could not read `cargo metadata` output: {0}")]
    CargoMetadata(String),
    #[error("no package{0} has a [package.metadata.irui-bundle] table; add one (see docs/AUTOUPDATE.md)")]
    NotFound(String),
    #[error(
        "more than one package has [package.metadata.irui-bundle]: {0}; pick one with --package"
    )]
    Ambiguous(String),
    #[error("[package.metadata.irui-bundle] in {package} is invalid: {message}")]
    Invalid { package: String, message: String },
    #[error("environment variable {0} is not set")]
    MissingEnv(String),
}

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
}

#[derive(Deserialize)]
struct CargoPackage {
    name: String,
    version: semver::Version,
    manifest_path: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    metadata: Option<serde_json::Value>,
}

/// Finds the package to bundle in `cargo metadata --format-version 1 --no-deps` output.
pub fn select_package(
    metadata_json: &str,
    wanted: Option<&str>,
) -> Result<PackageInfo, MetadataError> {
    let meta: CargoMetadata = serde_json::from_str(metadata_json)
        .map_err(|e| MetadataError::CargoMetadata(e.to_string()))?;
    let mut found = Vec::new();
    for p in meta.packages {
        if wanted.is_some_and(|w| w != p.name) {
            continue;
        }
        let Some(table) = p.metadata.as_ref().and_then(|m| m.get("irui-bundle")) else {
            continue;
        };
        let config = BundleConfig::deserialize(table).map_err(|e| MetadataError::Invalid {
            package: p.name.clone(),
            message: e.to_string(),
        })?;
        if config
            .update
            .as_ref()
            .is_some_and(|u| u.channels.is_empty())
        {
            return Err(MetadataError::Invalid {
                package: p.name.clone(),
                message: "update.channels must list at least one channel".into(),
            });
        }
        found.push(PackageInfo {
            name: p.name,
            version: p.version,
            license: p.license,
            description: p.description,
            manifest_path: p.manifest_path,
            config,
        });
    }
    match found.len() {
        0 => Err(MetadataError::NotFound(
            wanted.map(|w| format!(" named {w}")).unwrap_or_default(),
        )),
        1 => Ok(found.remove(0)),
        _ => Err(MetadataError::Ambiguous(
            found
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        )),
    }
}

// Only inspect the authority; braces in the path are placeholders replaced later.
fn valid_https_authority(authority: &str) -> bool {
    let valid_port = |port: &str| {
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
    };
    if let Some(literal) = authority.strip_prefix('[') {
        return literal.split_once(']').is_some_and(|(host, suffix)| {
            host.parse::<std::net::Ipv6Addr>().is_ok()
                && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port))
        });
    }
    let host = match authority.split_once(':') {
        Some((host, port)) if valid_port(port) => host,
        Some(_) => return false,
        None => authority,
    };
    host.strip_suffix('.')
        .unwrap_or(host)
        .split('.')
        .all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

impl BundleConfig {
    /// Validate bundle metadata beyond schema parsing (identifier format,
    /// update endpoint placeholders, and format-specific prerequisites).
    pub fn validate(&self) -> Result<(), String> {
        let id = &self.identifier;
        if id.is_empty()
            || id.starts_with('.')
            || id.ends_with('.')
            || id.contains("..")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(
                "identifier must be non-empty and contain only ASCII letters, digits, '.', '-', or '_'"
                    .into(),
            );
        }
        if let Some(u) = &self.update {
            let Some(after_scheme) = u.endpoint.strip_prefix("https://") else {
                return Err("update.endpoint must use https://".into());
            };
            let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
            if !valid_https_authority(authority)
                || u.endpoint.bytes().any(|b| b <= 0x20 || b == 0x7f)
            {
                return Err("update.endpoint must have a valid https:// host without whitespace or control characters".into());
            }
            if !u.endpoint.contains("{channel}") || !u.endpoint.contains("{target}") {
                return Err(
                    "update.endpoint must contain both {channel} and {target} placeholders".into(),
                );
            }
            if u.pubkey.trim().is_empty() {
                return Err("update.pubkey must not be empty".into());
            }
            if u.channels.is_empty() {
                return Err("update.channels must list at least one channel".into());
            }
        }
        check_formats(self, &self.formats)
    }
}

/// Pre-flight checks that catch configuration mistakes before running a release build.
pub fn check_formats(config: &BundleConfig, formats: &[String]) -> Result<(), String> {
    if !config.resources.is_empty() || !config.external_binaries.is_empty() {
        if let Some(format) = formats
            .iter()
            .find(|f| matches!(f.as_str(), "rpm" | "archive"))
        {
            return Err(format!(
                "the {format} format does not support resources or external-binaries"
            ));
        }
    }
    if config.icons.is_empty() && formats.iter().any(|f| f == "appimage") {
        return Err(
            "the appimage format needs a square PNG icon: add icons = [\"icons/icon.png\"] (512x512) to [package.metadata.irui-bundle]"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cargo_meta(table: serde_json::Value) -> String {
        serde_json::json!({ "packages": [
            { "name": "lib-only", "version": "0.1.0", "manifest_path": "/w/lib/Cargo.toml", "metadata": null },
            { "name": "demo", "version": "1.2.3", "manifest_path": "/w/demo/Cargo.toml",
              "metadata": { "irui-bundle": table } }
        ]})
        .to_string()
    }

    #[test]
    fn authority_requires_a_host_and_a_valid_port() {
        for valid in ["localhost", "example.com:443", "[::1]:8443"] {
            assert!(valid_https_authority(valid), "{valid}");
        }
        for invalid in [
            ":",
            ":443",
            "host:",
            "host:65536",
            "[::not-an-ip]",
            "user@host",
        ] {
            assert!(!valid_https_authority(invalid), "{invalid}");
        }
    }

    #[test]
    fn parses_table_and_rejects_literal_secrets_and_typos() {
        let meta = cargo_meta(serde_json::json!({
            "identifier": "com.example.demo",
            "formats": ["nsis"],
            "update": { "pubkey": "RWQ", "endpoint": "https://x/{channel}/{target}.json", "channels": ["stable", "beta"] },
            "windows": { "installer-mode": "per-machine", "certificate-thumbprint": "env:THUMB" }
        }));
        let pkg = select_package(&meta, None).unwrap();
        assert_eq!(pkg.config.windows.installer_mode, InstallerMode::PerMachine);
        assert_eq!(
            pkg.config.windows.certificate_thumbprint,
            Some(SecretRef("THUMB".into()))
        );

        let bad_secret = cargo_meta(serde_json::json!({
            "identifier": "x", "macos": { "signing-identity": "literal-cert" }
        }));
        assert!(matches!(
            select_package(&bad_secret, None),
            Err(MetadataError::Invalid { .. })
        ));

        let typo = cargo_meta(serde_json::json!({ "identifier": "x", "identifer": "typo" }));
        assert!(matches!(
            select_package(&typo, None),
            Err(MetadataError::Invalid { .. })
        ));
    }

    #[test]
    fn validate_catches_bad_identifier_and_endpoint() {
        let good = cargo_meta(serde_json::json!({
            "identifier": "com.example.app",
            "formats": ["nsis"],
            "update": {
                "pubkey": "RWQ",
                "endpoint": "https://updates.example/{channel}/{target}.json",
                "channels": ["stable"]
            }
        }));
        assert!(select_package(&good, None)
            .unwrap()
            .config
            .validate()
            .is_ok());

        for identifier in ["has space", " com.example.app", "com.example.app "] {
            let bad_id = cargo_meta(serde_json::json!({ "identifier": identifier }));
            assert!(select_package(&bad_id, None)
                .unwrap()
                .config
                .validate()
                .is_err());
        }

        let bad_http = cargo_meta(serde_json::json!({
            "identifier": "com.example.app",
            "update": {
                "pubkey": "RWQ",
                "endpoint": "http://insecure.example/{channel}/{target}.json",
                "channels": ["stable"]
            }
        }));
        assert!(select_package(&bad_http, None)
            .unwrap()
            .config
            .validate()
            .is_err());

        let missing_ph = cargo_meta(serde_json::json!({
            "identifier": "com.example.app",
            "update": {
                "pubkey": "RWQ",
                "endpoint": "https://updates.example/latest.json",
                "channels": ["stable"]
            }
        }));
        assert!(select_package(&missing_ph, None)
            .unwrap()
            .config
            .validate()
            .is_err());
    }
}
