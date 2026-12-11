//! Packs a release for the feed and Share. Used in CI:
//!
//! ```text
//! nolumia-pack --id RustEdit --version 0.4.460 --title RustEdit --authors Nolumia \
//!              --main-exe rustedit.exe --dir pack --out Releases --notes notes.md
//! ```
//!
//! `--notes` is optional: the Markdown of what changed, put in the release list for the app to show.

use std::path::PathBuf;
use std::process::ExitCode;

use nolumia_update::manifest::Manifest;
use nolumia_update::pack::{PackSpec, pack};

const USAGE: &str = "usage: nolumia-pack --id <Id> --version <x.y.z> --main-exe <exe> --dir <app files> --out <folder> [--title <name>] [--authors <name>] [--notes <file.md>]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let (Some(id), Some(version), Some(main_exe), Some(dir), Some(out)) = (
        get("--id"),
        get("--version"),
        get("--main-exe"),
        get("--dir"),
        get("--out"),
    ) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let notes = match get("--notes") {
        Some(file) => match std::fs::read_to_string(&file) {
            Ok(text) => text.trim().to_string(),
            Err(e) => {
                eprintln!("nolumia-pack: {file}: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => String::new(),
    };
    let spec = PackSpec {
        manifest: Manifest {
            title: get("--title").unwrap_or_else(|| id.clone()),
            authors: get("--authors").unwrap_or_else(|| id.clone()),
            id,
            version,
            main_exe,
        },
        dir: PathBuf::from(dir),
        out: PathBuf::from(out),
        notes,
    };
    match pack(&spec) {
        Ok(p) => {
            for f in [&p.nupkg, &p.releases, &p.portable, &p.setup] {
                println!("{}", f.display());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("nolumia-pack: {e}");
            ExitCode::FAILURE
        }
    }
}
