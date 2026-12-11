# nolumia-update

A small self-made updater and installer for Windows desktop apps written in Rust. It took the
place of Velopack in RustEdit and ArcFolder, and stays compatible with copies Velopack installed.

- **Check**: reads `releases.win.json` from a feed folder (with any headers, such as a bearer token).
- **Download**: fetches the full `.nupkg`, checks its size and SHA-256, unpacks it next to the app
  in `.nolumia-update/pending`.
- **Update**: after the app exits, a copy of its exe swaps the files in, undoing everything if a
  file cannot be moved, and can start the app again.
- **Install** (Windows): `Setup.cmd` in the Setup zip runs `<app>.exe --nolumia-install`, which copies
  the app to `%LocalAppData%\<Id>\current` and adds Start menu and desktop shortcuts and an entry in
  Settings ▸ Apps.
- **Pack** (CI, feature `pack`): `nolumia-pack` writes the nupkg, `releases.win.json`, and the
  Portable and Setup zips.
- **Release notes**: `nolumia-pack --notes notes.md` puts what changed into `releases.win.json`
  (Velopack's `NotesMarkdown` field); a found `Release` carries it as `notes`, for the app to show.

```rust
const APP: nolumia_update::AppInfo = nolumia_update::AppInfo {
    id: "RustEdit", title: "RustEdit", main_exe: "rustedit.exe", publisher: "Nolumia",
};

fn main() {
    // First thing: handles --nolumia-* and Velopack's --veloapp-* arguments and exits for them.
    nolumia_update::startup(&APP, Default::default(), |_hook| {});
    // …
    if let Some(inst) = nolumia_update::Installation::current() {
        let feed = nolumia_update::Feed::new("https://example.com/releases/").bearer("token");
        if let Ok(Some(release)) = inst.check(&feed) {
            let _ = inst.download(&feed, &release);
        }
        // On exit: swap it in once this process has ended.
        let _ = inst.apply_on_exit(None);
    }
}
```

Packing in CI:

```sh
cargo install --locked --git https://github.com/kiyoteruhosoda/nolumia-rust-update --tag v0.2.0 --features pack nolumia-update
nolumia-pack --id RustEdit --version 0.4.460 --main-exe rustedit.exe --dir pack --out Releases --notes notes.md
```

MIT License.
