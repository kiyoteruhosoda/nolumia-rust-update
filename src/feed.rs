//! The release list (`releases.win.json`) and fetching from the feed.

use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Feed, io_err};

/// The release list file in the feed folder.
pub const RELEASES_FILE: &str = "releases.win.json";

/// One entry of `releases.win.json`, as Velopack writes and reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Asset {
    pub package_id: String,
    pub version: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub file_name: String,
    #[serde(rename = "SHA1", default, skip_serializing_if = "String::is_empty")]
    pub sha1: String,
    #[serde(rename = "SHA256", default)]
    pub sha256: String,
    pub size: u64,
    /// What changed in this version, as Markdown. Velopack's field of the same name, so copies with
    /// Velopack inside read the list as before.
    #[serde(rename = "NotesMarkdown", default, skip_serializing_if = "String::is_empty")]
    pub notes_markdown: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ReleaseList {
    pub assets: Vec<Asset>,
}

/// A newer version found in the feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub file_name: String,
    pub sha256: String,
    pub size: u64,
    /// What changed in this version (Markdown), empty when the feed says nothing.
    pub notes: String,
}

/// The newest full package of `id` that is newer than `current`, if any.
pub fn newest(list: &ReleaseList, id: &str, current: &str) -> Result<Option<Release>, Error> {
    let current =
        semver::Version::parse(current).map_err(|e| Error::Feed(format!("installed version {current}: {e}")))?;
    let mut best: Option<(semver::Version, &Asset)> = None;
    for asset in &list.assets {
        if !asset.package_id.eq_ignore_ascii_case(id) || !asset.kind.eq_ignore_ascii_case("Full") {
            continue;
        }
        let Ok(version) = semver::Version::parse(&asset.version) else {
            continue;
        };
        if version > current && best.as_ref().is_none_or(|(b, _)| version > *b) {
            best = Some((version, asset));
        }
    }
    let Some((_, asset)) = best else {
        return Ok(None);
    };
    if asset.sha256.len() != 64 || asset.file_name.contains(['/', '\\']) || asset.file_name.contains("..") {
        return Err(Error::Feed(format!("entry for {} is not usable", asset.version)));
    }
    Ok(Some(Release {
        version: asset.version.clone(),
        file_name: asset.file_name.clone(),
        sha256: asset.sha256.to_ascii_lowercase(),
        size: asset.size,
        notes: asset.notes_markdown.clone(),
    }))
}

fn agent(feed: &Feed) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(feed.timeout))
        .build()
        .into()
}

fn get(feed: &Feed, file: &str) -> Result<ureq::http::Response<ureq::Body>, Error> {
    let url = format!("{}{file}", feed.url);
    let mut req = agent(feed).get(&url);
    for (name, value) in &feed.headers {
        req = req.header(name.as_str(), value.as_str());
    }
    req.call().map_err(|e| Error::Http(format!("{file}: {e}")))
}

/// Reads the release list from the feed.
pub fn fetch_list(feed: &Feed) -> Result<ReleaseList, Error> {
    let text = get(feed, RELEASES_FILE)?
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| Error::Http(format!("{RELEASES_FILE}: {e}")))?;
    serde_json::from_str(&text).map_err(|e| Error::Feed(e.to_string()))
}

/// Downloads the package of `release` to `to`, checking its size and SHA-256.
pub fn fetch_package(feed: &Feed, release: &Release, to: &Path) -> Result<(), Error> {
    let mut response = get(feed, &release.file_name)?;
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(release.size.saturating_add(1))
        .reader();
    let mut out = std::fs::File::create(to).map_err(io_err(to))?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Error::Http(format!("{}: {e}", release.file_name)))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(io_err(to))?;
        size += n as u64;
    }
    out.sync_all().map_err(io_err(to))?;
    verify(release, size, &hex(&hasher.finalize()))
}

pub(crate) fn verify(release: &Release, size: u64, sha256: &str) -> Result<(), Error> {
    if size != release.size {
        return Err(Error::Mismatch(format!("{} bytes, expected {}", size, release.size)));
    }
    if !sha256.eq_ignore_ascii_case(&release.sha256) {
        return Err(Error::Mismatch(format!(
            "SHA-256 {sha256}, expected {}",
            release.sha256
        )));
    }
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{"Assets":[
      {"PackageId":"RustEdit","Version":"0.4.459","Type":"Full","FileName":"RustEdit-0.4.459-full.nupkg","SHA1":"03FB","SHA256":"9119962A484BF47D92E48BDAD2694CD0A93CB2EE23F5DDA169C5DD6B4FC91646","Size":11177068},
      {"PackageId":"RustEdit","Version":"0.4.470","Type":"Delta","FileName":"RustEdit-0.4.470-delta.nupkg","SHA256":"","Size":1},
      {"PackageId":"Other","Version":"9.0.0","Type":"Full","FileName":"Other-9.0.0-full.nupkg","SHA256":"","Size":1}
    ]}"#;

    fn list() -> ReleaseList {
        serde_json::from_str(LIST).expect("parses")
    }

    #[test]
    fn finds_the_newer_full_package_of_this_app() {
        let found = newest(&list(), "RustEdit", "0.4.400").expect("ok").expect("found");
        assert_eq!(found.version, "0.4.459");
        assert_eq!(found.file_name, "RustEdit-0.4.459-full.nupkg");
        assert_eq!(found.size, 11_177_068);
        assert_eq!(&found.sha256[..4], "9119");
    }

    #[test]
    fn carries_the_release_notes_and_reads_a_list_without_them() {
        let mut l = list();
        l.assets[0].notes_markdown = "- Faster search\n- 検索が速くなりました".into();
        let found = newest(&l, "RustEdit", "0.4.400").expect("ok").expect("found");
        assert_eq!(found.notes, "- Faster search\n- 検索が速くなりました");
        let json = serde_json::to_string(&l).expect("json");
        assert!(json.contains("\"NotesMarkdown\""), "{json}");
        // A list written before notes existed still reads, with none.
        let found = newest(&list(), "RustEdit", "0.4.400").expect("ok").expect("found");
        assert_eq!(found.notes, "");
    }

    #[test]
    fn nothing_when_up_to_date() {
        assert_eq!(newest(&list(), "RustEdit", "0.4.459").expect("ok"), None);
        assert_eq!(newest(&list(), "RustEdit", "0.5.0").expect("ok"), None);
    }

    #[test]
    fn refuses_a_file_name_with_a_path() {
        let mut l = list();
        l.assets[0].file_name = "../x.nupkg".into();
        assert!(newest(&l, "RustEdit", "0.1.0").is_err());
    }

    #[test]
    fn verify_checks_size_and_hash() {
        let r = Release {
            version: "1.0.0".into(),
            file_name: "a".into(),
            sha256: "ab".repeat(32),
            size: 3,
            notes: String::new(),
        };
        assert!(verify(&r, 3, &"AB".repeat(32)).is_ok());
        assert!(matches!(verify(&r, 4, &"ab".repeat(32)), Err(Error::Mismatch(_))));
        assert!(matches!(verify(&r, 3, &"cd".repeat(32)), Err(Error::Mismatch(_))));
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
    }
}
