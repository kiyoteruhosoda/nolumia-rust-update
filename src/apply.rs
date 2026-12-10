//! Swapping the downloaded version in.
//!
//! Files cannot be replaced while the app runs, so the app starts a helper — a copy of its own exe
//! in `.nolumia-update`, run with `--nolumia-update-apply` — and exits. The helper waits for it to
//! end, moves each file of `pending/` into the app folder (the replaced ones go to `old/`), and
//! starts the app again if asked. If a move fails, every move is undone and the version keeps
//! waiting for the next exit.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::layout::{Installation, STATE_DIR, remove_dir_if_any};
use crate::{Error, io_err, sys};

pub const APPLY_ARG: &str = "--nolumia-update-apply";
const RESTART_ARG: &str = "--restart";
const FILES_LIST: &str = "files.txt";

/// How long the helper waits for the app to exit.
const WAIT_FOR_EXIT: Duration = Duration::from_secs(60);
/// A file may stay locked for a moment after its process ends (virus scanners, the indexer).
const MOVE_TRIES: u32 = 20;
const MOVE_PAUSE: Duration = Duration::from_millis(500);

impl Installation {
    /// Starts the helper that swaps in the downloaded version once this process exits. With
    /// `restart`, the helper then starts the app again with those arguments. Returns the version
    /// handed over, or `None` when nothing waits. The caller should exit soon: the helper gives up
    /// after a minute.
    pub fn apply_on_exit(&self, restart: Option<&[String]>) -> Result<Option<String>, Error> {
        let Some(version) = self.pending_version() else {
            return Ok(None);
        };
        let exe = std::env::current_exe().map_err(io_err("current exe"))?;
        let helper = self.state_dir().join(format!("helper-{}.exe", std::process::id()));
        std::fs::copy(&exe, &helper).map_err(io_err(&helper))?;
        let mut args = vec![
            APPLY_ARG.to_string(),
            self.dir().display().to_string(),
            std::process::id().to_string(),
        ];
        if let Some(restart) = restart {
            args.push(RESTART_ARG.to_string());
            args.extend(restart.iter().cloned());
        }
        sys::spawn_detached(&helper, &args, self.state_dir().as_path()).map_err(io_err(&helper))?;
        Ok(Some(version))
    }

    /// Swaps in the downloaded version now, without waiting for anything. Used by the helper and
    /// by tests; an app calls [`Installation::apply_on_exit`] instead.
    pub fn apply_pending(&self) -> Result<String, Error> {
        let version = self.pending_version().ok_or(Error::NothingPending)?;
        let pending = self.pending_dir();
        let old = self.state_dir().join("old");
        // What an earlier update left behind; files still in use stay, and are skipped below.
        let _ = std::fs::remove_dir_all(&old);
        let files = list_files(&pending)?;
        let mut moves = Moves::new(self.dir(), &pending, &old);
        for rel in &files {
            if let Err(e) = moves.put(rel) {
                moves.undo();
                return Err(e);
            }
        }
        // Files the previous version had and this one does not.
        let list = self.state_dir().join(FILES_LIST);
        for rel in previous_files(&list).difference(&files) {
            moves.retire(rel);
        }
        let text = files.iter().fold(String::new(), |mut text, f| {
            text.push_str(&f.display().to_string());
            text.push('\n');
            text
        });
        std::fs::write(&list, text).map_err(io_err(&list))?;
        let _ = std::fs::remove_file(self.pending_version_file());
        let _ = remove_dir_if_any(&pending);
        let _ = std::fs::remove_dir_all(&old);
        Ok(version)
    }

    /// Removes what earlier updates left: helper copies and replaced files, which could not be
    /// deleted while they ran. Call at start.
    pub fn clean_up(&self) {
        let state = self.state_dir();
        let Ok(entries) = std::fs::read_dir(&state) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("helper-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        if self.pending_version().is_none() {
            let _ = std::fs::remove_file(self.pending_version_file());
            let _ = std::fs::remove_dir_all(self.pending_dir());
        }
        let _ = std::fs::remove_dir_all(state.join("old"));
        let _ = std::fs::remove_dir_all(state.join("pending.part"));
        let _ = std::fs::remove_file(state.join("download.part"));
    }
}

/// The helper's work: `--nolumia-update-apply <app dir> <pid> [--restart <args>…]`.
pub(crate) fn run_helper(args: &[String], main_exe: &str) -> Result<(), Error> {
    let [dir, pid, rest @ ..] = args else {
        return Err(Error::Package(
            "usage: --nolumia-update-apply <dir> <pid> [--restart args…]".into(),
        ));
    };
    let dir = PathBuf::from(dir);
    let mut log = Log::open(&dir.join(STATE_DIR).join("apply.log"));
    if let Ok(pid) = pid.parse::<u32>()
        && !sys::wait_for_exit(pid, WAIT_FOR_EXIT)
    {
        log.line(&format!("process {pid} did not exit; nothing changed"));
        return Err(Error::Install("the app did not exit".into()));
    }
    let result = match Installation::at(&dir) {
        Some(inst) => inst.apply_pending(),
        None => Err(Error::NotInstalled),
    };
    match &result {
        Ok(v) => {
            log.line(&format!("installed {v}"));
            if let Some(inst) = Installation::at(&dir) {
                crate::install::refresh_registered_version(&inst);
            }
            run_updated_hook(&dir.join(main_exe), v, &mut log);
        }
        Err(e) => log.line(&format!("not installed: {e}")),
    }
    if let Some((flag, restart)) = rest.split_first()
        && flag == RESTART_ARG
    {
        let exe = dir.join(main_exe);
        if let Err(e) = sys::spawn_detached(&exe, restart, &dir) {
            log.line(&format!("could not start {}: {e}", exe.display()));
        }
    }
    result.map(|_| ())
}

/// Lets the new version run its [`crate::Hook::Updated`] work (it exits at once), waiting up to
/// half a minute.
fn run_updated_hook(exe: &Path, version: &str, log: &mut Log) {
    if !exe.is_file() {
        return;
    }
    let child = std::process::Command::new(exe)
        .args([crate::startup::UPDATED_ARG, version])
        .current_dir(exe.parent().unwrap_or(exe))
        .spawn();
    let Ok(mut child) = child else {
        log.line(&format!("could not run {}", exe.display()));
        return;
    };
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log.line("the updated hook did not finish in time");
    let _ = child.kill();
}

/// The files under `root`, relative, without the updater's own folder.
fn list_files(root: &Path) -> Result<BTreeSet<PathBuf>, Error> {
    let mut out = BTreeSet::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        for entry in std::fs::read_dir(&dir).map_err(io_err(&dir))? {
            let entry = entry.map_err(io_err(&dir))?;
            let child = rel.join(entry.file_name());
            if entry.file_type().map_err(io_err(entry.path()))?.is_dir() {
                stack.push(child);
            } else {
                out.insert(child);
            }
        }
    }
    Ok(out)
}

fn previous_files(list: &Path) -> BTreeSet<PathBuf> {
    std::fs::read_to_string(list)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains(".."))
        .map(PathBuf::from)
        .collect()
}

/// The moves made so far, so they can be undone.
struct Moves<'a> {
    app: &'a Path,
    pending: &'a Path,
    old: &'a Path,
    /// (relative path, whether an older file was moved to `old/`)
    done: Vec<(PathBuf, bool)>,
}

impl<'a> Moves<'a> {
    fn new(app: &'a Path, pending: &'a Path, old: &'a Path) -> Self {
        Self {
            app,
            pending,
            old,
            done: Vec::new(),
        }
    }

    /// Moves `pending/rel` to `app/rel`, moving what was there to `old/rel` first.
    fn put(&mut self, rel: &Path) -> Result<(), Error> {
        let target = self.app.join(rel);
        let had_old = target.exists();
        if had_old {
            move_file(&target, &self.old.join(rel))?;
        }
        if let Err(e) = move_file(&self.pending.join(rel), &target) {
            if had_old {
                let _ = move_file(&self.old.join(rel), &target);
            }
            return Err(e);
        }
        self.done.push((rel.to_path_buf(), had_old));
        Ok(())
    }

    /// Moves a file the new version no longer has out of the app folder. Best effort.
    fn retire(&self, rel: &Path) {
        let target = self.app.join(rel);
        if target.is_file() {
            let _ = move_file(&target, &self.old.join(rel));
        }
    }

    fn undo(&mut self) {
        while let Some((rel, had_old)) = self.done.pop() {
            let target = self.app.join(&rel);
            let _ = move_file(&target, &self.pending.join(&rel));
            if had_old {
                let _ = move_file(&self.old.join(&rel), &target);
            }
        }
    }
}

/// Renames `from` to `to` (same volume), creating `to`'s folder, retrying while the file is busy.
fn move_file(from: &Path, to: &Path) -> Result<(), Error> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries + 1 < MOVE_TRIES && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(MOVE_PAUSE);
            }
            Err(e) => {
                return Err(Error::Io {
                    path: from.to_path_buf(),
                    source: e,
                });
            }
        }
    }
}

struct Log(Option<std::fs::File>);

impl Log {
    fn open(path: &Path) -> Self {
        Self(std::fs::OpenOptions::new().create(true).append(true).open(path).ok())
    }

    fn line(&mut self, text: &str) {
        if let Some(f) = &mut self.0 {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let _ = writeln!(f, "{secs} {text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::installed;
    use crate::unpack::tests::write_nupkg;

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).expect("read")
    }

    fn stage(inst: &Installation, version: &str, files: &[(&str, &[u8])]) {
        let pkg = inst.dir().join("pkg.nupkg");
        write_nupkg(&pkg, version, files);
        inst.unpack_pending(&pkg, version).expect("unpack");
        std::fs::remove_file(pkg).expect("rm");
    }

    #[test]
    fn swaps_in_the_new_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("demo.exe"), "old exe").expect("write");
        std::fs::write(dir.path().join("keep.txt"), "user file").expect("write");
        let inst = installed(dir.path(), "1.0.0");
        stage(&inst, "1.0.1", &[("demo.exe", b"new exe"), ("sub/new.txt", b"added")]);

        assert_eq!(inst.apply_pending().expect("apply"), "1.0.1");

        assert_eq!(read(&dir.path().join("demo.exe")), "new exe");
        assert_eq!(read(&dir.path().join("sub/new.txt")), "added");
        assert_eq!(read(&dir.path().join("keep.txt")), "user file");
        let now = Installation::at(dir.path()).expect("installed");
        assert_eq!(now.version(), "1.0.1");
        assert_eq!(now.pending_version(), None);
        assert!(!now.pending_dir().exists());
    }

    #[test]
    fn removes_files_the_next_version_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inst = installed(dir.path(), "1.0.0");
        stage(&inst, "1.0.1", &[("demo.exe", b"1"), ("gone.dll", b"x")]);
        inst.apply_pending().expect("apply");
        let inst = Installation::at(dir.path()).expect("installed");
        stage(&inst, "1.0.2", &[("demo.exe", b"2")]);
        inst.apply_pending().expect("apply");
        assert!(!dir.path().join("gone.dll").exists());
        assert_eq!(read(&dir.path().join("demo.exe")), "2");
    }

    #[test]
    fn nothing_pending_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inst = installed(dir.path(), "1.0.0");
        assert!(matches!(inst.apply_pending(), Err(Error::NothingPending)));
        assert_eq!(inst.apply_on_exit(None).expect("ok"), None);
    }

    #[test]
    fn a_failed_move_undoes_the_others() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), "old a").expect("write");
        let inst = installed(dir.path(), "1.0.0");
        stage(&inst, "1.0.1", &[("a.txt", b"new a"), ("b.txt", b"new b")]);
        let pending = inst.pending_dir();
        let old = inst.state_dir().join("old");
        let mut moves = Moves::new(inst.dir(), &pending, &old);
        moves.put(Path::new("a.txt")).expect("put a");
        assert_eq!(read(&dir.path().join("a.txt")), "new a");
        // A file that is not there cannot move: the earlier move is undone.
        assert!(moves.put(Path::new("missing.txt")).is_err());
        moves.undo();
        assert_eq!(read(&dir.path().join("a.txt")), "old a");
        assert_eq!(read(&pending.join("a.txt")), "new a");
        assert_eq!(inst.pending_version().as_deref(), Some("1.0.1"));
    }

    #[test]
    fn clean_up_removes_helpers_and_leftovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inst = installed(dir.path(), "1.0.0");
        std::fs::create_dir_all(inst.state_dir().join("old")).expect("mkdir");
        std::fs::write(inst.state_dir().join("helper-12.exe"), "x").expect("write");
        std::fs::write(inst.state_dir().join("download.part"), "x").expect("write");
        inst.clean_up();
        assert!(!inst.state_dir().join("helper-12.exe").exists());
        assert!(!inst.state_dir().join("old").exists());
        assert!(!inst.state_dir().join("download.part").exists());
    }

    #[test]
    fn the_helper_swaps_and_logs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inst = installed(dir.path(), "1.0.0");
        stage(&inst, "1.0.1", &[("demo.exe", b"new")]);
        // A pid that is not running: the helper does not wait.
        let args = vec![dir.path().display().to_string(), "not-a-pid".to_string()];
        run_helper(&args, "demo.exe").expect("helper");
        assert_eq!(Installation::at(dir.path()).expect("installed").version(), "1.0.1");
        assert!(read(&inst.state_dir().join("apply.log")).contains("installed 1.0.1"));
    }
}
