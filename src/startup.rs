//! What runs first in `main`: the updater's own command-line modes, and tidying up.

use crate::layout::Installation;
use crate::{AppInfo, apply, install};

/// Moments the app may want to act on, such as registering a context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hook {
    /// Installed into this PC (by `--nolumia-install`, or by Velopack's Setup).
    Installed,
    /// A new version was just swapped in; called in the new version.
    Updated,
    /// About to be removed from this PC.
    Uninstalling,
}

/// The arguments the new version is started with right after a swap, to run [`Hook::Updated`].
pub(crate) const UPDATED_ARG: &str = "--nolumia-updated";

#[derive(Clone, Copy, Debug, Default)]
pub struct StartupOptions {
    /// Swap in a version downloaded earlier (one the app did not get to install on exit, say
    /// after a crash) before starting: the app exits here and starts again as the new version.
    pub apply_pending_on_start: bool,
}

/// Call first in `main`. Runs the updater's command-line modes and exits:
///
/// - `--nolumia-update-apply …` — the helper that swaps the files after the app exits
/// - `--nolumia-install` / `--nolumia-uninstall` — install into or remove from this PC
/// - `--nolumia-updated` and Velopack's `--veloapp-*` hooks — run `on_hook` and exit at once
///
/// Otherwise it tidies up after earlier updates and returns.
pub fn startup(app: &AppInfo, options: StartupOptions, on_hook: impl FnOnce(Hook)) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(|a| a.to_ascii_lowercase());
    match mode.as_deref() {
        Some("--veloapp-install") => exit_after(on_hook, Some(Hook::Installed)),
        Some("--veloapp-updated" | UPDATED_ARG) => exit_after(on_hook, Some(Hook::Updated)),
        Some("--veloapp-uninstall") => exit_after(on_hook, Some(Hook::Uninstalling)),
        Some("--veloapp-obsolete") => exit_after(on_hook, None),
        Some(apply::APPLY_ARG) => {
            let ok = apply::run_helper(&args[1..], app.main_exe).is_ok();
            std::process::exit(i32::from(!ok));
        }
        Some(install::INSTALL_ARG) => {
            let ok = install::run_install(app, on_hook);
            std::process::exit(i32::from(!ok));
        }
        Some(install::UNINSTALL_ARG) => {
            let ok = install::run_uninstall(app, on_hook);
            std::process::exit(i32::from(!ok));
        }
        _ => {}
    }
    let Some(inst) = Installation::current() else {
        return;
    };
    inst.clean_up();
    if options.apply_pending_on_start && inst.pending_version().is_some() {
        if let Ok(Some(_)) = inst.apply_on_exit(Some(&args)) {
            std::process::exit(0);
        }
    }
}

fn exit_after(on_hook: impl FnOnce(Hook), hook: Option<Hook>) -> ! {
    if let Some(hook) = hook {
        on_hook(hook);
    }
    std::process::exit(0);
}
