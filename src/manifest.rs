//! The package manifest (a `NuGet` nuspec), kept next to the exe as `sq.version`.
//!
//! Only a few plain elements are read and written, so this does not pull in an XML parser.

/// The fields of a nuspec that matter here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub title: String,
    pub authors: String,
    pub main_exe: String,
}

impl Manifest {
    /// Reads the manifest from nuspec text. `None` when id or version is missing.
    #[must_use]
    pub fn parse(xml: &str) -> Option<Self> {
        let id = element(xml, "id")?;
        let version = element(xml, "version")?;
        Some(Self {
            title: element(xml, "title").unwrap_or_else(|| id.clone()),
            authors: element(xml, "authors").unwrap_or_default(),
            main_exe: element(xml, "mainExe").unwrap_or_default(),
            id,
            version,
        })
    }

    /// The nuspec text, with the fields Velopack's own packer writes, so old Velopack copies
    /// accept the package and keep their shortcuts.
    #[must_use]
    pub fn to_xml(&self) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <package xmlns=\"http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd\">\n\
             <metadata>\n\
             <id>{id}</id>\n\
             <title>{title}</title>\n\
             <description>{title}</description>\n\
             <authors>{authors}</authors>\n\
             <version>{version}</version>\n\
             <channel>win</channel>\n\
             <mainExe>{main_exe}</mainExe>\n\
             <os>win</os>\n\
             <rid>win-x64</rid>\n\
             <shortcutLocations>Desktop,StartMenuRoot</shortcutLocations>\n\
             <shortcutAumid>velopack.{id}</shortcutAumid>\n\
             <machineArchitecture>x64</machineArchitecture>\n\
             </metadata>\n\
             </package>\n",
            id = escape(&self.id),
            title = escape(&self.title),
            authors = escape(&self.authors),
            version = escape(&self.version),
            main_exe = escape(&self.main_exe),
        )
    }
}

/// The text of the first `<name>…</name>`, unescaped and trimmed.
fn element(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    let text = unescape(xml[start..end].trim());
    (!text.is_empty()).then_some(text)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    const VPK: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd">
<metadata>
<id>RustEdit</id>
<title>RustEdit</title>
<description>RustEdit</description>
<authors>RustEdit</authors>
<version>0.4.459</version>
<channel>win</channel>
<mainExe>rustedit.exe</mainExe>
<os>win</os>
</metadata>
</package>"#;

    #[test]
    fn reads_a_manifest_written_by_vpk() {
        let m = Manifest::parse(VPK).expect("parses");
        assert_eq!(m.id, "RustEdit");
        assert_eq!(m.version, "0.4.459");
        assert_eq!(m.main_exe, "rustedit.exe");
        assert_eq!(m.title, "RustEdit");
    }

    #[test]
    fn writes_what_it_reads() {
        let m = Manifest {
            id: "ArcFolder".into(),
            version: "1.0.100".into(),
            title: "Arc & Folder".into(),
            authors: "Nolumia".into(),
            main_exe: "arcfolder.exe".into(),
        };
        assert_eq!(Manifest::parse(&m.to_xml()), Some(m));
    }

    #[test]
    fn needs_id_and_version() {
        assert_eq!(Manifest::parse("<package><id>x</id></package>"), None);
        assert_eq!(Manifest::parse("not xml"), None);
    }
}
