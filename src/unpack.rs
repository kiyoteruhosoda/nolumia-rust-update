//! Unpacking a full package (`.nupkg`, a zip): the app's files are under `lib/app/`, the manifest
//! is the `.nuspec` at the top. Velopack's own updater (`Squirrel.exe`) and launcher stubs, which
//! older packages carry, are left out.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::layout::MANIFEST_FILE;
use crate::manifest::Manifest;
use crate::{Error, io_err};

/// The largest manifest read, to keep a broken package from filling memory.
const MAX_MANIFEST: u64 = 64 * 1024;

/// Unpacks `package` into `dest` (created) and returns its manifest, also written as
/// `dest/sq.version`.
pub fn unpack_nupkg(package: &Path, dest: &Path) -> Result<Manifest, Error> {
    let file = std::fs::File::open(package).map_err(io_err(package))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| Error::Package(e.to_string()))?;
    std::fs::create_dir_all(dest).map_err(io_err(dest))?;
    let mut manifest_text = None;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| Error::Package(e.to_string()))?;
        let Some(name) = entry.enclosed_name() else {
            return Err(Error::Package(format!("unsafe path in entry {i}")));
        };
        if entry.is_dir() {
            continue;
        }
        if is_manifest(&name) {
            let mut text = String::new();
            entry
                .by_ref()
                .take(MAX_MANIFEST)
                .read_to_string(&mut text)
                .map_err(|e| Error::Package(format!("manifest: {e}")))?;
            manifest_text = Some(text);
            continue;
        }
        let Some(rel) = app_file(&name) else {
            continue;
        };
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io_err(parent))?;
        }
        let mut out = std::fs::File::create(&target).map_err(io_err(&target))?;
        std::io::copy(&mut entry, &mut out).map_err(io_err(&target))?;
    }
    let text = manifest_text.ok_or_else(|| Error::Package("no .nuspec".into()))?;
    let manifest = Manifest::parse(&text).ok_or_else(|| Error::Package("the .nuspec has no id or version".into()))?;
    let path = dest.join(MANIFEST_FILE);
    std::fs::write(&path, text).map_err(io_err(&path))?;
    Ok(manifest)
}

/// A `.nuspec` at the top of the package.
fn is_manifest(name: &Path) -> bool {
    name.components().count() == 1 && name.extension().is_some_and(|e| e.eq_ignore_ascii_case("nuspec"))
}

/// The path inside the app folder of a package entry, or `None` for entries that are not app files.
fn app_file(name: &Path) -> Option<PathBuf> {
    let mut parts = name.components();
    if parts.next() != Some(Component::Normal("lib".as_ref())) {
        return None;
    }
    parts.next()?; // lib/<framework>/, "app" in Velopack packages
    let rel: PathBuf = parts.collect();
    let file = rel.file_name()?.to_str()?;
    let skip = rel.components().count() == 1
        && (file.eq_ignore_ascii_case("Squirrel.exe")
            || file.eq_ignore_ascii_case(MANIFEST_FILE)
            || file.ends_with("_ExecutionStub.exe"))
        || file.ends_with(".__symlink")
        || rel
            .components()
            .any(|c| c == Component::Normal(crate::layout::STATE_DIR.as_ref()));
    (!skip).then_some(rel)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use super::*;
    use crate::layout::tests::manifest;

    /// Writes a package like vpk's: nuspec, app files, and the Velopack parts to be skipped.
    pub fn write_nupkg(path: &Path, version: &str, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).expect("create"));
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("Demo.nuspec", opts).expect("start");
        zip.write_all(manifest(version).to_xml().as_bytes()).expect("write");
        for (name, data) in files {
            zip.start_file(format!("lib/app/{name}"), opts).expect("start");
            zip.write_all(data).expect("write");
        }
        for skipped in [
            "lib/app/Squirrel.exe",
            "lib/app/Demo_ExecutionStub.exe",
            "lib/app/sq.version",
            "setup.ico",
        ] {
            zip.start_file(skipped, opts).expect("start");
            zip.write_all(b"skip").expect("write");
        }
        zip.finish().expect("finish");
    }

    #[test]
    fn unpacks_app_files_and_the_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = dir.path().join("Demo-1.0.1-full.nupkg");
        write_nupkg(&pkg, "1.0.1", &[("demo.exe", b"exe"), ("docs/readme.md", b"doc")]);
        let dest = dir.path().join("out");
        let m = unpack_nupkg(&pkg, &dest).expect("unpack");
        assert_eq!(m.version, "1.0.1");
        assert_eq!(std::fs::read(dest.join("demo.exe")).expect("read"), b"exe");
        assert_eq!(std::fs::read(dest.join("docs/readme.md")).expect("read"), b"doc");
        assert!(
            std::fs::read_to_string(dest.join(MANIFEST_FILE))
                .expect("read")
                .contains("<version>1.0.1</version>")
        );
        assert!(!dest.join("Squirrel.exe").exists());
        assert!(!dest.join("Demo_ExecutionStub.exe").exists());
        assert!(!dest.join("setup.ico").exists());
    }

    #[test]
    fn refuses_a_package_without_a_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = dir.path().join("x.nupkg");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&pkg).expect("create"));
        zip.start_file("lib/app/a.exe", zip::write::SimpleFileOptions::default())
            .expect("start");
        zip.finish().expect("finish");
        assert!(matches!(
            unpack_nupkg(&pkg, &dir.path().join("o")),
            Err(Error::Package(_))
        ));
    }

    #[test]
    fn refuses_a_path_that_leaves_the_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = dir.path().join("x.nupkg");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&pkg).expect("create"));
        if zip
            .start_file("../evil.exe", zip::write::SimpleFileOptions::default())
            .is_err()
        {
            return; // the writer already refuses such names
        }
        zip.finish().expect("finish");
        assert!(unpack_nupkg(&pkg, &dir.path().join("o")).is_err());
        assert!(!dir.path().join("evil.exe").exists());
    }

    #[test]
    fn only_lib_entries_are_app_files() {
        assert_eq!(app_file(Path::new("lib/app/a/b.txt")), Some(PathBuf::from("a/b.txt")));
        assert_eq!(app_file(Path::new("_rels/.rels")), None);
        assert_eq!(app_file(Path::new("lib/app/Squirrel.exe")), None);
        assert_eq!(app_file(Path::new("lib/app/.nolumia-update/x")), None);
    }
}
