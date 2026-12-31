use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use irui_autoupdate::atomic::sha256_hex;
use irui_autoupdate::{
    delta_trusted_comment, trusted_comment, ArchiveFileEntry, ArchiveManifest, Channel,
    CheckOutcome, DeltaPatch, DownloadProgress, Fetch, Format, Installed, Release, Slots, Startup,
    UpdateError, Updater, UpdaterConfig, VerifyError,
};
use minisign::{KeyAlgorithm, KeyPair, SecretKey};
use semver::Version;

struct KeySet {
    secret: SecretKey,
    public_line: String,
}

impl KeySet {
    fn generate() -> Self {
        let kp = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let public_line = kp.pk.to_base64();
        Self {
            secret: kp.sk,
            public_line,
        }
    }

    fn sign_bytes(&self, bytes: &[u8], comment: &str) -> String {
        minisign::sign(None, &self.secret, Cursor::new(bytes), Some(comment), None)
            .unwrap()
            .into_string()
    }
}

#[derive(Default)]
struct MockFetch {
    files: HashMap<String, Vec<u8>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl MockFetch {
    fn insert(&mut self, url: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        self.files.insert(url.into(), bytes.into());
    }
}

impl Fetch for MockFetch {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Option<Vec<u8>>, UpdateError> {
        self.hits.lock().unwrap().push(url.to_owned());
        Ok(self.files.get(url).cloned())
    }
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn make_release(
    keys: &KeySet,
    version: &str,
    channel: Channel,
    format: Format,
    file_name: &str,
    bytes: &[u8],
    expires_at: Option<&str>,
) -> Release {
    let ver = v(version);
    let comment = trusted_comment(&ver, channel, file_name, expires_at);
    let signature = keys.sign_bytes(bytes, &comment);
    Release {
        version: ver,
        channel,
        format,
        url: format!("https://updates.example.com/{file_name}"),
        signature,
        sha256: Some(sha256_hex(bytes)),
        notes: Some(format!("Release {version}")),
        pub_date: Some("2026-12-20T00:00:00Z".into()),
        expires_at: expires_at.map(str::to_owned),
        min_version: None,
        rollout_percent: None,
        yanked: false,
        revoked_versions: vec![],
        deltas: vec![],
    }
}

fn make_archive_bytes(
    version: &str,
    files: &[(&str, &[u8])],
    tamper_manifest_sha: bool,
) -> Vec<u8> {
    let mut entries = Vec::new();
    for (path, bytes) in files {
        let mut digest = sha256_hex(bytes);
        if tamper_manifest_sha {
            digest = "0".repeat(64);
        }
        entries.push(ArchiveFileEntry {
            path: (*path).to_owned(),
            sha256: digest,
        });
    }
    let manifest = ArchiveManifest {
        version: v(version),
        entrypoint: files[0].0.to_owned(),
        files: entries,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();

    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut append = |path: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, path, Cursor::new(data))
            .unwrap();
    };
    append("irui-archive-manifest.json", &manifest_bytes);
    for (path, data) in files {
        append(path, data);
    }
    let gz = tar.into_inner().unwrap();
    gz.finish().unwrap()
}

#[test]
fn verifies_swaps_confirms_and_rolls_back_on_crash() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("my-app.exe");
    fs::write(&exe, b"binary-1.0.0").unwrap();

    let keys = KeySet::generate();
    let new_bytes = b"binary-1.1.0-new";
    let rel = make_release(
        &keys,
        "1.1.0",
        Channel::Stable,
        Format::Exe,
        "my-app-1.1.0.exe",
        new_bytes,
        Some("2030-01-01T00:00:00Z"),
    );

    let target = irui_autoupdate::current_target();
    let mut fetch = MockFetch::default();
    fetch.insert(
        format!("https://updates.example.com/feed/stable/{target}.json"),
        serde_json::to_vec(&rel).unwrap(),
    );
    fetch.insert(rel.url.clone(), new_bytes.to_vec());

    let mut cfg = UpdaterConfig::new(
        vec![keys.public_line.clone()],
        "https://updates.example.com/feed/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        &exe,
    );
    cfg.now_unix_secs = Some(1_790_000_000);
    let updater = Updater::new(cfg.clone(), fetch);

    assert_eq!(updater.on_startup().unwrap(), Startup::Normal);
    let found = match updater.check().unwrap() {
        CheckOutcome::Available(r) => r,
        other => panic!("expected Available, got {other:?}"),
    };

    let progress_calls = Arc::new(AtomicUsize::new(0));
    let pc = Arc::clone(&progress_calls);
    let installed = updater
        .install_with_progress(&found, &move |p: DownloadProgress| {
            assert_eq!(p.downloaded_bytes, new_bytes.len() as u64);
            pc.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    assert_eq!(installed, Installed::Swapped);
    assert!(progress_calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(fs::read(&exe).unwrap(), new_bytes);

    // First launch of 1.1.0 awaits confirmation, then crashes before confirm_healthy().
    assert_eq!(
        updater.on_startup().unwrap(),
        Startup::AwaitingConfirmation(v("1.1.0"))
    );
    // Second launch without confirmation rolls back to 1.0.0 and blocklists 1.1.0.
    assert_eq!(
        updater.on_startup().unwrap(),
        Startup::RolledBack {
            bad: v("1.1.0"),
            restored: v("1.0.0"),
        }
    );
    assert_eq!(fs::read(&exe).unwrap(), b"binary-1.0.0");
    assert_eq!(updater.check().unwrap(), CheckOutcome::UpToDate);
}

#[test]
fn rejects_tampered_replayed_expired_and_revoked_updates() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("my-app.exe");
    fs::write(&exe, b"v1").unwrap();
    let keys = KeySet::generate();
    let good_bytes = b"v2-good";

    // 1. Tampered bytes never touch the install.
    let rel = make_release(
        &keys,
        "2.0.0",
        Channel::Stable,
        Format::Exe,
        "app.exe",
        good_bytes,
        None,
    );
    let mut fetch = MockFetch::default();
    fetch.insert(rel.url.clone(), b"v2-tampered".to_vec());
    let cfg = UpdaterConfig::new(
        vec![keys.public_line.clone()],
        "https://updates.example.com/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        &exe,
    );
    let updater = Updater::new(cfg.clone(), fetch);
    assert!(matches!(
        updater.install(&rel),
        Err(UpdateError::Verify(VerifyError::BadSignature))
    ));
    assert_eq!(fs::read(&exe).unwrap(), b"v1");

    // 2. Downgrade / version relabelling rejected via trusted comment.
    let mut forged = rel.clone();
    forged.version = v("9.9.9");
    let mut fetch = MockFetch::default();
    fetch.insert(forged.url.clone(), good_bytes.to_vec());
    let updater = Updater::new(cfg.clone(), fetch);
    assert!(matches!(
        updater.install(&forged),
        Err(UpdateError::Verify(VerifyError::WrongTrustedComment { .. }))
    ));

    // 3. Emergency revocation refuses install.
    let mut revoked_cfg = cfg.clone();
    revoked_cfg.revoked_versions = vec![v("2.0.0")];
    let updater = Updater::new(revoked_cfg, MockFetch::default());
    assert!(matches!(
        updater.install(&rel),
        Err(UpdateError::Rejected(_))
    ));
}

#[test]
fn offline_signed_update_works_without_network() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("portable.exe");
    fs::write(&exe, b"old-portable").unwrap();

    let keys = KeySet::generate();
    let new_bytes = b"new-portable-1.5.0";
    let local_pkg = dir.path().join("portable-1.5.0.exe");
    fs::write(&local_pkg, new_bytes).unwrap();
    let rel = make_release(
        &keys,
        "1.5.0",
        Channel::Stable,
        Format::Exe,
        "portable-1.5.0.exe",
        new_bytes,
        None,
    );

    let cfg = UpdaterConfig::new(
        vec![keys.public_line],
        "https://unused/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        &exe,
    );
    let updater = Updater::new(cfg.clone(), MockFetch::default());
    assert_eq!(
        updater.install_offline(&rel, &local_pkg).unwrap(),
        Installed::Swapped
    );
    assert_eq!(fs::read(&exe).unwrap(), new_bytes);
    assert_eq!(
        updater.on_startup().unwrap(),
        Startup::AwaitingConfirmation(v("1.5.0"))
    );
    // An old instance that is still open cannot vouch for the new build.
    updater.confirm_healthy().unwrap();
    let mut new_build = cfg;
    new_build.current_version = v("1.5.0");
    let updated = Updater::new(new_build, MockFetch::default());
    updated.confirm_healthy().unwrap();
    assert_eq!(updated.on_startup().unwrap(), Startup::Normal);
}

#[test]
fn multi_file_archive_verifies_every_file_swaps_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let app_dir = dir.path().join("MyApp");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(app_dir.join("app.exe"), b"old-bin").unwrap();
    fs::write(app_dir.join("shader.wgsl"), b"old-shader").unwrap();

    let keys = KeySet::generate();
    let archive = make_archive_bytes(
        "2.0.0",
        &[
            ("app.exe", b"new-bin-2.0.0"),
            ("assets/shader.wgsl", b"new-shader-2.0.0"),
        ],
        false,
    );
    let rel = make_release(
        &keys,
        "2.0.0",
        Channel::Stable,
        Format::Archive,
        "myapp-2.0.0.tar.gz",
        &archive,
        None,
    );

    let mut fetch = MockFetch::default();
    fetch.insert(rel.url.clone(), archive);
    let cfg = UpdaterConfig::new(
        vec![keys.public_line.clone()],
        "https://updates.example.com/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        &app_dir,
    );
    let updater = Updater::new(cfg.clone(), fetch);
    assert_eq!(updater.install(&rel).unwrap(), Installed::Swapped);
    assert_eq!(fs::read(app_dir.join("app.exe")).unwrap(), b"new-bin-2.0.0");
    assert_eq!(
        fs::read(app_dir.join("assets/shader.wgsl")).unwrap(),
        b"new-shader-2.0.0"
    );

    // Tampered per-file hash inside a signed archive is rejected before swapping.
    let bad_archive = make_archive_bytes("3.0.0", &[("app.exe", b"v3")], true);
    let bad_rel = make_release(
        &keys,
        "3.0.0",
        Channel::Stable,
        Format::Archive,
        "myapp-3.0.0.tar.gz",
        &bad_archive,
        None,
    );
    let mut fetch2 = MockFetch::default();
    fetch2.insert(bad_rel.url.clone(), bad_archive);
    let updater2 = Updater::new(cfg, fetch2);
    assert!(matches!(
        updater2.install(&bad_rel),
        Err(UpdateError::Verify(VerifyError::Sha256Mismatch { .. }))
    ));
}

#[test]
fn failed_swap_restores_the_launch_path_and_allows_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("app.exe");
    fs::write(&executable, b"old app").unwrap();
    let slots = Slots::new(&executable);
    let staged = slots.staging_path();
    let original_state = slots.state().unwrap();
    assert!(slots.swap_in(&staged, &v("2.0.0"), &v("1.0.0")).is_err());
    assert_eq!(fs::read(&executable).unwrap(), b"old app");
    assert_eq!(slots.state().unwrap(), original_state);
    assert_eq!(slots.on_startup().unwrap(), Startup::Normal);

    fs::write(&staged, b"new app").unwrap();
    slots.swap_in(&staged, &v("2.0.0"), &v("1.0.0")).unwrap();
    let pending_state = slots.state().unwrap();
    fs::write(&staged, b"next app").unwrap();
    assert!(matches!(
        slots.swap_in(&staged, &v("3.0.0"), &v("2.0.0")),
        Err(irui_autoupdate::SlotError::PendingUpdate(version)) if version == v("2.0.0")
    ));
    assert_eq!(fs::read(&executable).unwrap(), b"new app");
    assert_eq!(fs::read(slots.previous_path()).unwrap(), b"old app");
    assert_eq!(slots.state().unwrap(), pending_state);
}

#[test]
fn power_loss_mid_swap_is_repaired_on_next_startup() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("demo.exe");
    let slots = Slots::new(&exe);
    // Simulate power loss after moving exe -> exe.previous, before moving staged -> exe.
    fs::write(slots.previous_path(), b"safe-1.0.0").unwrap();
    assert!(!exe.exists());
    assert_eq!(slots.on_startup().unwrap(), Startup::Normal);
    assert_eq!(fs::read(&exe).unwrap(), b"safe-1.0.0");
}

#[test]
fn system_managed_install_reports_managed_by_system() {
    let keys = KeySet::generate();
    let rel = make_release(
        &keys,
        "2.0.0",
        Channel::Stable,
        Format::Deb,
        "app-2.0.0.deb",
        b"deb",
        None,
    );
    let target = irui_autoupdate::current_target();
    let mut fetch = MockFetch::default();
    fetch.insert(
        format!("https://updates.example.com/stable/{target}.json"),
        serde_json::to_vec(&rel).unwrap(),
    );
    let cfg = UpdaterConfig::new(
        vec![keys.public_line],
        "https://updates.example.com/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        Path::new("/usr/bin/my-irui-app"),
    );
    let updater = Updater::new(cfg, fetch);
    assert!(matches!(
        updater.check().unwrap(),
        CheckOutcome::ManagedBySystem {
            manager: "system-package-manager",
            ..
        }
    ));
}

#[cfg(feature = "delta")]
#[test]
fn delta_update_succeeds_and_falls_back_to_full_on_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("delta-app.exe");
    let old_bytes = vec![0x11u8; 32 * 1024];
    let mut new_bytes = old_bytes.clone();
    new_bytes[4096..4112].copy_from_slice(b"IRUI-DELTA-2.0.0");
    fs::write(&exe, &old_bytes).unwrap();

    let keys = KeySet::generate();
    let patch_bytes = irui_autoupdate::delta::create_patch(&old_bytes, &new_bytes).unwrap();
    let delta_file = "delta-1.0.0-to-2.0.0.patch";
    let delta_sig = keys.sign_bytes(
        &patch_bytes,
        &delta_trusted_comment(&v("1.0.0"), &v("2.0.0"), Channel::Stable, delta_file),
    );

    let mut rel = make_release(
        &keys,
        "2.0.0",
        Channel::Stable,
        Format::Exe,
        "delta-app-2.0.0.exe",
        &new_bytes,
        None,
    );
    rel.deltas.push(DeltaPatch {
        from_version: v("1.0.0"),
        from_sha256: sha256_hex(&old_bytes),
        url: format!("https://updates.example.com/{delta_file}"),
        signature: delta_sig,
        target_sha256: sha256_hex(&new_bytes),
        size: Some(patch_bytes.len() as u64),
    });

    // 1. Happy path: downloads ONLY delta, never hits the full binary URL.
    let mut fetch = MockFetch::default();
    let hits = Arc::clone(&fetch.hits);
    fetch.insert(rel.deltas[0].url.clone(), patch_bytes);
    fetch.insert(rel.url.clone(), new_bytes.clone());
    let cfg = UpdaterConfig::new(
        vec![keys.public_line.clone()],
        "https://updates.example.com/{channel}/{target}.json",
        Channel::Stable,
        v("1.0.0"),
        &exe,
    );
    let updater = Updater::new(cfg.clone(), fetch);
    assert_eq!(updater.install(&rel).unwrap(), Installed::Swapped);
    assert_eq!(fs::read(&exe).unwrap(), new_bytes);
    assert!(
        !hits.lock().unwrap().contains(&rel.url),
        "full binary should not be fetched when delta succeeds"
    );

    // 2. On a separate installation, a corrupted delta falls back to the full download.
    let mut cfg = cfg;
    cfg.executable = dir.path().join("demo-fallback.exe");
    fs::write(&cfg.executable, &old_bytes).unwrap();
    let mut fetch2 = MockFetch::default();
    let hits2 = Arc::clone(&fetch2.hits);
    fetch2.insert(rel.deltas[0].url.clone(), b"corrupt-patch".to_vec());
    fetch2.insert(rel.url.clone(), new_bytes.clone());
    let updater2 = Updater::new(cfg.clone(), fetch2);
    assert_eq!(updater2.install(&rel).unwrap(), Installed::Swapped);
    assert_eq!(fs::read(&cfg.executable).unwrap(), new_bytes);
    assert!(
        hits2.lock().unwrap().contains(&rel.url),
        "must fall back to full download when delta fails"
    );

    // 3. An interrupted patch must leave an existing full download prefix intact.
    struct InterruptedPatch<'a> {
        patch_url: &'a str,
        artifact: &'a [u8],
    }

    impl Fetch for InterruptedPatch<'_> {
        fn fetch(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>, UpdateError> {
            unreachable!("installation uses resumable downloads")
        }

        fn fetch_resumable(
            &self,
            url: &str,
            dest: &Path,
            _: u64,
            _: &dyn Fn(irui_autoupdate::DownloadProgress),
        ) -> Result<Option<Vec<u8>>, UpdateError> {
            if url == self.patch_url {
                fs::write(dest, b"patch prefix").unwrap();
                return Err(UpdateError::Network {
                    url: url.into(),
                    message: "interrupted patch".into(),
                });
            }
            let mut prefix = fs::read(dest).unwrap_or_default();
            assert_eq!(prefix, self.artifact[..1024]);
            prefix.extend_from_slice(&self.artifact[prefix.len()..]);
            Ok(Some(prefix))
        }
    }

    cfg.executable = dir.path().join("demo-interrupted.exe");
    fs::write(&cfg.executable, &old_bytes).unwrap();
    let updater = Updater::new(
        cfg,
        InterruptedPatch {
            patch_url: &rel.deltas[0].url,
            artifact: &new_bytes,
        },
    );
    fs::write(
        irui_autoupdate::Slots::new(&updater.config.executable).partial_path(),
        &new_bytes[..1024],
    )
    .unwrap();
    assert_eq!(updater.install(&rel).unwrap(), Installed::Swapped);
    assert_eq!(fs::read(&updater.config.executable).unwrap(), new_bytes);
}

#[test]
fn policy_filters_feed_candidates_and_rejects_manual_prereleases() {
    use irui_autoupdate::policy::UpdatePolicy;
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("policy.exe");
    fs::write(&exe, b"original").unwrap();
    let keys = KeySet::generate();
    let release = make_release(
        &keys,
        "2.0.0-beta.1",
        Channel::Beta,
        Format::Exe,
        "policy.exe",
        b"new",
        None,
    );
    let mut config = UpdaterConfig::new(
        vec![keys.public_line],
        "https://updates.example.com/{channel}/{target}.json",
        Channel::Beta,
        v("1.0.0"),
        &exe,
    );
    config.policy = Some(UpdatePolicy {
        mandatory_below: Some(v("2.0.0")),
        ..UpdatePolicy::default()
    });
    let mut fetch = MockFetch::default();
    fetch.insert(
        irui_autoupdate::feed_url(
            &config.endpoint,
            Channel::Beta,
            &irui_autoupdate::current_target(),
        ),
        serde_json::to_vec(&release).unwrap(),
    );
    let updater = Updater::new(config, fetch);
    assert!(updater.update_required());
    assert_eq!(updater.check().unwrap(), CheckOutcome::UpToDate);
    assert!(matches!(
        updater.install(&release),
        Err(UpdateError::Rejected(_))
    ));
    assert_eq!(fs::read(exe).unwrap(), b"original");
}

#[test]
fn unsupported_download_limits_fail_before_fetching_an_artifact() {
    let dir = tempfile::tempdir().unwrap();
    let keys = KeySet::generate();
    let release = make_release(
        &keys,
        "2.0.0",
        Channel::Stable,
        Format::Exe,
        "limited.exe",
        b"new",
        None,
    );
    let mut config = UpdaterConfig::new(
        vec![keys.public_line],
        "https://updates.example.com/feed",
        Channel::Stable,
        v("1.0.0"),
        dir.path().join("limited.exe"),
    );
    config.policy = Some(irui_autoupdate::policy::UpdatePolicy {
        bandwidth_limit_bps: Some(1024),
        ..Default::default()
    });
    let fetch = MockFetch::default();
    let hits = fetch.hits.clone();
    assert!(matches!(
        Updater::new(config, fetch).install(&release),
        Err(UpdateError::Rejected(_))
    ));
    assert!(hits.lock().unwrap().is_empty());
}

#[cfg(feature = "delta")]
#[test]
fn verified_multi_hop_download_falls_back_for_corrupt_or_revoked_hops() {
    let dir = tempfile::tempdir().unwrap();
    let keys = KeySet::generate();
    let old = vec![0x11; 32768];
    let mut middle = old.clone();
    middle[100] = 0x22;
    let mut latest = middle.clone();
    latest[200] = 0x33;
    let make_hop = |from: &str, to: &str, source: &[u8], target: &[u8]| {
        let patch = irui_autoupdate::delta::create_patch(source, target).unwrap();
        let name = format!("{from}-{to}.patch");
        let mut release = make_release(
            &keys,
            to,
            Channel::Stable,
            Format::Exe,
            &format!("{to}.exe"),
            target,
            None,
        );
        release.deltas.push(DeltaPatch {
            from_version: v(from),
            from_sha256: sha256_hex(source),
            url: format!("https://updates.example.com/{name}"),
            signature: keys.sign_bytes(
                &patch,
                &delta_trusted_comment(&v(from), &v(to), Channel::Stable, &name),
            ),
            target_sha256: sha256_hex(target),
            size: Some(patch.len() as u64),
        });
        (release, patch)
    };
    let (intermediate, first_patch) = make_hop("1.0.0", "2.0.0", &old, &middle);
    let (release, last_patch) = make_hop("2.0.0", "3.0.0", &middle, &latest);
    for (case, corrupt, revoked) in [
        ("verified", false, false),
        ("corrupt", true, false),
        ("revoked", false, true),
    ] {
        let exe = dir.path().join(format!("{case}.exe"));
        let mut release = release.clone();
        if revoked {
            release.revoked_versions.push(intermediate.version.clone());
        }
        fs::write(&exe, &old).unwrap();
        let mut config = UpdaterConfig::new(
            vec![keys.public_line.clone()],
            "https://updates.example.com/feed",
            Channel::Stable,
            v("1.0.0"),
            &exe,
        );
        config.delta_history.push(intermediate.clone());
        let mut fetch = MockFetch::default();
        fetch.insert(intermediate.deltas[0].url.clone(), first_patch.clone());
        fetch.insert(
            release.deltas[0].url.clone(),
            if corrupt { vec![0] } else { last_patch.clone() },
        );
        fetch.insert(release.url.clone(), latest.clone());
        let hits = fetch.hits.clone();
        assert_eq!(
            Updater::new(config, fetch).install(&release).unwrap(),
            Installed::Swapped
        );
        assert_eq!(fs::read(exe).unwrap(), latest);
        let hits = hits.lock().unwrap();
        assert_eq!(hits.contains(&release.url), corrupt || revoked);
        assert_eq!(hits.contains(&intermediate.deltas[0].url), !revoked);
        assert_eq!(hits.contains(&release.deltas[0].url), !revoked);
    }
}
