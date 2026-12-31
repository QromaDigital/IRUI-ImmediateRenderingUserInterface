//! Translates `[package.metadata.irui-bundle]` into a `cargo-packager` JSON config.

use serde_json::{json, Value};

use crate::metadata::{InstallerMode, MetadataError, PackageInfo};

pub struct Paths {
    pub binaries_dir: String,
    pub out_dir: String,
}

pub fn packager_config(
    pkg: &PackageInfo,
    paths: &Paths,
    binary: &str,
    target: Option<&str>,
) -> Result<Value, MetadataError> {
    let c = &pkg.config;
    let mut binaries = vec![json!({ "path": binary, "main": true })];
    for sidecar in &c.external_binaries {
        binaries.push(json!({ "path": sidecar, "main": false }));
    }
    let mut config = json!({
        "name": pkg.name,
        "productName": c.product_name.clone().unwrap_or_else(|| pkg.name.clone()),
        "identifier": c.identifier,
        "version": pkg.version.to_string(),
        "binariesDir": paths.binaries_dir,
        "outDir": paths.out_dir,
        "binaries": binaries,
        "icons": c.icons,
        "nsis": { "installMode": match c.windows.installer_mode {
            InstallerMode::PerUser => "currentUser",
            InstallerMode::PerMachine => "perMachine",
        }},
        "appimage": { "excludedLibs": c.linux.appimage_exclude_libs },
    });
    if let Some(target) = target {
        config["targetTriple"] = json!(target);
    }
    if !c.resources.is_empty() {
        config["resources"] = json!(c.resources);
    }
    // `rpm` and `archive` are built by `irui-bundle` itself; cargo-packager rejects them.
    let formats: Vec<&String> = c
        .formats
        .iter()
        .filter(|f| *f != "rpm" && *f != "archive")
        .collect();
    if !formats.is_empty() {
        config["formats"] = json!(formats);
    }
    if let Some(thumbprint) = &c.windows.certificate_thumbprint {
        config["windows"] = json!({ "certificateThumbprint": thumbprint.resolve()? });
    }
    if let Some(identity) = &c.macos.signing_identity {
        config["macos"] = json!({ "signingIdentity": identity.resolve()? });
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::select_package;

    #[test]
    fn filters_out_rpm_and_archive_for_cargo_packager() {
        let meta = serde_json::json!({ "packages": [{
            "name": "demo", "version": "0.4.0", "manifest_path": "/w/Cargo.toml",
            "metadata": { "irui-bundle": {
                "identifier": "com.example.demo",
                "product-name": "Demo",
                "formats": ["nsis", "rpm", "archive", "wix"]
            }}
        }]})
        .to_string();
        let pkg = select_package(&meta, None).unwrap();
        let cfg = packager_config(
            &pkg,
            &Paths {
                binaries_dir: "t/release".into(),
                out_dir: "t/out".into(),
            },
            "gui",
            Some("aarch64-unknown-linux-gnu"),
        )
        .unwrap();
        assert_eq!(cfg["name"], "demo");
        assert_eq!(cfg["binaries"][0]["path"], "gui");
        assert_eq!(cfg["targetTriple"], "aarch64-unknown-linux-gnu");
        assert_eq!(cfg["formats"], json!(["nsis", "wix"]));
    }

    #[test]
    fn emits_resources_and_sidecar_binaries() {
        let meta = serde_json::json!({ "packages": [{
            "name": "demo", "version": "0.4.0", "manifest_path": "/w/Cargo.toml",
            "metadata": { "irui-bundle": {
                "identifier": "com.example.demo",
                "resources": ["assets/**", "LICENSE"],
                "external-binaries": ["demo-helper"]
            }}
        }]})
        .to_string();
        let pkg = select_package(&meta, None).unwrap();
        let cfg = packager_config(
            &pkg,
            &Paths {
                binaries_dir: "t/release".into(),
                out_dir: "t/out".into(),
            },
            &pkg.name,
            None,
        )
        .unwrap();
        assert_eq!(cfg["resources"], json!(["assets/**", "LICENSE"]));
        assert_eq!(
            cfg["binaries"],
            json!([
                { "path": "demo", "main": true },
                { "path": "demo-helper", "main": false }
            ])
        );
    }
}
