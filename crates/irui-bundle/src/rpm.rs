//! Pure-Rust `.rpm` packaging (supported on Windows, macOS, and Linux hosts).

use std::path::{Path, PathBuf};

use crate::metadata::PackageInfo;

#[derive(Debug, thiserror::Error)]
pub enum RpmError {
    #[error("could not build the .rpm: {0}")]
    Build(String),
    #[error("could not write {path}: {message}")]
    Write { path: PathBuf, message: String },
}

fn build_err(e: impl std::fmt::Display) -> RpmError {
    RpmError::Build(e.to_string())
}

pub fn rpm_arch(rust_arch: &str) -> &str {
    match rust_arch {
        "x86" => "i686",
        "arm" => "armv7hl",
        other => other,
    }
}

fn desktop_entry(pkg: &PackageInfo) -> String {
    let name = pkg.config.product_name.as_deref().unwrap_or(&pkg.name);
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/{bin}\nIcon={bin}\nCategories=Utility;\nTerminal=false\n",
        bin = pkg.name
    )
}

pub fn build_rpm(
    pkg: &PackageInfo,
    binary: &Path,
    manifest_dir: &Path,
    out_dir: &Path,
    rust_arch: &str,
) -> Result<PathBuf, RpmError> {
    let arch = rpm_arch(rust_arch);
    let summary = pkg.description.clone().unwrap_or_else(|| pkg.name.clone());
    let license = pkg
        .license
        .clone()
        .unwrap_or_else(|| "LicenseRef-Proprietary".into());
    let mut builder = rpm::PackageBuilder::new(
        &pkg.name,
        &pkg.version.to_string(),
        &license,
        arch,
        &summary,
    );
    builder
        .release("1")
        .using_config(rpm::BuildConfig::v4().compression(rpm::CompressionType::Gzip))
        .with_file(
            binary,
            rpm::FileOptions::new(format!("/usr/bin/{}", pkg.name)).permissions(0o755),
        )
        .map_err(build_err)?
        .with_file_contents(
            desktop_entry(pkg),
            rpm::FileOptions::new(format!(
                "/usr/share/applications/{}.desktop",
                pkg.config.identifier
            )),
        )
        .map_err(build_err)?;
    if let Some(icon) = pkg.config.icons.first().filter(|i| i.ends_with(".png")) {
        builder
            .with_file(
                manifest_dir.join(icon),
                rpm::FileOptions::new(format!(
                    "/usr/share/icons/hicolor/512x512/apps/{}.png",
                    pkg.name
                )),
            )
            .map_err(build_err)?;
    }
    let package = builder.build().map_err(build_err)?;
    let path = out_dir.join(format!("{}-{}-1.{arch}.rpm", pkg.name, pkg.version));
    let write_err = |e: std::io::Error| RpmError::Write {
        path: path.clone(),
        message: e.to_string(),
    };
    std::fs::create_dir_all(out_dir).map_err(write_err)?;
    let mut file = std::fs::File::create(&path).map_err(write_err)?;
    package.write(&mut file).map_err(build_err)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::select_package;

    #[test]
    fn builds_valid_rpm_package() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("demo");
        std::fs::write(&binary, b"\x7fELF fake binary").unwrap();
        let meta = serde_json::json!({ "packages": [{
            "name": "demo", "version": "1.2.3", "manifest_path": "/w/Cargo.toml",
            "license": "MIT OR Apache-2.0", "description": "IRUI Demo",
            "metadata": { "irui-bundle": { "identifier": "dev.example.demo", "product-name": "Demo" } }
        }]})
        .to_string();
        let pkg = select_package(&meta, None).unwrap();
        let out = build_rpm(&pkg, &binary, dir.path(), &dir.path().join("out"), "x86_64").unwrap();
        let read = rpm::Package::open(&out).unwrap();
        assert_eq!(read.metadata.get_name().unwrap(), "demo");
        assert_eq!(read.metadata.get_version().unwrap(), "1.2.3");
    }
}
