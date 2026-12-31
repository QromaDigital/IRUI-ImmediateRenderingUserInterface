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

/// A link is packed as a copy of its target, so it must name a file inside the
/// packed folder: anything else would pull outside content into a signed
/// archive, and a linked folder can loop forever.
fn check_link(root: &Path, link: &Path) -> Result<(), ArchiveError> {
    let refuse = |why: &str| {
        Err(ArchiveError::Invalid(format!(
            "symlink {} {why}",
            link.display()
        )))
    };
    let root = root.canonicalize().map_err(|e| io_err(root, e))?;
    let target = link.canonicalize().map_err(|e| io_err(link, e))?;
    if target.is_dir() {
        return refuse("points at a folder; copy the folder in instead");
    }
    if !target.starts_with(&root) {
        return refuse("points outside the folder being packed");
    }
    Ok(())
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
        // `file_type` does not follow links, unlike `Path::is_dir`.
        let kind = entry.file_type().map_err(|e| io_err(&path, e))?;
        if kind.is_symlink() {
            check_link(root, &path)?;
        }
        if kind.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| ArchiveError::Invalid(e.to_string()))?;
            let rel_str = rel
                .to_str()
                .ok_or_else(|| {
                    ArchiveError::Invalid(format!("{} is not a UTF-8 name", path.display()))
                })?
                .replace('\\', "/");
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

    #[cfg(unix)]
    #[test]
    fn refuses_links_that_leave_the_folder_or_loop() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dist");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("app"), b"bin").unwrap();
        fs::write(dir.path().join("secret"), b"key").unwrap();
        let out = dir.path().join("a.tar.gz");
        let build = || build_archive(&src, "app", &Version::new(1, 0, 0), &out);

        symlink(src.join("app"), src.join("inside")).unwrap();
        assert_eq!(build().unwrap().files.len(), 2);
        symlink(dir.path().join("secret"), src.join("outside")).unwrap();
        assert!(build().unwrap_err().to_string().contains("outside"));
        fs::remove_file(src.join("outside")).unwrap();
        symlink(&src, src.join("loop")).unwrap();
        assert!(build().unwrap_err().to_string().contains("folder"));
    }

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
