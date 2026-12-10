//! A small self-made updater and installer for Windows desktop apps.
//!
//! It replaces Velopack in the apps that used it, and stays compatible with what Velopack left
//! behind, so copies installed by Velopack keep updating:
//!
//! - **Feed**: the same `releases.win.json` and `<Id>-<version>-full.nupkg` files that Velopack
//!   reads. Old Velopack copies can still find and install a release made by `nolumia-pack`.
//! - **Version**: `sq.version` (the package's nuspec) next to the running exe. Without it the copy
//!   was built by hand and has nothing to update.
//! - **Update**: the new version is downloaded and checked (size and SHA-256), unpacked into
//!   `.nolumia-update/pending` next to the exe, and swapped in file by file after the app exits,
//!   by a copy of the app's own exe started with `--nolumia-update-apply`.
//! - **Install** (Windows): `--nolumia-install`, started by `Setup.cmd` in the Setup zip, copies
//!   the app to `%LocalAppData%\<Id>\current`, adds Start menu and desktop shortcuts and an entry
//!   in Settings ▸ Apps, which runs `--nolumia-uninstall`.
//!
//! An app calls [`startup`] first thing in `main`; it handles these arguments (and Velopack's old
//! `--veloapp-*` hooks) and exits, or returns for a normal start.

pub mod apply;
pub mod feed;
pub mod install;
pub mod layout;
pub mod manifest;
#[cfg(feature = "pack")]
pub mod pack;
mod startup;
mod sys;
pub mod unpack;

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

pub use feed::Release;
pub use layout::Installation;
pub use startup::{Hook, StartupOptions, startup};

/// What the library needs to know about the app.
#[derive(Clone, Debug)]
pub struct AppInfo {
    /// The package id, as in the feed and the nupkg names (`RustEdit`, `ArcFolder`).
    pub id: &'static str,
    /// The name shown on shortcuts and in Settings ▸ Apps.
    pub title: &'static str,
    /// The file name of the main exe (`rustedit.exe`).
    pub main_exe: &'static str,
    /// The publisher shown in Settings ▸ Apps.
    pub publisher: &'static str,
}

/// Where new versions are offered, and how to ask.
#[derive(Clone, Debug)]
pub struct Feed {
    /// The folder URL, ending in `/`, holding `releases.win.json` and the packages.
    pub url: String,
    /// Extra request headers, such as `Authorization` and `User-Agent`.
    pub headers: Vec<(String, String)>,
    pub timeout: Duration,
}

impl Feed {
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
            timeout: Duration::from_secs(10 * 60),
        }
    }

    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }
}

/// Why an update step failed. The `Display` text is plain English for logs; apps show their own
/// words to users.
#[derive(Debug)]
pub enum Error {
    /// No `sq.version` next to the exe: a hand-built copy.
    NotInstalled,
    /// The feed or a package could not be fetched.
    Http(String),
    /// The feed did not parse.
    Feed(String),
    /// The downloaded package is not what the feed said (size or SHA-256).
    Mismatch(String),
    /// The package did not unpack.
    Package(String),
    /// A file could not be read, written or moved.
    Io { path: PathBuf, source: std::io::Error },
    /// No downloaded version waits to be installed.
    NothingPending,
    /// Installing into this PC failed.
    Install(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => write!(
                f,
                "this copy was not installed from a package (no sq.version next to the exe)"
            ),
            Self::Http(e) => write!(f, "could not fetch: {e}"),
            Self::Feed(e) => write!(f, "the release list did not parse: {e}"),
            Self::Mismatch(e) => write!(f, "the download is not the expected file: {e}"),
            Self::Package(e) => write!(f, "the package did not unpack: {e}"),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::NothingPending => write!(f, "no downloaded version is waiting"),
            Self::Install(e) => write!(f, "could not install: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn io_err(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.into();
    move |source| Error::Io { path, source }
}
