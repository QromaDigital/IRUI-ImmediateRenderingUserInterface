//! Multi-file `.tar.gz` update archive builder (`Format::Archive`).
//!
//! Packages an application directory (executable, shaders, assets, DLLs) together
//! with `irui-archive-manifest.json` recording every file's SHA-256 digest.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use irui_autoupdate::atomic::sha256_hex;
use irui_autoupdate::{ArchiveFileEntry, ArchiveManifest};
use semver::Version;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("IO error on {path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("invalid archive input: {0}")]
    Invalid(String),
}

fn io_err(path: &Path, e: std::io::Error) -> ArchiveError {
    ArchiveError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

fn collect_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), ArchiveError> {
    let mut entries: Vec<_> = fs::read_dir(cur)
        .map_err(|e| io_err(cur, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io_err(cur, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| ArchiveError::Invalid(e.to_string()))?;
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str == "irui-archive-manifest.json" {
                continue;
            }
            out.push((rel_str, path));
        }
    }
    Ok(())
}

/// Packs `source_dir` into a `.tar.gz` archive at `out_path` with an embedded
/// `irui-archive-manifest.json` verified by `irui-autoupdate`.
pub fn build_archive(
    source_dir: &Path,
    entrypoint: &str,
    version: &Version,
    out_path: &Path,
) -> Result<ArchiveManifest, ArchiveError> {
    if !source_dir.is_dir() {
        return Err(ArchiveError::Invalid(format!(
            "{} is not a directory",
            source_dir.display()
        )));
    }
    let normalized_entry = entrypoint.replace('\\', "/");
    let mut collected = Vec::new();
    collect_files(source_dir, source_dir, &mut collected)?;
    if !collected.iter().any(|(rel, _)| rel == &normalized_entry) {
        return Err(ArchiveError::Invalid(format!(
            "entrypoint {normalized_entry:?} not found inside {}",
            source_dir.display()
        )));
    }

    let mut manifest_files = Vec::with_capacity(collected.len());
    let mut payloads = Vec::with_capacity(collected.len());
    for (rel, full) in collected {
        let bytes = fs::read(&full).map_err(|e| io_err(&full, e))?;
        manifest_files.push(ArchiveFileEntry {
            path: rel.clone(),
            sha256: sha256_hex(&bytes),
        });
        payloads.push((rel, bytes));
    }

    let manifest = ArchiveManifest {
        version: version.clone(),
        entrypoint: normalized_entry.clone(),
        files: manifest_files,
    };
    let manifest_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|e| ArchiveError::Invalid(e.to_string()))?;

    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let out_file = fs::File::create(out_path).map_err(|e| io_err(out_path, e))?;
    let gz = flate2::write::GzEncoder::new(out_file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);

    let mut append = |path: &str, data: &[u8], mode: u32| -> Result<(), ArchiveError> {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        tar.append_data(&mut header, path, Cursor::new(data))
            .map_err(|e| io_err(out_path, e))
    };

    append("irui-archive-manifest.json", &manifest_bytes, 0o644)?;
    for (rel, bytes) in payloads {
        let mode = if rel == normalized_entry {
            0o755
        } else {
            0o644
        };
        append(&rel, &bytes, mode)?;
    }
    let gz = tar.into_inner().map_err(|e| io_err(out_path, e))?;
    gz.finish().map_err(|e| io_err(out_path, e))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_multi_file_archive_with_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dist");
        fs::create_dir_all(src.join("assets")).unwrap();
        fs::write(src.join("app.exe"), b"bin").unwrap();
        fs::write(src.join("assets/icon.png"), b"png").unwrap();

        let out = dir.path().join("app-1.0.0.tar.gz");
        let manifest = build_archive(&src, "app.exe", &Version::new(1, 0, 0), &out).unwrap();
        assert_eq!(manifest.files.len(), 2);
        assert!(out.exists());
    }
}
