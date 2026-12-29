//! Sparkle-compatible appcasts for macOS.
//!
//! Reads Sparkle 2 `appcast.xml`, verifies `sparkle:edSignature` (base64 Ed25519
//! over the archive bytes), and parses `CFBundleShortVersionString` from the
//! extracted bundle's XML `Info.plist` so an old signed bundle cannot be
//! advertised as a new version.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ed25519_compact::{PublicKey, Signature};
use quick_xml::events::Event;
use quick_xml::Reader;
use semver::Version;

use crate::manifest::{
    parse_rfc3339_utc, validate_file_name, Channel, Format, ManifestError, Release,
};
use crate::verify::VerifyError;

fn text_of(reader: &mut Reader<&[u8]>, end: &str) -> Result<String, ManifestError> {
    let mut out = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Text(t)) => out.push_str(t.as_ref()),
            Ok(Event::CData(t)) => out.push_str(t.as_ref()),
            Ok(Event::GeneralRef(r)) => {
                let bad = |e: String| ManifestError::Json(format!("appcast: {e}"));
                if let Some(c) = r.resolve_char_ref().map_err(|e| bad(e.to_string()))? {
                    out.push(c);
                } else {
                    let name = r.as_ref();
                    let resolved = quick_xml::escape::resolve_predefined_entity(name)
                        .ok_or_else(|| bad(format!("unknown entity &{name};")))?;
                    out.push_str(resolved);
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == end => return Ok(out.trim().to_owned()),
            Ok(Event::Eof) => return Err(ManifestError::Json("appcast: unexpected end".into())),
            Err(e) => return Err(ManifestError::Json(format!("appcast: {e}"))),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Item {
    version: Option<String>,
    short_version: Option<String>,
    channel: Option<String>,
    notes: Option<String>,
    pub_date: Option<String>,
    url: Option<String>,
    signature: Option<String>,
    minimum_os: Option<String>,
    maximum_os: Option<String>,
    os: Option<String>,
    expires_at: Option<String>,
    rollout_percent: Option<String>,
    min_version: Option<String>,
}

impl Item {
    /// Whether a Mac running `os_version` can run this item. An unknown host
    /// version rules nothing out.
    fn runs_on(&self, os_version: Option<&str>) -> bool {
        if self.os.as_deref().is_some_and(|os| os != "macos") {
            return false;
        }
        let Some(host) = os_version else {
            return true;
        };
        let at_least = self
            .minimum_os
            .as_deref()
            .is_none_or(|min| dotted(host) >= dotted(min));
        let at_most = self
            .maximum_os
            .as_deref()
            .is_none_or(|max| dotted(host) <= dotted(max));
        at_least && at_most
    }

    fn into_release(self) -> Result<Release, ManifestError> {
        let raw = self
            .short_version
            .or(self.version)
            .ok_or_else(|| ManifestError::Json("appcast item has no sparkle:version".into()))?;
        let version = Version::parse(raw.strip_prefix('v').unwrap_or(&raw))
            .map_err(|_| ManifestError::Version(raw.clone()))?;
        let channel = match self.channel {
            None => Channel::Stable,
            Some(c) => c.parse()?,
        };
        let url = self
            .url
            .ok_or_else(|| ManifestError::Json("appcast item has no enclosure url".into()))?;
        if !url.starts_with("https://") {
            return Err(ManifestError::InsecureUrl(url));
        }
        validate_file_name(&url)?;
        let signature = self
            .signature
            .filter(|s| !s.trim().is_empty())
            .ok_or(ManifestError::MissingSignature)?;
        if let Some(ts) = &self.expires_at {
            let _ = parse_rfc3339_utc(ts)?;
        }
        let rollout_percent = match self.rollout_percent {
            Some(raw) => {
                let pct: u8 = raw
                    .trim()
                    .parse()
                    .map_err(|_| ManifestError::Json(format!("appcast rollout_percent: {raw}")))?;
                if !(1..=100).contains(&pct) {
                    return Err(ManifestError::InvalidRolloutPercent(pct));
                }
                Some(pct)
            }
            None => None,
        };
        let min_version = match self.min_version {
            Some(raw) => Some(
                Version::parse(raw.strip_prefix('v').unwrap_or(&raw))
                    .map_err(|_| ManifestError::Version(raw))?,
            ),
            None => None,
        };
        Ok(Release {
            version,
            channel,
            format: Format::App,
            url,
            signature,
            sha256: None,
            notes: self.notes,
            pub_date: self.pub_date,
            expires_at: self.expires_at,
            min_version,
            rollout_percent,
            yanked: false,
            revoked_versions: vec![],
            deltas: vec![],
        })
    }
}

/// `"14.2"` as `[14, 2, 0]`, so versions compare by number.
fn dotted(version: &str) -> [u32; 3] {
    let mut out = [0; 3];
    for (slot, part) in out.iter_mut().zip(version.trim().split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    out
}

/// The running macOS version, from the system's own property list.
fn host_os_version() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    plist_string(&plist, "ProductVersion")
}

/// Parses every `<item>` of a Sparkle `appcast.xml` that this machine can run:
/// items outside `sparkle:minimumSystemVersion`/`maximumSystemVersion`, or for
/// another `sparkle:os`, are skipped.
pub fn parse_appcast(xml: &str) -> Result<Vec<Release>, ManifestError> {
    parse_for_os(xml, host_os_version().as_deref())
}

fn parse_for_os(xml: &str, os_version: Option<&str>) -> Result<Vec<Release>, ManifestError> {
    let mut reader = Reader::from_str(xml);
    let mut releases = Vec::new();
    let mut item: Option<Item> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| ManifestError::Json(format!("appcast: {e}")))?;
        let is_start = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) if e.name().as_ref() == "item" => item = Some(Item::default()),
            Event::End(e) if e.name().as_ref() == "item" => {
                if let Some(done) = item.take() {
                    if done.runs_on(os_version) {
                        releases.push(done.into_release()?);
                    }
                }
            }
            Event::Start(e) | Event::Empty(e) if item.is_some() => {
                let name = e.name().as_ref().to_owned();
                let it = item.as_mut().expect("checked is_some above");
                if name == "enclosure" {
                    for attr in e.attributes().flatten() {
                        let value = attr
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|e| ManifestError::Json(format!("appcast: {e}")))?
                            .into_owned();
                        match attr.key.as_ref() {
                            "url" => it.url = Some(value),
                            "sparkle:edSignature" => it.signature = Some(value),
                            "sparkle:version" => it.version = Some(value),
                            "sparkle:shortVersionString" => it.short_version = Some(value),
                            "sparkle:os" => it.os = Some(value),
                            _ => {}
                        }
                    }
                    continue;
                }
                let target = match name.as_str() {
                    "sparkle:version" => &mut it.version,
                    "sparkle:shortVersionString" => &mut it.short_version,
                    "sparkle:channel" => &mut it.channel,
                    "description" => &mut it.notes,
                    "pubDate" => &mut it.pub_date,
                    "sparkle:minimumSystemVersion" => &mut it.minimum_os,
                    "sparkle:maximumSystemVersion" => &mut it.maximum_os,
                    "sparkle:expiresAt" | "irui:expiresAt" => &mut it.expires_at,
                    "sparkle:rolloutPercent" | "irui:rolloutPercent" => &mut it.rollout_percent,
                    "irui:minVersion" => &mut it.min_version,
                    _ => continue,
                };
                if is_start {
                    *target = Some(text_of(&mut reader, &name)?);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(releases)
}

/// Verifies a `sparkle:edSignature` (base64 Ed25519) over `bytes` with a Sparkle
/// public key (`SUPublicEDKey`, base64 of 32 bytes).
pub fn verify_ed_signature(
    public_key: &str,
    signature: &str,
    bytes: &[u8],
) -> Result<(), VerifyError> {
    let key: [u8; 32] = STANDARD
        .decode(public_key.trim())
        .ok()
        .and_then(|k| k.try_into().ok())
        .ok_or(VerifyError::PublicKey)?;
    let key = PublicKey::from_slice(&key).map_err(|_| VerifyError::PublicKey)?;
    let sig: [u8; 64] = STANDARD
        .decode(signature.trim())
        .ok()
        .and_then(|s| s.try_into().ok())
        .ok_or(VerifyError::SignatureFormat)?;
    let sig = Signature::from_slice(&sig).map_err(|_| VerifyError::SignatureFormat)?;
    key.verify(bytes, &sig)
        .map_err(|_| VerifyError::BadSignature)
}

/// Reads `CFBundleShortVersionString` from an XML `Info.plist`.
pub fn bundle_short_version(info_plist: &str) -> Option<String> {
    plist_string(info_plist, "CFBundleShortVersionString")
}

/// The `<string>` following `<key>wanted</key>` in an XML property list.
fn plist_string(plist: &str, wanted: &str) -> Option<String> {
    let mut reader = Reader::from_str(plist);
    let mut last_key = None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) if e.name().as_ref() == "key" => {
                last_key = text_of(&mut reader, "key").ok();
            }
            Event::Start(e) if e.name().as_ref() == "string" => {
                let value = text_of(&mut reader, "string").ok()?;
                if last_key.as_deref() == Some(wanted) {
                    return Some(value);
                }
                last_key = None;
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Demo</title>
    <item>
      <title>1.2.0</title>
      <pubDate>Fri, 18 Dec 2026 21:00:00 +0000</pubDate>
      <sparkle:version>1.2.0</sparkle:version>
      <sparkle:shortVersionString>1.2.0</sparkle:shortVersionString>
      <description><![CDATA[<p>Fixes</p>]]></description>
      <enclosure url="https://x/Demo.app.tar.gz" length="10" type="application/octet-stream" sparkle:edSignature="c2ln"/>
    </item>
    <item>
      <sparkle:version>2.0.0-beta.1</sparkle:version>
      <sparkle:channel>beta</sparkle:channel>
      <enclosure url="https://x/Demo-beta.app.tar.gz" length="10" sparkle:edSignature="c2ln"/>
    </item>
  </channel>
</rss>"#;

    #[test]
    fn skips_items_this_os_cannot_run() {
        let cast = CAST.replace(
            "<sparkle:version>1.2.0</sparkle:version>",
            "<sparkle:version>1.2.0</sparkle:version>\
             <sparkle:minimumSystemVersion>14.2</sparkle:minimumSystemVersion>",
        );
        assert_eq!(parse_for_os(&cast, Some("13.6.1")).unwrap().len(), 1);
        assert_eq!(parse_for_os(&cast, Some("14.2")).unwrap().len(), 2);
        assert_eq!(parse_for_os(&cast, None).unwrap().len(), 2);
    }

    #[test]
    fn parses_items_channels_and_plist() {
        let rs = parse_appcast(CAST).unwrap();
        assert_eq!(rs.len(), 2);
        assert_eq!(rs[0].version, Version::new(1, 2, 0));
        assert_eq!(rs[0].channel, Channel::Stable);
        assert_eq!(rs[1].channel, Channel::Beta);
        let plist = r#"<?xml version="1.0"?><plist version="1.0"><dict>
            <key>CFBundleShortVersionString</key><string>1.2.0</string>
        </dict></plist>"#;
        assert_eq!(bundle_short_version(plist).as_deref(), Some("1.2.0"));
    }

    #[test]
    fn parses_expiry_rollout_and_min_version() {
        let cast = CAST.replace(
            "<sparkle:version>1.2.0</sparkle:version>",
            "<sparkle:version>1.2.0</sparkle:version>\
             <irui:expiresAt>2027-06-01T00:00:00Z</irui:expiresAt>\
             <irui:rolloutPercent>40</irui:rolloutPercent>\
             <irui:minVersion>1.0.0</irui:minVersion>",
        );
        let rs = parse_appcast(&cast).unwrap();
        assert_eq!(rs[0].expires_at.as_deref(), Some("2027-06-01T00:00:00Z"));
        assert_eq!(rs[0].rollout_percent, Some(40));
        assert_eq!(rs[0].min_version, Some(Version::new(1, 0, 0)));

        let bad_rollout = CAST.replace(
            "<sparkle:version>1.2.0</sparkle:version>",
            "<sparkle:version>1.2.0</sparkle:version><irui:rolloutPercent>0</irui:rolloutPercent>",
        );
        assert_eq!(
            parse_appcast(&bad_rollout),
            Err(ManifestError::InvalidRolloutPercent(0))
        );
    }
}
