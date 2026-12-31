//! `irui-bundle`: package IRUI apps (via `cargo-packager`, native `.rpm`, or
//! multi-file `.tar.gz` archives), generate signed binary deltas, sign release
//! feeds and Sparkle appcasts, and verify artifacts offline.

#![forbid(unsafe_code)]

mod appcast;
mod archive;
mod metadata;
mod packager;
mod rpm;
mod sign;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use irui_autoupdate::atomic::sha256_hex;
use irui_autoupdate::{parse_release, verify_artifact, Channel, DeltaPatch, Format};
use semver::Version;

const HELP: &str = "\
irui-bundle: package, sign, and publish updates for IRUI apps

USAGE:
  irui-bundle keygen --out <dir>
      Creates <dir>/update.key (password from IRUI_BUNDLE_KEY_PASSWORD) and prints the public
      key for [package.metadata.irui-bundle.update] pubkey.

  irui-bundle sparkle-keygen --out <dir>
      Creates <dir>/sparkle.key (Sparkle Ed25519 seed) and prints sparkle-pubkey.

  irui-bundle package [--package <name>] [--formats nsis,wix,deb,rpm,appimage,app,dmg,archive]
                      [--target <triple>] [--profile <name>] [--features <f1,f2>] [--bin <name>]
      Builds the binary and runs cargo-packager (`cargo install cargo-packager --locked`).
      `rpm` and `archive` are built directly by irui-bundle and do not accept
      metadata resources or external-binaries. Use `archive --dir` for a staged app.

  irui-bundle doctor [--package <name>]
      Checks cargo, cargo-packager, and [package.metadata.irui-bundle] readiness.

  irui-bundle archive --dir <dist-dir> --entrypoint <rel-bin> --out <bundle.tar.gz>
                      --version <x.y.z>
      Packs a multi-file directory (binary, shaders, assets, DLLs) with per-file SHA-256 hashes.

  irui-bundle delta --from <old-file> --to <new-file> --from-version <x.y.z> --to-version <x.y.z>
                    --channel <stable|beta|nightly> --url <https://...> --out <file.patch>
                    [--json-out <delta.json>]
      Creates a pure-Rust bsdiff 4.x patch, signs it, and writes a DeltaPatch JSON snippet.

  irui-bundle sign --artifact <file> --channel <stable|beta|nightly> --format <format>
                   --url <https://...> --feed-dir <dir>
                   [--package <name>] [--version <x.y.z>] [--target <os-arch>]
                   [--notes <text>] [--min-version <x.y.z>] [--expires-at <YYYY-MM-DDTHH:MM:SSZ>]
                   [--rollout-percent <1-100>] [--yanked true|false]
                   [--revoked <v1,v2>] [--delta-json <file>]
      Signs the final artifact bytes, writes <artifact>.minisig and <feed-dir>/<channel>/<target>.json,
      and re-verifies both with the app's public key before writing.

  irui-bundle appcast (--app <X.app> | --archive <X.app.tar.gz>) --channel <channel>
                      --url <https://...> --appcast <appcast.xml>
                      [--package <name>] [--version <x.y.z>] [--notes <text>] [--pub-date <RFC2822>]
      Archives/signs a macOS .app with Sparkle Ed25519 and updates appcast.xml.

  irui-bundle verify --feed <feed.json> --artifact <file> --channel <stable|beta|nightly>
                     [--pubkey <base64-pubkey>]
      Verifies a feed JSON and artifact offline against a minisign public key.

  irui-bundle check [--package <name>] [--json true|false]
      Validates [package.metadata.irui-bundle] and reports packaging readiness.
";

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("{0}\n\n{HELP}")]
    Usage(String),
    #[error(transparent)]
    Metadata(#[from] metadata::MetadataError),
    #[error(transparent)]
    Sign(#[from] sign::SignError),
    #[error(transparent)]
    Appcast(#[from] appcast::AppcastError),
    #[error(transparent)]
    Rpm(#[from] rpm::RpmError),
    #[error(transparent)]
    Archive(#[from] archive::ArchiveError),
    #[error("{0}")]
    Other(String),
}

fn other(message: impl Into<String>) -> CliError {
    CliError::Other(message.into())
}

struct Args {
    flags: HashMap<String, String>,
}

impl Args {
    fn parse(raw: &[String]) -> Result<Self, CliError> {
        let mut flags = HashMap::new();
        let mut it = raw.iter();
        while let Some(flag) = it.next() {
            let name = flag
                .strip_prefix("--")
                .ok_or_else(|| CliError::Usage(format!("unexpected argument {flag:?}")))?;
            let value = it
                .next()
                .ok_or_else(|| CliError::Usage(format!("--{name} needs a value")))?;
            flags.insert(name.to_owned(), value.clone());
        }
        Ok(Self { flags })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.flags.get(name).map(String::as_str)
    }

    fn require(&self, name: &str) -> Result<&str, CliError> {
        self.get(name)
            .ok_or_else(|| CliError::Usage(format!("missing --{name}")))
    }
}

fn env(name: &str) -> Result<String, CliError> {
    std::env::var(name).map_err(|_| other(format!("set the {name} environment variable")))
}

fn load_signing_key() -> Result<minisign::SecretKey, CliError> {
    let secret = match std::env::var("IRUI_BUNDLE_SECRET_KEY_FILE") {
        Ok(path) => {
            fs::read_to_string(&path).map_err(|e| other(format!("could not read {path}: {e}")))?
        }
        Err(_) => env("IRUI_BUNDLE_SECRET_KEY")?,
    };
    Ok(sign::load_secret_key(
        &secret,
        env("IRUI_BUNDLE_KEY_PASSWORD")?,
    )?)
}

fn cargo_metadata() -> Result<String, CliError> {
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .map_err(|e| other(format!("could not run cargo metadata: {e}")))?;
    if !out.status.success() {
        return Err(other(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    String::from_utf8(out.stdout).map_err(|e| other(e.to_string()))
}

fn run(cmd: &mut Command) -> Result<(), CliError> {
    let status = cmd
        .status()
        .map_err(|e| other(format!("could not start {cmd:?}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(other(format!("{cmd:?} exited with {status}")))
    }
}

fn write_secret_file(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), CliError> {
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|e| other(e.to_string()))?;
    file.write_all(contents.as_ref())
        .map_err(|e| other(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| other(e.to_string()))?;
    }
    Ok(())
}

fn keygen(args: &Args) -> Result<(), CliError> {
    let dir = PathBuf::from(args.require("out")?);
    let path = dir.join("update.key");
    if path.exists() {
        return Err(other(format!(
            "{} already exists; refusing to overwrite a signing key",
            path.display()
        )));
    }
    let keys = sign::keygen(env("IRUI_BUNDLE_KEY_PASSWORD")?)?;
    fs::create_dir_all(&dir).map_err(|e| other(e.to_string()))?;
    write_secret_file(&path, keys.secret_key_box)?;
    println!(
        "Secret key written to {} — keep it out of git and back it up offline.",
        path.display()
    );
    println!(
        "Add this to [package.metadata.irui-bundle.update]:\npubkey = \"{}\"",
        keys.public_key
    );
    Ok(())
}

fn sparkle_keygen(args: &Args) -> Result<(), CliError> {
    let dir = PathBuf::from(args.require("out")?);
    let path = dir.join("sparkle.key");
    if path.exists() {
        return Err(other(format!(
            "{} already exists; refusing to overwrite a signing key",
            path.display()
        )));
    }
    let (seed, public) = appcast::sparkle_keygen();
    fs::create_dir_all(&dir).map_err(|e| other(e.to_string()))?;
    write_secret_file(&path, seed)?;
    println!(
        "Sparkle key written to {}; keep it out of git and back it up offline.",
        path.display()
    );
    println!("Add this to [package.metadata.irui-bundle.update]:\nsparkle-pubkey = \"{public}\"");
    Ok(())
}

fn target_platform(triple: &str) -> Result<(String, String), CliError> {
    // Rust's cfg values match current_target() on the selected target even
    // when the triple uses different names (e.g. darwin or i686).
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc)
        .args(["--print", "cfg", "--target", triple])
        .output()
        .map_err(|e| other(format!("could not query target {triple}: {e}")))?;
    if !output.status.success() {
        return Err(other(format!(
            "could not query target {triple}: {}",
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    let cfg = String::from_utf8_lossy(&output.stdout);
    let get = |prefix| {
        cfg.lines()
            .find_map(|line| line.strip_prefix(prefix)?.strip_suffix('"'))
            .map(str::to_owned)
            .ok_or_else(|| other(format!("rustc did not report {prefix} for target {triple}")))
    };
    Ok((get("target_os=\"")?, get("target_arch=\"")?))
}

fn package(args: &Args) -> Result<(), CliError> {
    let meta = cargo_metadata()?;
    let mut pkg = metadata::select_package(&meta, args.get("package"))?;
    if let Some(formats) = args.get("formats") {
        pkg.config.formats = formats.split(',').map(str::to_owned).collect();
    }
    pkg.config.validate().map_err(other)?;
    let target_dir = serde_json::from_str::<serde_json::Value>(&meta)
        .ok()
        .and_then(|v| v["target_directory"].as_str().map(PathBuf::from))
        .ok_or_else(|| other("cargo metadata did not report target_directory"))?;
    let profile = args.get("profile").unwrap_or("release");
    let target_triple = args.get("target");
    let base_name = args.get("bin").unwrap_or(&pkg.name);
    let wants_rpm = pkg.config.formats.iter().any(|f| f == "rpm");
    let wants_archive = pkg.config.formats.iter().any(|f| f == "archive");
    let (target_os, target_arch) = match target_triple {
        Some(triple) if wants_rpm || wants_archive => target_platform(triple)?,
        _ => (std::env::consts::OS.into(), std::env::consts::ARCH.into()),
    };
    let mut build_cmd = Command::new("cargo");
    build_cmd.args(["build", "-p", &pkg.name]);
    if profile == "release" {
        build_cmd.arg("--release");
    } else if profile != "dev" && profile != "debug" {
        build_cmd.args(["--profile", profile]);
    }
    if let Some(t) = target_triple {
        build_cmd.args(["--target", t]);
    }
    if let Some(feats) = args.get("features") {
        build_cmd.args(["--features", feats]);
    }
    if let Some(bin) = args.get("bin") {
        build_cmd.args(["--bin", bin]);
    }
    run(&mut build_cmd)?;

    let profile_dir = match profile {
        "dev" | "test" => "debug",
        "bench" => "release",
        other => other,
    };
    let bin_dir = match target_triple {
        Some(t) => target_dir.join(t).join(profile_dir),
        None => target_dir.join(profile_dir),
    };
    let out_dir = target_dir.join("irui-bundle");
    let paths = packager::Paths {
        binaries_dir: bin_dir.to_string_lossy().into_owned(),
        out_dir: out_dir.to_string_lossy().into_owned(),
    };
    let config = packager::packager_config(&pkg, &paths, base_name, target_triple)?;
    fs::create_dir_all(&out_dir).map_err(|e| other(e.to_string()))?;
    let config_path = out_dir.join("packager.json");
    fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config).map_err(|e| other(e.to_string()))?,
    )
    .map_err(|e| other(e.to_string()))?;

    let manifest_dir = Path::new(&pkg.manifest_path)
        .parent()
        .unwrap_or(Path::new("."));
    let requested = pkg.config.formats.clone();
    let packager_formats: Vec<String> = requested
        .into_iter()
        .filter(|f| f != "rpm" && f != "archive")
        .collect();

    let binary_name = if target_os == "windows" {
        format!("{base_name}.exe")
    } else {
        base_name.to_owned()
    };
    let bin_path = bin_dir.join(&binary_name);

    if wants_rpm {
        let rpm_path = rpm::build_rpm(&pkg, &bin_path, manifest_dir, &out_dir, &target_arch)?;
        println!("Built {}", rpm_path.display());
    }
    if wants_archive {
        let target = format!("{target_os}-{target_arch}");
        let stage = out_dir.join("archive-stage");
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).map_err(|e| other(e.to_string()))?;
        fs::copy(&bin_path, stage.join(&binary_name)).map_err(|e| other(e.to_string()))?;
        let archive_path = out_dir.join(format!("{}-{}-{target}.tar.gz", pkg.name, pkg.version));
        archive::build_archive(&stage, &binary_name, &pkg.version, &archive_path)?;
        let _ = fs::remove_dir_all(&stage);
        println!("Built {}", archive_path.display());
    }
    if !packager_formats.is_empty() || (!wants_rpm && !wants_archive) {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(manifest_dir)
            .args(["packager", "--release", "--config"])
            .arg(&config_path);
        if !packager_formats.is_empty() {
            cmd.args(["--formats", &packager_formats.join(",")]);
        }
        run(&mut cmd)?;
    }
    println!(
        "Installers are in {}. Upload them, then run `irui-bundle sign` on each.",
        out_dir.display()
    );
    Ok(())
}

fn archive_command(args: &Args) -> Result<(), CliError> {
    let dir = PathBuf::from(args.require("dir")?);
    let entrypoint = args.require("entrypoint")?;
    let out = PathBuf::from(args.require("out")?);
    let version = Version::parse(args.require("version")?)
        .map_err(|e| CliError::Usage(format!("--version: {e}")))?;
    let manifest = archive::build_archive(&dir, entrypoint, &version, &out)?;
    println!(
        "Built {} ({} files, entrypoint={})",
        out.display(),
        manifest.files.len(),
        manifest.entrypoint
    );
    Ok(())
}

fn delta_command(args: &Args) -> Result<(), CliError> {
    let from_path = PathBuf::from(args.require("from")?);
    let to_path = PathBuf::from(args.require("to")?);
    let from_version = Version::parse(args.require("from-version")?)
        .map_err(|e| CliError::Usage(format!("--from-version: {e}")))?;
    let to_version = Version::parse(args.require("to-version")?)
        .map_err(|e| CliError::Usage(format!("--to-version: {e}")))?;
    let channel: Channel = args
        .require("channel")?
        .parse()
        .map_err(|e| CliError::Usage(format!("{e}")))?;
    let url = args.require("url")?;
    let out = PathBuf::from(args.require("out")?);

    let old_bytes = fs::read(&from_path).map_err(|e| other(e.to_string()))?;
    let new_bytes = fs::read(&to_path).map_err(|e| other(e.to_string()))?;
    let patch_bytes = irui_autoupdate::delta::create_patch(&old_bytes, &new_bytes)
        .map_err(|e| other(e.to_string()))?;

    let file_name = out
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| other("--out must be a file"))?;
    let key = load_signing_key()?;
    let signature = sign::sign_delta(
        &key,
        &patch_bytes,
        &from_version,
        &to_version,
        channel,
        file_name,
    )?;

    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| other(e.to_string()))?;
    }
    fs::write(&out, &patch_bytes).map_err(|e| other(e.to_string()))?;

    let patch = DeltaPatch {
        from_version,
        from_sha256: sha256_hex(&old_bytes),
        url: url.to_owned(),
        signature,
        target_sha256: sha256_hex(&new_bytes),
        size: Some(patch_bytes.len() as u64),
    };
    let json = serde_json::to_string_pretty(&patch).map_err(|e| other(e.to_string()))?;
    if let Some(json_out) = args.get("json-out") {
        fs::write(json_out, &json).map_err(|e| other(e.to_string()))?;
    }
    println!("{json}");
    Ok(())
}

fn sign_command(args: &Args) -> Result<(), CliError> {
    let artifact = PathBuf::from(args.require("artifact")?);
    let channel: Channel = args
        .require("channel")?
        .parse()
        .map_err(|e| CliError::Usage(format!("{e}")))?;
    let format: Format = serde_json::from_value(serde_json::json!(args.require("format")?))
        .map_err(|_| {
            CliError::Usage(
                "--format must be app, appimage, archive, nsis, wix, deb, rpm or exe".into(),
            )
        })?;
    let url = args.require("url")?;
    let feed_dir = PathBuf::from(args.require("feed-dir")?);

    let meta = cargo_metadata()?;
    let pkg = metadata::select_package(&meta, args.get("package"))?;
    let version = match args.get("version") {
        Some(v) => Version::parse(v).map_err(|e| CliError::Usage(format!("--version: {e}")))?,
        None => pkg.version.clone(),
    };
    let min_version = args
        .get("min-version")
        .map(|v| Version::parse(v).map_err(|e| CliError::Usage(format!("--min-version: {e}"))))
        .transpose()?;
    let rollout_percent = args
        .get("rollout-percent")
        .map(|v| {
            v.parse::<u8>()
                .map_err(|e| CliError::Usage(format!("--rollout-percent: {e}")))
        })
        .transpose()?;
    let yanked = args
        .get("yanked")
        .map(|v| match v {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(CliError::Usage("--yanked must be true or false".into())),
        })
        .transpose()?
        .unwrap_or(false);
    let revoked_versions: Vec<Version> = match args.get("revoked") {
        Some(list) => list
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                Version::parse(s.trim()).map_err(|e| CliError::Usage(format!("--revoked: {e}")))
            })
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    let deltas: Vec<DeltaPatch> = match args.get("delta-json") {
        Some(path) => {
            let text = fs::read_to_string(path).map_err(|e| other(e.to_string()))?;
            if text.trim_start().starts_with('[') {
                serde_json::from_str(&text).map_err(|e| other(e.to_string()))?
            } else {
                vec![serde_json::from_str(&text).map_err(|e| other(e.to_string()))?]
            }
        }
        None => Vec::new(),
    };

    let update = pkg.config.update.as_ref().ok_or_else(|| {
        other("add [package.metadata.irui-bundle.update] with pubkey, endpoint and channels")
    })?;
    if !update.channels.contains(&channel) {
        return Err(other(format!(
            "channel {channel} is not listed in update.channels"
        )));
    }

    let file_name = artifact
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| other("--artifact must be a file"))?;
    let url_file = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    if url_file != file_name {
        return Err(other(format!(
            "--url ends in {url_file:?} but the artifact is {file_name:?}; the signature names the file, so they must match"
        )));
    }

    let key = load_signing_key()?;
    let bytes = fs::read(&artifact)
        .map_err(|e| other(format!("could not read {}: {e}", artifact.display())))?;
    let expires_at = args.get("expires-at");
    let signature = sign::sign_artifact(&key, &bytes, &version, channel, file_name, expires_at)?;

    let target = args
        .get("target")
        .map(str::to_owned)
        .unwrap_or_else(irui_autoupdate::current_target);
    let feed = sign::feed_json(&sign::FeedEntry {
        version: &version,
        channel,
        format,
        url,
        signature: &signature,
        artifact_bytes: &bytes,
        notes: args.get("notes"),
        pub_date: args.get("pub-date"),
        expires_at,
        min_version: min_version.as_ref(),
        rollout_percent,
        yanked,
        revoked_versions: &revoked_versions,
        deltas: &deltas,
    });

    // Self-verify the generated feed against the exact artifact bytes before writing anything.
    let release = parse_release(&feed, channel).map_err(|e| other(e.to_string()))?;
    let pubkey = std::env::var("IRUI_UPDATE_PUBKEY").unwrap_or_else(|_| update.pubkey.clone());
    verify_artifact(&pubkey, &release, &bytes).map_err(|e| {
        other(format!(
            "the signature does not verify with update.pubkey ({e}); is that the matching key?"
        ))
    })?;

    let sig_path = artifact.with_file_name(format!("{file_name}.minisig"));
    fs::write(&sig_path, &signature).map_err(|e| other(e.to_string()))?;
    let channel_dir = feed_dir.join(channel.as_str());
    fs::create_dir_all(&channel_dir).map_err(|e| other(e.to_string()))?;
    let feed_path = channel_dir.join(format!("{target}.json"));
    fs::write(&feed_path, feed).map_err(|e| other(e.to_string()))?;
    println!(
        "Signed {} and verified it with update.pubkey.",
        artifact.display()
    );
    println!("Wrote {} and {}", sig_path.display(), feed_path.display());
    Ok(())
}

fn appcast_command(args: &Args) -> Result<(), CliError> {
    let channel: Channel = args
        .require("channel")?
        .parse()
        .map_err(|e| CliError::Usage(format!("{e}")))?;
    let url = args.require("url")?;
    let appcast_path = PathBuf::from(args.require("appcast")?);
    let archive = match (args.get("app"), args.get("archive")) {
        (Some(app), None) => appcast::archive_app(Path::new(app))?,
        (None, Some(archive)) => PathBuf::from(archive),
        _ => {
            return Err(CliError::Usage(
                "give exactly one of --app or --archive".into(),
            ));
        }
    };
    let meta = cargo_metadata()?;
    let pkg = metadata::select_package(&meta, args.get("package"))?;
    let version = match args.get("version") {
        Some(v) => Version::parse(v).map_err(|e| CliError::Usage(format!("--version: {e}")))?,
        None => pkg.version.clone(),
    };
    let public = std::env::var("IRUI_UPDATE_SPARKLE_PUBKEY")
        .ok()
        .or_else(|| {
            pkg.config
                .update
                .as_ref()
                .and_then(|u| u.sparkle_pubkey.clone())
        })
        .ok_or_else(|| {
            other("set update.sparkle-pubkey in Cargo.toml (see `irui-bundle sparkle-keygen`)")
        })?;
    let seed = match std::env::var("IRUI_BUNDLE_SPARKLE_KEY_FILE") {
        Ok(path) => {
            fs::read_to_string(&path).map_err(|e| other(format!("could not read {path}: {e}")))?
        }
        Err(_) => env("IRUI_BUNDLE_SPARKLE_KEY")?,
    };
    let key = appcast::load_sparkle_key(&seed)?;
    let bytes = fs::read(&archive)
        .map_err(|e| other(format!("could not read {}: {e}", archive.display())))?;
    let signature = appcast::ed_signature(&key, &bytes);

    let item = appcast::item_xml(&appcast::Item {
        version: &version,
        channel,
        url,
        length: bytes.len(),
        signature: &signature,
        notes: args.get("notes"),
        pub_date: args.get("pub-date"),
    });
    let existing = match fs::read_to_string(&appcast_path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(other(format!(
                "could not read {}: {e}",
                appcast_path.display()
            )));
        }
    };
    let title = pkg
        .config
        .product_name
        .clone()
        .unwrap_or_else(|| pkg.name.clone());
    let xml = appcast::add_item(existing.as_deref(), &appcast_path, &title, &item)?;

    let releases =
        irui_autoupdate::appcast::parse_appcast(&xml).map_err(|e| other(e.to_string()))?;
    let added = releases
        .iter()
        .rev()
        .find(|r| r.version == version && r.channel == channel)
        .ok_or_else(|| other("the new appcast item did not parse back"))?;
    irui_autoupdate::appcast::verify_ed_signature(&public, &added.signature, &bytes).map_err(
        |e| {
            other(format!(
                "the signature does not verify with sparkle-pubkey ({e}); is that the matching key?"
            ))
        },
    )?;
    if let Some(parent) = appcast_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| other(e.to_string()))?;
    }
    fs::write(&appcast_path, xml).map_err(|e| other(e.to_string()))?;
    println!(
        "Signed {} and added {version} ({channel}) to {}",
        archive.display(),
        appcast_path.display()
    );
    Ok(())
}

fn doctor_command(args: &Args) -> Result<(), CliError> {
    let cargo_ok = Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let packager_ok = Command::new("cargo")
        .args(["packager", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    println!(
        "cargo:          {}",
        if cargo_ok { "ok" } else { "missing" }
    );
    println!(
        "cargo-packager: {}",
        if packager_ok {
            "ok"
        } else {
            "missing (optional; install with `cargo install cargo-packager --locked`)"
        }
    );
    let meta = cargo_metadata()?;
    let pkg = metadata::select_package(&meta, args.get("package"))?;
    pkg.config.validate().map_err(CliError::Usage)?;
    println!("package:        {} {}", pkg.name, pkg.version);
    println!("identifier:     {}", pkg.config.identifier);
    println!("formats:        {}", pkg.config.formats.join(", "));
    println!(
        "updater:        {}",
        if pkg.config.update.is_some() {
            "configured"
        } else {
            "not configured"
        }
    );
    if !cargo_ok {
        return Err(other("cargo not found on PATH"));
    }
    Ok(())
}

fn verify_command(args: &Args) -> Result<(), CliError> {
    let feed_path = PathBuf::from(args.require("feed")?);
    let artifact_path = PathBuf::from(args.require("artifact")?);
    let channel: Channel = args
        .require("channel")?
        .parse()
        .map_err(|e| CliError::Usage(format!("{e}")))?;
    let pubkey = match args.get("pubkey") {
        Some(k) => k.to_owned(),
        None => {
            let meta = cargo_metadata()?;
            let pkg = metadata::select_package(&meta, args.get("package"))?;
            pkg.config.update.map(|u| u.pubkey).ok_or_else(|| {
                other("pass --pubkey or set [package.metadata.irui-bundle.update]")
            })?
        }
    };
    let feed = fs::read_to_string(&feed_path).map_err(|e| other(e.to_string()))?;
    let release = parse_release(&feed, channel).map_err(|e| other(e.to_string()))?;
    let bytes = fs::read(&artifact_path).map_err(|e| other(e.to_string()))?;
    verify_artifact(&pubkey, &release, &bytes).map_err(|e| other(e.to_string()))?;
    println!(
        "OK: {} verified for version {} ({channel})",
        artifact_path.display(),
        release.version
    );
    Ok(())
}

fn check_command(args: &Args) -> Result<(), CliError> {
    let meta = cargo_metadata()?;
    let pkg = metadata::select_package(&meta, args.get("package"))?;
    pkg.config.validate().map_err(CliError::Usage)?;
    let json = matches!(args.get("json"), Some("true") | Some("1"));
    let report = format_check_report(&pkg, json);
    println!("{report}");
    Ok(())
}

fn format_check_report(pkg: &metadata::PackageInfo, json: bool) -> String {
    let has_update = pkg.config.update.is_some();
    let has_sparkle = pkg
        .config
        .update
        .as_ref()
        .and_then(|u| u.sparkle_pubkey.as_deref())
        .is_some();
    let product = pkg.config.product_name.as_deref().unwrap_or(&pkg.name);
    if json {
        serde_json::json!({
            "package": pkg.name,
            "version": pkg.version.to_string(),
            "product_name": product,
            "has_update_pubkey": has_update,
            "has_sparkle_pubkey": has_sparkle,
        })
        .to_string()
    } else {
        format!(
            "OK: {} v{} (product: {product})\n  update pubkey: {}\n  sparkle pubkey: {}",
            pkg.name,
            pkg.version,
            if has_update { "configured" } else { "missing" },
            if has_sparkle { "configured" } else { "missing" },
        )
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let raw = match raw.first().map(String::as_str) {
        Some("irui-bundle") => &raw[1..],
        _ => &raw[..],
    };
    let result = match raw.split_first() {
        Some((cmd, rest)) => Args::parse(rest).and_then(|args| match cmd.as_str() {
            "keygen" => keygen(&args),
            "sparkle-keygen" => sparkle_keygen(&args),
            "package" => package(&args),
            "doctor" => doctor_command(&args),
            "archive" => archive_command(&args),
            "delta" => delta_command(&args),
            "sign" => sign_command(&args),
            "appcast" => appcast_command(&args),
            "verify" => verify_command(&args),
            "check" => check_command(&args),
            "help" | "--help" | "-h" => {
                print!("{HELP}");
                Ok(())
            }
            other => Err(CliError::Usage(format!("unknown command {other:?}"))),
        }),
        None => Err(CliError::Usage("no command given".into())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaging_platform_uses_the_explicit_target_cfg() {
        for (triple, os, arch) in [
            ("aarch64-unknown-linux-gnu", "linux", "aarch64"),
            ("x86_64-pc-windows-msvc", "windows", "x86_64"),
            ("i686-unknown-linux-gnu", "linux", "x86"),
            ("aarch64-apple-darwin", "macos", "aarch64"),
        ] {
            assert_eq!(target_platform(triple).unwrap(), (os.into(), arch.into()));
        }
    }
}
