//! Remember app state between runs: settings, window layout, recent files.
//!
//! [`Store`] keeps one JSON file per key in the platform's config folder and
//! writes it atomically (temp file, flush, rename), so a crash mid-save
//! leaves the old file intact. On Windows, publication retries briefly when
//! another handle blocks replacement. A save whose content did not change
//! since the last load or save is skipped, so calling [`Store::save`] after
//! every `update` costs a serialisation and no disk write.
//!
//! ```no_run
//! use irui::persist::Store;
//! # #[derive(Default, serde::Serialize, serde::Deserialize)]
//! # struct Settings { dark: bool, recent: Vec<String> }
//!
//! let mut store = Store::new("my-app").expect("config folder");
//! let mut settings: Settings = store.load_or_default("settings").expect("load settings");
//! settings.dark = true;
//! store.save("settings", &settings).expect("save");
//! ```
//!
//! Folders: `%APPDATA%\<app>` on Windows, `~/Library/Application Support/<app>`
//! on macOS, `$XDG_CONFIG_HOME/<app>` (or `~/.config/<app>`) elsewhere.
//! `IRUI_CONFIG_DIR` overrides all of them, which tests and portable
//! installs use. Enable with the `persist` feature; your types need
//! `serde::Serialize` / `Deserialize`.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A load or save failure, with the file it concerns.
#[derive(Debug)]
pub enum PersistError {
    /// Reading or writing the file failed.
    Io(PathBuf, std::io::Error),
    /// The file is not valid JSON for the type, or the value cannot be
    /// serialised.
    Format(PathBuf, serde_json::Error),
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            PersistError::Format(p, e) => write!(f, "{}: {e}", p.display()),
        }
    }
}

impl std::error::Error for PersistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PersistError::Io(_, e) => Some(e),
            PersistError::Format(_, e) => Some(e),
        }
    }
}

/// The config folder for `app` on this platform (see the module docs), or
/// `None` when the environment names none.
pub fn config_dir(app: &str) -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(d) = env("IRUI_CONFIG_DIR") {
        return Some(d.join(app));
    }
    let base = if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    };
    base.map(|b| b.join(app))
}

/// Size and modification time, to notice a file changed behind the store.
type Stamp = (u64, SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// What the store knows is on disk for one key.
#[derive(Debug, Clone)]
struct Saved {
    bytes: Vec<u8>,
    stamp: Option<Stamp>,
}

/// A folder of JSON documents, one per key.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    saved: HashMap<String, Saved>,
}

impl Store {
    /// The store for `app` in the platform config folder. Fails only when
    /// no folder can be named (no `HOME`/`APPDATA`); the folder itself is
    /// created on the first save.
    pub fn new(app: &str) -> std::io::Result<Self> {
        check_key(app);
        config_dir(app).map(Self::at).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no config folder: set HOME, APPDATA or IRUI_CONFIG_DIR",
            )
        })
    }

    /// A store in `dir`.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            saved: HashMap::new(),
        }
    }

    /// The folder this store uses.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file that holds `key`.
    pub fn path(&self, key: &str) -> PathBuf {
        check_key(key);
        self.dir.join(format!("{key}.json"))
    }

    /// Load `key`. `Ok(None)` when it was never saved.
    pub fn load<T: DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, PersistError> {
        self.load_inner(key, false)
    }

    fn load_inner<T: DeserializeOwned>(
        &mut self,
        key: &str,
        recover: bool,
    ) -> Result<Option<T>, PersistError> {
        let path = self.path(key);
        // Before the read, so a write in between shows up as a change.
        let stamp = stamp(&path);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.saved.remove(key);
                return Ok(None);
            }
            Err(e) => return Err(PersistError::Io(path, e)),
        };
        match serde_json::from_slice(&bytes) {
            Ok(value) => {
                self.saved.insert(key.to_owned(), Saved { bytes, stamp });
                Ok(Some(value))
            }
            Err(_) if recover => {
                backup_corrupt(&path, &bytes).map_err(|e| PersistError::Io(path, e))?;
                self.saved.remove(key);
                Ok(None)
            }
            Err(e) => Err(PersistError::Format(path, e)),
        }
    }

    /// Load `key`, or use `T::default()` when it was never saved or cannot be decoded.
    /// Before recovering, copy the original bytes to `<key>.json.bad` (or a numbered
    /// backup) without replacing a previous backup. The original stays in place until
    /// a save. Returns read and backup errors so the caller can choose how to proceed.
    pub fn load_or_default<T: DeserializeOwned + Default>(
        &mut self,
        key: &str,
    ) -> Result<T, PersistError> {
        self.load_inner(key, true).map(Option::unwrap_or_default)
    }

    /// Save `value` under `key`. Returns `Ok(false)` without writing when the
    /// JSON equals what was last loaded or saved for `key` and the file has
    /// not been changed or deleted since.
    pub fn save<T: Serialize + ?Sized>(
        &mut self,
        key: &str,
        value: &T,
    ) -> Result<bool, PersistError> {
        let path = self.path(key);
        let mut bytes =
            serde_json::to_vec_pretty(value).map_err(|e| PersistError::Format(path.clone(), e))?;
        bytes.push(b'\n');
        let unchanged = self.saved.get(key).is_some_and(|saved| {
            saved.bytes == bytes && saved.stamp.is_some() && saved.stamp == stamp(&path)
        });
        if unchanged {
            return Ok(false);
        }
        write_atomic(&path, &bytes).map_err(|e| PersistError::Io(path.clone(), e))?;
        let stamp = stamp(&path);
        self.saved.insert(key.to_owned(), Saved { bytes, stamp });
        Ok(true)
    }

    /// Save `value` wrapped in a `$schema_version` envelope so future loads can
    /// migrate older formats cleanly.
    pub fn save_versioned<T: Serialize + ?Sized>(
        &mut self,
        key: &str,
        version: u32,
        value: &T,
    ) -> Result<bool, PersistError> {
        #[derive(Serialize)]
        struct Envelope<'a, V: ?Sized> {
            #[serde(rename = "$schema_version")]
            version: u32,
            data: &'a V,
        }
        self.save(
            key,
            &Envelope {
                version,
                data: value,
            },
        )
    }

    /// Load a schema-versioned document saved with [`save_versioned`](Self::save_versioned).
    ///
    /// - Returns `Ok(None)` when the file does not exist.
    /// - Deserializes `data` directly when `$schema_version == current_version`.
    /// - Calls `migrate(found_version, raw_value)` for older versions (passing `0`
    ///   for unversioned legacy JSON files).
    /// - Returns an error when the file has a newer version than `current_version`.
    pub fn load_versioned<T: DeserializeOwned>(
        &mut self,
        key: &str,
        current_version: u32,
        migrate: impl FnOnce(u32, serde_json::Value) -> Result<T, PersistError>,
    ) -> Result<Option<T>, PersistError> {
        let Some(raw) = self.load::<serde_json::Value>(key)? else {
            return Ok(None);
        };
        let path = self.path(key);
        let found = match raw.get("$schema_version") {
            None => None,
            Some(v) => {
                let n = v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| {
                        PersistError::Io(
                            path.clone(),
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("invalid $schema_version: {v}"),
                            ),
                        )
                    })?;
                Some(n)
            }
        };
        match found {
            Some(v) if v > current_version => Err(PersistError::Io(
                path,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("schema version {v} is newer than supported version {current_version}"),
                ),
            )),
            Some(v) if v == current_version => {
                let data = raw.get("data").cloned().unwrap_or(serde_json::Value::Null);
                serde_json::from_value(data)
                    .map(Some)
                    .map_err(|e| PersistError::Format(path, e))
            }
            Some(v) => {
                let data = raw.get("data").cloned().unwrap_or(raw);
                migrate(v, data).map(Some)
            }
            None => migrate(0, raw).map(Some),
        }
    }

    /// Delete `key`'s file. Returns whether it existed.
    pub fn remove(&mut self, key: &str) -> Result<bool, PersistError> {
        let path = self.path(key);
        self.saved.remove(key);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(PersistError::Io(path, e)),
        }
    }
}

fn check_key(key: &str) {
    assert!(
        !key.is_empty()
            && !key.starts_with('.')
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "persist key {key:?}: use ASCII letters, digits, '_', '-' and '.'"
    );
}

fn temporary_write(path: &Path, bytes: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Close the temp handle before publishing it, so Windows can replace it again.
    let temp = temporary_write(path, bytes)?.into_temp_path();
    #[cfg(windows)]
    let temp = {
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const RETRY_DELAYS_MS: [u64; 6] = [5, 10, 20, 40, 80, 160];

        let mut temp = temp;
        for delay in RETRY_DELAYS_MS {
            match temp.persist(path) {
                Ok(()) => return Ok(()),
                Err(e)
                    if matches!(
                        e.error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    // Replacement can fail while another writer or reader holds the target.
                    temp = e.path;
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                Err(e) => return Err(e.error),
            }
        }
        temp
    };
    temp.persist(path)?;
    Ok(())
}

fn backup_corrupt(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temp = temporary_write(path, bytes)?.into_temp_path();
    let mut index = 0;
    loop {
        let backup = if index == 0 {
            path.with_extension("json.bad")
        } else {
            path.with_extension(format!("json.bad.{index}"))
        };
        match temp.persist_noclobber(&backup) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if std::fs::read(&backup).is_ok_and(|previous| previous == bytes) {
                    return Ok(());
                }
                temp = e.path;
                index += 1;
            }
            Err(e) => return Err(e.error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Settings {
        dark: bool,
        zoom: f32,
        recent: Vec<String>,
    }

    #[test]
    fn roundtrip_and_skip_unchanged() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let mut s = Store::at(dir);
        assert_eq!(s.load::<Settings>("settings").unwrap(), None);
        let mut v = Settings {
            dark: true,
            zoom: 1.25,
            recent: vec!["a.txt".into()],
        };
        assert!(s.save("settings", &v).unwrap());
        assert!(!s.save("settings", &v).unwrap(), "unchanged: no write");
        v.zoom = 2.0;
        assert!(s.save("settings", &v).unwrap());
        // A fresh store reads it back and knows it is current.
        let mut s2 = Store::at(dir);
        assert_eq!(s2.load::<Settings>("settings").unwrap(), Some(v));
        let same: Settings = Store::at(dir).load_or_default("settings").unwrap();
        assert!(!s2.save("settings", &same).unwrap());
        assert!(std::fs::read_dir(dir)
            .unwrap()
            .all(|e| { !e.unwrap().file_name().to_string_lossy().contains(".tmp") }));
        assert!(s2.remove("settings").unwrap() && !s2.remove("settings").unwrap());
    }

    #[test]
    fn save_restores_a_file_changed_or_deleted_behind_the_store() {
        let scratch = tempfile::tempdir().unwrap();
        let mut s = Store::at(scratch.path());
        assert!(s.save("k", "value").unwrap());
        std::fs::remove_file(s.path("k")).unwrap();
        assert!(s.save("k", "value").unwrap(), "deleted: write again");
        std::fs::write(s.path("k"), "\"someone else\"\n").unwrap();
        assert!(s.save("k", "value").unwrap(), "edited: write again");
        assert_eq!(s.load::<String>("k").unwrap().as_deref(), Some("value"));
    }

    #[test]
    fn corrupt_file_is_kept_aside() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        std::fs::write(dir.join("settings.json"), "{ not json").unwrap();
        let mut s = Store::at(dir);
        assert!(matches!(
            s.load::<Settings>("settings"),
            Err(PersistError::Format(..))
        ));
        let previous = dir.join("settings.json.bad");
        std::fs::write(&previous, "previous backup").unwrap();
        let v: Settings = s.load_or_default("settings").unwrap();
        assert_eq!(v, Settings::default());
        assert_eq!(
            std::fs::read_to_string(s.path("settings")).unwrap(),
            "{ not json"
        );
        assert!(s.save("settings", &v).unwrap());
        assert_eq!(
            std::fs::read_to_string(previous).unwrap(),
            "previous backup"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("settings.json.bad.1")).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn separate_writers_commit_complete_json() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let barrier = std::sync::Barrier::new(2);
        let values = ["a".repeat(64 * 1024), "b".repeat(64 * 1024)];
        std::thread::scope(|scope| {
            for value in &values {
                let barrier = &barrier;
                scope.spawn(move || {
                    let mut store = Store::at(dir);
                    barrier.wait();
                    assert!(store.save("shared", value).unwrap());
                });
            }
        });
        let value = Store::at(dir).load::<String>("shared").unwrap().unwrap();
        assert!(values.contains(&value));
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn retries_atomic_save_while_reader_blocks_replacement() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        let scratch = tempfile::tempdir().unwrap();
        let mut store = Store::at(scratch.path());
        assert!(store.save("shared", "old").unwrap());
        let path = store.path("shared");
        const FILE_SHARE_READ: u32 = 1;
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        assert!(matches!(
            store.save("shared", "blocked"),
            Err(PersistError::Io(..))
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"old\"\n");

        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(reader);
            });
            assert!(store.save("shared", "new").unwrap());
        });

        assert_eq!(
            store.load::<String>("shared").unwrap().as_deref(),
            Some("new")
        );
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 1);
    }

    #[test]
    #[should_panic(expected = "persist key")]
    fn keys_cannot_escape_the_folder() {
        Store::at("x").path("../etc/passwd");
    }

    #[test]
    fn config_dir_names_the_app() {
        // Whatever the platform, the app name is the last component.
        if let Some(d) = config_dir("irui-test") {
            assert_eq!(d.file_name().unwrap(), "irui-test");
        }
    }

    #[test]
    fn versioned_store_round_trips_migrates_and_rejects_future_schema() {
        #[derive(Debug, PartialEq, Serialize, serde::Deserialize)]
        struct V2 {
            name: String,
            count: u32,
        }
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::at(dir.path());
        assert_eq!(
            store
                .load_versioned::<V2>("cfg", 2, |_, _| panic!("no file"))
                .unwrap(),
            None
        );
        // Save v1 and migrate to v2.
        store
            .save_versioned("cfg", 1, &serde_json::json!({"name": "irui"}))
            .unwrap();
        let migrated = store
            .load_versioned("cfg", 2, |v, val| {
                assert_eq!(v, 1);
                Ok(V2 {
                    name: val["name"].as_str().unwrap().to_owned(),
                    count: 10,
                })
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            migrated,
            V2 {
                name: "irui".into(),
                count: 10,
            }
        );
        // Save v2 and load directly without calling migrate.
        store.save_versioned("cfg", 2, &migrated).unwrap();
        let loaded = store
            .load_versioned::<V2>("cfg", 2, |_, _| panic!("should not migrate"))
            .unwrap()
            .unwrap();
        assert_eq!(loaded, migrated);
        // Future version (v3) is rejected.
        store
            .save_versioned("cfg", 3, &serde_json::json!({}))
            .unwrap();
        assert!(store
            .load_versioned::<V2>("cfg", 2, |_, _| panic!("should reject"))
            .is_err());
    }
}
