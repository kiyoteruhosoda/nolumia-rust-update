//! Packing a release in CI (feature `pack`, binary `nolumia-pack`).
//!
//! From a folder of app files it writes, into the output folder:
//!
//! - `<Id>-<version>-full.nupkg` and `releases.win.json` (and the older `RELEASES`) for the feed:
//!   the same shape as Velopack's, so copies with Velopack inside still update to it;
//! - `<Id>-<version>-win-Portable.zip`: the app in a folder `<Id>\`, run from anywhere;
//! - `<Id>-<version>-win-Setup.zip`: the same plus `Setup.cmd`, which installs it into this PC.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha1::Sha1;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

use crate::feed::{Asset, RELEASES_FILE, ReleaseList, hex};
use crate::layout::{MANIFEST_FILE, STATE_DIR};
use crate::manifest::Manifest;
use crate::{Error, install, io_err};

/// What to pack.
#[derive(Clone, Debug)]
pub struct PackSpec {
    pub manifest: Manifest,
    /// The app's files, as they are to be laid out next to the exe.
    pub dir: PathBuf,
    pub out: PathBuf,
    /// What changed in this version (Markdown), shown by the app before it updates. May be empty.
    pub notes: String,
}

/// The files written, by role.
#[derive(Debug)]
pub struct Packed {
    pub nupkg: PathBuf,
    pub releases: PathBuf,
    pub portable: PathBuf,
    pub setup: PathBuf,
}

pub fn pack(spec: &PackSpec) -> Result<Packed, Error> {
    let m = &spec.manifest;
    if semver::Version::parse(&m.version).is_err() {
        return Err(Error::Package(format!("version {} is not x.y.z", m.version)));
    }
    if !spec.dir.join(&m.main_exe).is_file() {
        return Err(Error::Package(format!(
            "{} is not in {}",
            m.main_exe,
            spec.dir.display()
        )));
    }
    std::fs::create_dir_all(&spec.out).map_err(io_err(&spec.out))?;
    let files = app_files(&spec.dir)?;
    let xml = m.to_xml();

    let nupkg = spec.out.join(format!("{}-{}-full.nupkg", m.id, m.version));
    write_zip(&nupkg, |zip| {
        add_bytes(zip, &format!("{}.nuspec", m.id), xml.as_bytes())?;
        add_tree(zip, &spec.dir, &files, "lib/app/")?;
        add_bytes(zip, &format!("lib/app/{MANIFEST_FILE}"), xml.as_bytes())
    })?;

    let portable = spec.out.join(format!("{}-{}-win-Portable.zip", m.id, m.version));
    let folder = format!("{}/", m.id);
    write_zip(&portable, |zip| {
        add_tree(zip, &spec.dir, &files, &folder)?;
        add_bytes(zip, &format!("{folder}{MANIFEST_FILE}"), xml.as_bytes())
    })?;

    let setup = spec.out.join(format!("{}-{}-win-Setup.zip", m.id, m.version));
    let script = format!(
        "@echo off\r\nrem Installs {title} into this PC (Start menu, desktop, Settings > Apps).\r\n\
         start \"\" \"%~dp0{id}\\{exe}\" {arg}\r\n",
        title = m.title,
        id = m.id,
        exe = m.main_exe,
        arg = install::INSTALL_ARG,
    );
    write_zip(&setup, |zip| {
        add_bytes(zip, "Setup.cmd", script.as_bytes())?;
        add_tree(zip, &spec.dir, &files, &folder)?;
        add_bytes(zip, &format!("{folder}{MANIFEST_FILE}"), xml.as_bytes())
    })?;

    let releases = write_release_lists(&spec.out, m, &nupkg, &spec.notes)?;
    Ok(Packed {
        nupkg,
        releases,
        portable,
        setup,
    })
}

/// `releases.win.json` (read by this library and by Velopack) and `RELEASES` (older Velopack).
fn write_release_lists(out: &Path, m: &Manifest, nupkg: &Path, notes: &str) -> Result<PathBuf, Error> {
    let (sha1, sha256, size) = hashes(nupkg)?;
    let file_name = nupkg
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let list = ReleaseList {
        assets: vec![Asset {
            package_id: m.id.clone(),
            version: m.version.clone(),
            kind: "Full".into(),
            file_name: file_name.clone(),
            sha1: sha1.to_ascii_uppercase(),
            sha256: sha256.to_ascii_uppercase(),
            size,
            notes_markdown: notes.to_string(),
        }],
    };
    let releases = out.join(RELEASES_FILE);
    let json = serde_json::to_string(&list).map_err(|e| Error::Feed(e.to_string()))?;
    std::fs::write(&releases, json).map_err(io_err(&releases))?;
    let legacy = out.join("RELEASES");
    let line = format!("{} {file_name} {size}", sha1.to_ascii_uppercase());
    std::fs::write(&legacy, line).map_err(io_err(&legacy))?;
    Ok(releases)
}

fn hashes(path: &Path) -> Result<(String, String, u64), Error> {
    let mut f = std::fs::File::open(path).map_err(io_err(path))?;
    let mut sha1_hasher = Sha1::new();
    let mut sha256_hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(io_err(path))?;
        if n == 0 {
            break;
        }
        sha1_hasher.update(&buf[..n]);
        sha256_hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hex(&sha1_hasher.finalize()), hex(&sha256_hasher.finalize()), size))
}

/// The files under `dir`, relative with `/`, sorted; without a manifest or updater state that
/// might be lying there.
fn app_files(dir: &Path) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let here = dir.join(&rel);
        for entry in std::fs::read_dir(&here).map_err(io_err(&here))? {
            let entry = entry.map_err(io_err(&here))?;
            let name = entry.file_name();
            if name == STATE_DIR || (rel.as_os_str().is_empty() && name == MANIFEST_FILE) {
                continue;
            }
            let child = rel.join(&name);
            if entry.file_type().map_err(io_err(entry.path()))?.is_dir() {
                stack.push(child);
            } else {
                let parts: Vec<String> = child.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                out.push(parts.join("/"));
            }
        }
    }
    out.sort();
    Ok(out)
}

type Zip = zip::ZipWriter<std::fs::File>;

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
}

fn write_zip(path: &Path, fill: impl FnOnce(&mut Zip) -> Result<(), Error>) -> Result<(), Error> {
    let out = std::fs::File::create(path).map_err(io_err(path))?;
    let mut zip = zip::ZipWriter::new(out);
    fill(&mut zip)?;
    zip.finish().map_err(|e| Error::Package(e.to_string()))?;
    Ok(())
}

fn add_bytes(zip: &mut Zip, name: &str, data: &[u8]) -> Result<(), Error> {
    zip.start_file(name, options())
        .map_err(|e| Error::Package(e.to_string()))?;
    zip.write_all(data).map_err(io_err(name))
}

fn add_tree(zip: &mut Zip, dir: &Path, files: &[String], prefix: &str) -> Result<(), Error> {
    for rel in files {
        let path = dir.join(rel);
        zip.start_file(format!("{prefix}{rel}"), options())
            .map_err(|e| Error::Package(e.to_string()))?;
        let mut f = std::fs::File::open(&path).map_err(io_err(&path))?;
        std::io::copy(&mut f, zip).map_err(io_err(&path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::newest;
    use crate::layout::Installation;
    use crate::layout::tests::{installed, manifest};

    fn spec(root: &Path, version: &str) -> PackSpec {
        let dir = root.join(format!("app-{version}"));
        std::fs::create_dir_all(dir.join("docs")).expect("mkdir");
        std::fs::write(dir.join("demo.exe"), format!("exe {version}")).expect("write");
        std::fs::write(dir.join("docs/readme.md"), "doc").expect("write");
        PackSpec {
            manifest: manifest(version),
            dir,
            out: root.join(format!("out-{version}")),
            notes: format!("- Version {version}"),
        }
    }

    fn names(path: &Path) -> Vec<String> {
        let zip = zip::ZipArchive::new(std::fs::File::open(path).expect("open")).expect("zip");
        let mut v: Vec<String> = zip.file_names().map(|n| n.expect("name").into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn packs_the_feed_and_both_zips() {
        let root = tempfile::tempdir().expect("tempdir");
        let packed = pack(&spec(root.path(), "1.0.1")).expect("pack");
        assert_eq!(
            names(&packed.nupkg),
            [
                "Demo.nuspec",
                "lib/app/demo.exe",
                "lib/app/docs/readme.md",
                "lib/app/sq.version"
            ]
        );
        assert_eq!(
            names(&packed.portable),
            ["Demo/demo.exe", "Demo/docs/readme.md", "Demo/sq.version"]
        );
        assert_eq!(
            names(&packed.setup),
            ["Demo/demo.exe", "Demo/docs/readme.md", "Demo/sq.version", "Setup.cmd"]
        );
        let list: ReleaseList =
            serde_json::from_str(&std::fs::read_to_string(&packed.releases).expect("read")).expect("json");
        let found = newest(&list, "Demo", "1.0.0").expect("ok").expect("found");
        assert_eq!(found.file_name, "Demo-1.0.1-full.nupkg");
        assert_eq!(found.size, std::fs::metadata(&packed.nupkg).expect("meta").len());
        assert_eq!(found.notes, "- Version 1.0.1");
    }

    #[test]
    fn a_packed_release_installs_over_the_previous_one() {
        let root = tempfile::tempdir().expect("tempdir");
        let packed = pack(&spec(root.path(), "1.0.1")).expect("pack");
        let app = root.path().join("installed");
        std::fs::create_dir_all(&app).expect("mkdir");
        std::fs::write(app.join("demo.exe"), "exe 1.0.0").expect("write");
        let inst = installed(&app, "1.0.0");
        inst.unpack_pending(&packed.nupkg, "1.0.1").expect("unpack");
        inst.apply_pending().expect("apply");
        let now = Installation::at(&app).expect("installed");
        assert_eq!(now.version(), "1.0.1");
        assert_eq!(
            std::fs::read_to_string(app.join("demo.exe")).expect("read"),
            "exe 1.0.1"
        );
    }

    #[test]
    fn refuses_a_version_that_is_not_semver_or_a_missing_exe() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut s = spec(root.path(), "1.0.1");
        s.manifest.version = "1.0".into();
        assert!(pack(&s).is_err());
        let mut s = spec(root.path(), "1.0.2");
        s.manifest.main_exe = "missing.exe".into();
        assert!(pack(&s).is_err());
    }
}
