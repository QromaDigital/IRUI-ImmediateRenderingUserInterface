//! macOS Sparkle 2 `appcast.xml` generation and Ed25519 signing.

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ed25519_compact::{KeyPair, Seed};
use irui_autoupdate::Channel;
use semver::Version;

#[derive(Debug, thiserror::Error)]
pub enum AppcastError {
    #[error("invalid Sparkle private key (expected 32-byte base64 Ed25519 seed)")]
    KeyFormat,
    #[error("could not archive {path}: {message}")]
    Archive { path: PathBuf, message: String },
    #[error("appcast {path} is missing a </channel> closing tag")]
    MalformedAppcast { path: PathBuf },
}

pub fn sparkle_keygen() -> (String, String) {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("OS RNG available");
    let kp = KeyPair::from_seed(Seed::new(seed));
    let public = STANDARD.encode(kp.pk.as_ref());
    (STANDARD.encode(seed), public)
}

pub fn load_sparkle_key(seed_b64: &str) -> Result<KeyPair, AppcastError> {
    let raw: [u8; 32] = STANDARD
        .decode(seed_b64.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(AppcastError::KeyFormat)?;
    Ok(KeyPair::from_seed(Seed::new(raw)))
}

pub fn ed_signature(key: &KeyPair, bytes: &[u8]) -> String {
    STANDARD.encode(key.sk.sign(bytes, None).as_ref())
}

pub fn archive_app(app_dir: &Path) -> Result<PathBuf, AppcastError> {
    let name = app_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| AppcastError::Archive {
            path: app_dir.to_path_buf(),
            message: "expected a .app directory".into(),
        })?;
    let out = app_dir.with_file_name(format!("{name}.tar.gz"));
    let file = fs::File::create(&out).map_err(|e| AppcastError::Archive {
        path: out.clone(),
        message: e.to_string(),
    })?;
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.append_dir_all(name, app_dir)
        .map_err(|e| AppcastError::Archive {
            path: app_dir.to_path_buf(),
            message: e.to_string(),
        })?;
    let gz = tar.into_inner().map_err(|e| AppcastError::Archive {
        path: out.clone(),
        message: e.to_string(),
    })?;
    gz.finish().map_err(|e| AppcastError::Archive {
        path: out.clone(),
        message: e.to_string(),
    })?;
    Ok(out)
}

pub struct Item<'a> {
    pub version: &'a Version,
    pub channel: Channel,
    pub url: &'a str,
    pub length: usize,
    pub signature: &'a str,
    pub notes: Option<&'a str>,
    pub pub_date: Option<&'a str>,
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn item_xml(item: &Item<'_>) -> String {
    let mut xml = String::from("    <item>\n");
    xml.push_str(&format!("      <title>{}</title>\n", item.version));
    if let Some(date) = item.pub_date {
        xml.push_str(&format!("      <pubDate>{}</pubDate>\n", xml_escape(date)));
    }
    xml.push_str(&format!(
        "      <sparkle:version>{}</sparkle:version>\n",
        item.version
    ));
    xml.push_str(&format!(
        "      <sparkle:shortVersionString>{}</sparkle:shortVersionString>\n",
        item.version
    ));
    if item.channel != Channel::Stable {
        xml.push_str(&format!(
            "      <sparkle:channel>{}</sparkle:channel>\n",
            item.channel
        ));
    }
    if let Some(notes) = item.notes {
        xml.push_str(&format!(
            "      <description>{}</description>\n",
            xml_escape(notes)
        ));
    }
    xml.push_str(&format!(
        "      <enclosure url=\"{}\" length=\"{}\" type=\"application/octet-stream\" sparkle:edSignature=\"{}\"/>\n",
        xml_escape(item.url),
        item.length,
        xml_escape(item.signature)
    ));
    xml.push_str("    </item>\n");
    xml
}

pub fn add_item(
    existing: Option<&str>,
    path: &Path,
    title: &str,
    item: &str,
) -> Result<String, AppcastError> {
    match existing {
        None => Ok(format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<rss version=\"2.0\" xmlns:sparkle=\"http://www.andymatuschak.org/xml-namespaces/sparkle\">\n  <channel>\n    <title>{}</title>\n{item}  </channel>\n</rss>\n",
            xml_escape(title)
        )),
        Some(text) => {
            let idx = text
                .rfind("</channel>")
                .ok_or_else(|| AppcastError::MalformedAppcast {
                    path: path.to_path_buf(),
                })?;
            let mut out = String::with_capacity(text.len() + item.len());
            out.push_str(&text[..idx]);
            out.push_str(item);
            out.push_str(&text[idx..]);
            Ok(out)
        }
    }
}
