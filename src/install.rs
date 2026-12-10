//! Installing into this PC and removing again (Windows).
//!
//! `Setup.cmd` in the Setup zip starts the app with `--nolumia-install`. The app's files are copied
//! to `%LocalAppData%\<Id>\current` — where Velopack's Setup put them, so an install over a
//! Velopack copy takes its place — with shortcuts on the Start menu and the desktop and an entry
//! in Settings ▸ Apps that runs `--nolumia-uninstall`.

use crate::layout::Installation;
use crate::{AppInfo, Hook};

pub const INSTALL_ARG: &str = "--nolumia-install";
pub const UNINSTALL_ARG: &str = "--nolumia-uninstall";

/// The registry key of the Settings ▸ Apps entry, under `HKEY_CURRENT_USER`.
#[must_use]
pub fn uninstall_key(id: &str) -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{id}")
}

/// Runs `--nolumia-install`, telling the user how it went. `true` when installed.
pub(crate) fn run_install(app: &AppInfo, on_hook: impl FnOnce(Hook)) -> bool {
    match imp::install(app, on_hook) {
        Ok(()) => true,
        Err(e) => {
            crate::sys::message(
                app.title,
                &format!("{} could not be installed.\n\n{e}", app.title),
                true,
            );
            false
        }
    }
}

/// Runs `--nolumia-uninstall`. `true` when removed.
pub(crate) fn run_uninstall(app: &AppInfo, on_hook: impl FnOnce(Hook)) -> bool {
    match imp::uninstall(app, on_hook) {
        Ok(()) => {
            crate::sys::message(app.title, &format!("{} was removed from this PC.", app.title), false);
            true
        }
        Err(e) => {
            crate::sys::message(app.title, &format!("{} could not be removed.\n\n{e}", app.title), true);
            false
        }
    }
}

/// After an update, shows the new version in Settings ▸ Apps, if this copy has an entry there.
pub fn refresh_registered_version(inst: &Installation) {
    imp::refresh_registered_version(inst);
}

/// Whether the running copy is the one installed into this PC (as opposed to a Portable copy).
#[must_use]
pub fn is_installed_copy(app: &AppInfo) -> bool {
    imp::is_installed_copy(app)
}

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS};

    use super::{UNINSTALL_ARG, uninstall_key};
    use crate::layout::{Installation, STATE_DIR};
    use crate::{AppInfo, Error, Hook, io_err};

    fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, Error> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{KF_FLAG_CREATE, SHGetKnownFolderPath};
        // SAFETY: the returned string is copied, then freed with CoTaskMemFree as documented.
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).map_err(|e| Error::Install(e.to_string()))?;
            let path = p.to_string().map_err(|e| Error::Install(e.to_string()));
            CoTaskMemFree(Some(p.0 as *const _));
            path.map(PathBuf::from)
        }
    }

    fn root(app: &AppInfo) -> Result<PathBuf, Error> {
        Ok(known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)?.join(app.id))
    }

    fn shortcut_paths(app: &AppInfo) -> Vec<PathBuf> {
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs};
        [FOLDERID_Programs, FOLDERID_Desktop]
            .iter()
            .filter_map(|f| known_folder(f).ok())
            .map(|dir| dir.join(format!("{}.lnk", app.title)))
            .collect()
    }

    pub fn is_installed_copy(app: &AppInfo) -> bool {
        let (Ok(root), Ok(exe)) = (root(app), std::env::current_exe()) else {
            return false;
        };
        exe.parent().is_some_and(|dir| same_path(dir, &root.join("current")))
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        }
    }

    pub fn install(app: &AppInfo, on_hook: impl FnOnce(Hook)) -> Result<(), Error> {
        let exe = std::env::current_exe().map_err(io_err("current exe"))?;
        let src = exe.parent().ok_or(Error::NotInstalled)?.to_path_buf();
        let inst = Installation::at(&src).ok_or(Error::NotInstalled)?;
        let root = root(app)?;
        let current = root.join("current");
        if !same_path(&src, &current) {
            put_files(&src, &root)?;
        }
        remove_velopack_leftovers(&root);
        for link in shortcut_paths(app) {
            make_shortcut(&link, &current.join(app.main_exe), &current)?;
        }
        register(app, &root, inst.version())?;
        on_hook(Hook::Installed);
        crate::sys::spawn_detached(&current.join(app.main_exe), &[], &current).map_err(io_err(&current))?;
        Ok(())
    }

    /// Copies `src` to `root\current`, replacing what was there in one rename.
    fn put_files(src: &Path, root: &Path) -> Result<(), Error> {
        let current = root.join("current");
        let fresh = root.join("current.new");
        let old = root.join("current.old");
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&old);
        copy_tree(src, &fresh)?;
        if current.exists() {
            if let Err(e) = std::fs::rename(&current, &old) {
                let _ = std::fs::remove_dir_all(&fresh);
                return Err(Error::Install(format!(
                    "the installed copy is in use ({e}). Close it and run Setup again."
                )));
            }
        }
        std::fs::rename(&fresh, &current).map_err(io_err(&current))?;
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }

    fn copy_tree(from: &Path, to: &Path) -> Result<(), Error> {
        std::fs::create_dir_all(to).map_err(io_err(to))?;
        for entry in std::fs::read_dir(from).map_err(io_err(from))? {
            let entry = entry.map_err(io_err(from))?;
            if entry.file_name() == STATE_DIR {
                continue;
            }
            let target = to.join(entry.file_name());
            if entry.file_type().map_err(io_err(entry.path()))?.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), &target).map_err(io_err(&target))?;
            }
        }
        Ok(())
    }

    /// Velopack's updater and downloads, which nothing uses after this install.
    fn remove_velopack_leftovers(root: &Path) {
        let _ = std::fs::remove_file(root.join("Update.exe"));
        let _ = std::fs::remove_dir_all(root.join("packages"));
    }

    fn make_shortcut(link: &Path, target: &Path, workdir: &Path) -> Result<(), Error> {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::{HSTRING, Interface};
        let err = |e: windows::core::Error| Error::Install(format!("shortcut {}: {e}", link.display()));
        // SAFETY: COM is initialised for this thread first; the interfaces are released on drop.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            shell_link.SetPath(&HSTRING::from(target.as_os_str())).map_err(err)?;
            shell_link
                .SetWorkingDirectory(&HSTRING::from(workdir.as_os_str()))
                .map_err(err)?;
            shell_link
                .SetIconLocation(&HSTRING::from(target.as_os_str()), 0)
                .map_err(err)?;
            let file: IPersistFile = shell_link.cast().map_err(err)?;
            file.Save(&HSTRING::from(link.as_os_str()), true).map_err(err)?;
        }
        Ok(())
    }

    fn register(app: &AppInfo, root: &Path, version: &str) -> Result<(), Error> {
        let exe = root.join("current").join(app.main_exe);
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(uninstall_key(app.id))
            .map_err(io_err("registry"))?;
        let exe_s = exe.display().to_string();
        let values: [(&str, String); 6] = [
            ("DisplayName", app.title.to_string()),
            ("DisplayVersion", version.to_string()),
            ("Publisher", app.publisher.to_string()),
            ("DisplayIcon", exe_s.clone()),
            ("InstallLocation", root.display().to_string()),
            ("UninstallString", format!("\"{exe_s}\" {UNINSTALL_ARG}")),
        ];
        for (name, value) in &values {
            key.set_value(name, value).map_err(io_err("registry"))?;
        }
        for name in ["NoModify", "NoRepair"] {
            key.set_value(name, &1u32).map_err(io_err("registry"))?;
        }
        Ok(())
    }

    pub fn refresh_registered_version(inst: &Installation) {
        let Some(root) = inst.dir().parent() else {
            return;
        };
        let id = inst.manifest().id.as_str();
        let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(uninstall_key(id), KEY_ALL_ACCESS)
        else {
            return;
        };
        let location: String = key.get_value("InstallLocation").unwrap_or_default();
        if same_path(Path::new(&location), root) {
            let _ = key.set_value("DisplayVersion", &inst.version().to_string());
        }
    }

    pub fn uninstall(app: &AppInfo, on_hook: impl FnOnce(Hook)) -> Result<(), Error> {
        if !is_installed_copy(app) {
            return Err(Error::Install(
                "only the copy installed into this PC can be removed".into(),
            ));
        }
        let root = root(app)?;
        on_hook(Hook::Uninstalling);
        for link in shortcut_paths(app) {
            let _ = std::fs::remove_file(link);
        }
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(uninstall_key(app.id));
        // This exe runs from the folder, so a separate shell removes it once this process ends.
        let script = format!("ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"", root.display());
        crate::sys::spawn_shell(&script, &std::env::temp_dir()).map_err(io_err("cmd.exe"))
    }
}

#[cfg(not(windows))]
mod imp {
    use crate::layout::Installation;
    use crate::{AppInfo, Error, Hook};

    pub fn install(_app: &AppInfo, _on_hook: impl FnOnce(Hook)) -> Result<(), Error> {
        Err(Error::Install("installing is for Windows only".into()))
    }

    pub fn uninstall(_app: &AppInfo, _on_hook: impl FnOnce(Hook)) -> Result<(), Error> {
        Err(Error::Install("installing is for Windows only".into()))
    }

    pub fn refresh_registered_version(_inst: &Installation) {}

    pub fn is_installed_copy(_app: &AppInfo) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_entry_is_under_the_users_uninstall_key() {
        assert_eq!(
            uninstall_key("RustEdit"),
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustEdit"
        );
    }
}
