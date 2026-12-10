//! Where things are: the app folder (the folder of the running exe) and the updater's own folder
//! inside it, `.nolumia-update`.
//!
//! ```text
//! <app folder>/                 current\ for copies Velopack or `--nolumia-install` installed
//!   rustedit.exe, …             the app's files
//!   sq.version                  the manifest: id and version
//!   .nolumia-update/
//!     download.part             the package being downloaded
//!     pending/                  the next version, unpacked, waiting for the app to exit
//!     pending.version           written last: pending/ is complete
//!     old/                      the files replaced by the last update (removed when possible)
//!     files.txt                 the files the last update put in place
//!     helper-<pid>.exe          the copy of the exe that swaps the files (removed next start)
//!     apply.log                 what the last swap did
//! ```

use std::path::{Path, PathBuf};

use crate::manifest::Manifest;
use crate::{Error, Feed, Release, feed, io_err, unpack};

pub const STATE_DIR: &str = ".nolumia-update";
pub const MANIFEST_FILE: &str = "sq.version";

/// A copy of the app that came from a package and can be updated.
#[derive(Clone, Debug)]
pub struct Installation {
    dir: PathBuf,
    manifest: Manifest,
}

impl Installation {
    /// The installation the running exe belongs to, or `None` for a hand-built copy.
    #[must_use]
    pub fn current() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        Self::at(exe.parent()?)
    }

    /// The installation in `dir`, if `dir` holds a manifest.
    #[must_use]
    pub fn at(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).ok()?;
        Some(Self {
            dir: dir.to_path_buf(),
            manifest: Manifest::parse(&text)?,
        })
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.manifest.version
    }

    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    #[must_use]
    pub fn state_dir(&self) -> PathBuf {
        self.dir.join(STATE_DIR)
    }

    pub(crate) fn pending_dir(&self) -> PathBuf {
        self.state_dir().join("pending")
    }

    pub(crate) fn pending_version_file(&self) -> PathBuf {
        self.state_dir().join("pending.version")
    }

    /// The downloaded version waiting to be swapped in, if it is newer than this one.
    #[must_use]
    pub fn pending_version(&self) -> Option<String> {
        let version = std::fs::read_to_string(self.pending_version_file()).ok()?;
        let version = version.trim().to_string();
        let newer = matches!(
            (semver::Version::parse(&version), semver::Version::parse(self.version())),
            (Ok(p), Ok(c)) if p > c
        );
        (newer && self.pending_dir().is_dir()).then_some(version)
    }

    /// Asks the feed for a version newer than this one.
    pub fn check(&self, feed: &Feed) -> Result<Option<Release>, Error> {
        let list = feed::fetch_list(feed)?;
        feed::newest(&list, &self.manifest.id, self.version())
    }

    /// Downloads `release`, checks it, and unpacks it to wait for the next exit. Does nothing when
    /// that version already waits.
    pub fn download(&self, feed: &Feed, release: &Release) -> Result<(), Error> {
        if self.pending_version().as_deref() == Some(release.version.as_str()) {
            return Ok(());
        }
        let state = self.state_dir();
        std::fs::create_dir_all(&state).map_err(io_err(&state))?;
        // Whatever waited before is replaced: it is older, or half written.
        let _ = std::fs::remove_file(self.pending_version_file());
        let part = state.join("download.part");
        feed::fetch_package(feed, release, &part)?;
        let result = self.unpack_pending(&part, &release.version);
        let _ = std::fs::remove_file(&part);
        result
    }

    /// Unpacks a downloaded package into `pending/` and marks it complete.
    pub fn unpack_pending(&self, package: &Path, version: &str) -> Result<(), Error> {
        let pending = self.pending_dir();
        let staging = self.state_dir().join("pending.part");
        remove_dir_if_any(&staging)?;
        let manifest = unpack::unpack_nupkg(package, &staging)?;
        if !manifest.id.eq_ignore_ascii_case(&self.manifest.id) || manifest.version != version {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Error::Package(format!(
                "the package is {} {}, expected {} {version}",
                manifest.id, manifest.version, self.manifest.id
            )));
        }
        remove_dir_if_any(&pending)?;
        std::fs::rename(&staging, &pending).map_err(io_err(&pending))?;
        let marker = self.pending_version_file();
        std::fs::write(&marker, version).map_err(io_err(&marker))
    }
}

pub(crate) fn remove_dir_if_any(dir: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::Io {
            path: dir.to_path_buf(),
            source: e,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::manifest::Manifest;

    pub fn manifest(version: &str) -> Manifest {
        Manifest {
            id: "Demo".into(),
            version: version.into(),
            title: "Demo".into(),
            authors: "Nolumia".into(),
            main_exe: "demo.exe".into(),
        }
    }

    pub fn installed(dir: &Path, version: &str) -> Installation {
        std::fs::write(dir.join(MANIFEST_FILE), manifest(version).to_xml()).expect("write");
        Installation::at(dir).expect("installed")
    }

    #[test]
    fn a_folder_without_a_manifest_is_not_installed() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(Installation::at(dir.path()).is_none());
    }

    #[test]
    fn reads_the_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(installed(dir.path(), "1.2.3").version(), "1.2.3");
    }

    #[test]
    fn pending_needs_the_marker_the_folder_and_a_newer_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inst = installed(dir.path(), "1.0.0");
        assert_eq!(inst.pending_version(), None);
        std::fs::create_dir_all(inst.pending_dir()).expect("mkdir");
        assert_eq!(inst.pending_version(), None);
        std::fs::write(inst.pending_version_file(), "1.0.1").expect("write");
        assert_eq!(inst.pending_version().as_deref(), Some("1.0.1"));
        std::fs::write(inst.pending_version_file(), "1.0.0").expect("write");
        assert_eq!(inst.pending_version(), None);
    }
}
