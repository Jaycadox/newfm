//! DLL mod loaders use Wine's native-then-builtin preference. Keep this
//! per game. Neither the Wine registry nor a global shell profile is changed.
use super::*;
use std::{ops::Range, os::unix::fs::OpenOptionsExt};

const VARIABLE: &str = "WINEDLLOVERRIDES";
const LOADERS: &[&str] = &[
    "dinput8",
    "dinput",
    "dsound",
    "ddraw",
    "version",
    "winmm",
    "winhttp",
    "wininet",
    "dxgi",
    "d3d8",
    "d3d9",
    "d3d10",
    "d3d10_1",
    "d3d11",
    "d3d12",
    "d3dcompiler_43",
    "d3dcompiler_47",
    "xinput1_1",
    "xinput1_2",
    "xinput1_3",
    "xinput1_4",
    "xinput9_1_0",
    "bink2w32",
    "bink2w64",
    "binkw32",
    "binkw64",
    "opengl32",
    "dbghelp",
    "winspool",
    "msacm32",
    "avifil32",
    "cryptbase",
    "hid",
    "iphlpapi",
    "dwmapi",
    "wtsapi32",
    "xaudio2_7",
    "xaudio2_8",
    "xaudio2_9",
    "x3daudio1_7",
    "xapofx1_5",
    "xinputuap",
    "xlive",
    "vorbisfile",
    "win32u",
    "wined3d",
    "d3dx9_43",
    "powrprof",
    "msimg32",
    "wintrust",
    "uxtheme",
    "profapi",
    "winhttpmod",
    "d3dcompiler_46",
    "wsock32",
];

pub fn supported(e: &crate::Entry) -> bool {
    e.regular && !e.link && e.ext == "dll" && loader(&e.path).is_some()
}
pub fn loader(path: &Path) -> Option<&'static str> {
    if !path.extension()?.eq_ignore_ascii_case("dll") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    LOADERS
        .iter()
        .copied()
        .find(|s| stem.eq_ignore_ascii_case(s))
}
pub fn valid(name: &str) -> bool {
    LOADERS.contains(&name)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    ctime: i64,
    nanos: i64,
}
impl Stamp {
    pub fn of(m: &fs::Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.size(),
            ctime: m.ctime(),
            nanos: m.ctime_nsec(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    pub name: &'static str,
    pub arch: &'static str,
    pub stamp: Stamp,
}
pub(super) fn open(path: &Path) -> Result<fs::File> {
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    ensure!(f.metadata()?.is_file(), "Choose a regular DLL");
    Ok(f)
}
impl Candidate {
    pub fn inspect(path: &Path) -> Result<Self> {
        let name = loader(path).context("Unknown mod loader")?;
        let mut f = open(path)?;
        let stamp = Stamp::of(&f.metadata()?);
        let mut header = [0; 64];
        f.read_exact(&mut header)?;
        let arch = detection::architecture(&mut f, &header, true)?;
        ensure!(
            matches!(arch, "x86" | "x64" | "ARM64" | "ARM64EC"),
            "Unknown DLL architecture"
        );
        Ok(Self {
            path: path.into(),
            name,
            arch,
            stamp,
        })
    }
    pub fn matches(&self, exe: &Path) -> bool {
        exe.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && !detection::is_setup(exe)
            && Program::inspect(exe).is_ok_and(|p| p.architecture == self.arch)
    }
    pub fn nearby(&self) -> Vec<PathBuf> {
        let Some(folder) = self.path.parent() else {
            return vec![];
        };
        let mut items = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .take(4096)
            .filter(|e| {
                e.path()
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
                    && e.file_type().is_ok_and(|t| t.is_file())
            })
            .take(128)
            .map(|e| e.path())
            .filter(|p| self.matches(p))
            .collect::<Vec<_>>();
        items.sort_by_cached_key(|p| {
            let name = crate::files::label(p).to_ascii_lowercase();
            (
                [
                    "crash",
                    "launcher",
                    "config",
                    "helper",
                    "report",
                    "editor",
                    "benchmark",
                    "unins",
                ]
                .iter()
                .any(|s| name.contains(s)),
                !name.ends_with("-shipping.exe"),
                name,
            )
        });
        items
    }
}

// A Steam launch string can be arbitrary shell syntax. Edit only one simple
// literal variable. Refuse to flatten substitutions, re-quote the command,
// expand shell variables or touch assignments after the actual game starts.
fn assignment(text: &str) -> Result<Option<(Range<usize>, &str)>> {
    let Some(at) = text.find(VARIABLE) else {
        return Ok(None);
    };
    let before = &text[..at];
    let after = &text[at + VARIABLE.len()..];
    ensure!(
        !after.contains(VARIABLE)
            && !before.contains("%command%")
            && (before.is_empty() || before.ends_with(char::is_whitespace))
            && shell_words::split(before).is_ok()
            && after.starts_with('='),
        "Edit WINEDLLOVERRIDES directly in launch options"
    );
    let rest = &after[1..];
    let (value, len) = if let Some(quote @ ('"' | '\'')) = rest.chars().next() {
        let end = rest[1..]
            .find(quote)
            .context("Check the quotes around WINEDLLOVERRIDES")?
            + 1;
        (&rest[1..end], end + 1)
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        ensure!(
            !rest[..end].contains(';'),
            "Quote the list of DLL overrides in launch options"
        );
        (&rest[..end], end)
    };
    ensure!(
        (len == rest.len() || rest[len..].starts_with(char::is_whitespace))
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".*_-,=; ".contains(c)),
        "Edit this custom WINEDLLOVERRIDES value directly in launch options"
    );
    Ok(Some((at..at + VARIABLE.len() + 1 + len, value)))
}
fn same(name: &str, other: &str) -> bool {
    let clean = other.trim().trim_start_matches('*');
    clean.eq_ignore_ascii_case(name)
        || clean
            .rsplit_once('.')
            .is_some_and(|(s, ext)| ext.eq_ignore_ascii_case("dll") && s.eq_ignore_ascii_case(name))
}
fn native(value: &str, name: &str) -> bool {
    value
        .split(';')
        .rev()
        .filter_map(|r| r.split_once('='))
        .find_map(|(names, rule)| {
            names.split(',').any(|s| same(name, s)).then(|| {
                matches!(
                    rule.split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "n" | "native"
                )
            })
        })
        .unwrap_or(false)
}
fn merge(value: &str, name: &str, rule: Option<&str>) -> String {
    let mut parts = vec![];
    for item in value.split(';').filter(|s| !s.trim().is_empty()) {
        if let Some((keys, old)) = item.split_once('=')
            && keys.split(',').any(|s| same(name, s))
        {
            let keep = keys
                .split(',')
                .filter(|s| !same(name, s))
                .collect::<Vec<_>>()
                .join(",");
            if !keep.is_empty() {
                parts.push(format!("{keep}={old}"))
            }
        } else {
            parts.push(item.to_owned())
        }
    }
    if let Some(r) = rule {
        parts.push(format!("{name}={r}"))
    }
    parts.join(";")
}
pub fn active(text: &str, name: &str) -> Result<bool> {
    Ok(assignment(text)?.is_some_and(|(_, v)| native(v, name)))
}
pub fn steam_args(text: &str, name: &str, enabled: bool) -> Result<String> {
    ensure!(valid(name), "Unknown mod loader");
    ensure!(
        text.matches("%command%").count() <= 1 && shell_words::split(text).is_ok(),
        "Check the Steam launch options"
    );
    let old = assignment(text)?;
    if old.as_ref().is_some_and(|(_, v)| native(v, name)) == enabled {
        return Ok(text.to_owned());
    }
    let value = merge(
        old.as_ref().map_or("", |(_, v)| v),
        name,
        enabled.then_some("n,b"),
    );
    let setting = if value.is_empty() {
        String::new()
    } else {
        format!("{VARIABLE}=\"{value}\"")
    };
    let mut out = String::new();
    if let Some((range, _)) = old {
        ensure!(
            text.contains("%command%"),
            "Add %command% after the existing overrides first"
        );
        out.push_str(&text[..range.start]);
        out.push_str(&setting);
        let tail = &text[range.end..];
        out.push_str(if setting.is_empty() {
            tail.strip_prefix(' ').unwrap_or(tail)
        } else {
            tail
        });
    } else {
        out.push_str(&setting);
        if !text.contains("%command%") {
            out.push_str(" %command%")
        }
        if !text.is_empty() {
            out.push(' ');
            out.push_str(text)
        }
    }
    Ok(out)
}
pub(super) fn for_profile(current: &str, p: &Profile) -> String {
    let mut value = current.to_owned();
    if p.wine_d3d {
        for n in ["d3d11", "d3d10core", "dxgi", "d3d9"] {
            value = merge(&value, n, Some("b"));
        }
    }
    for n in &p.dlls {
        value = merge(&value, n, Some("n,b"))
    }
    value
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_only_the_loader_and_preserves_wrappers_and_arguments() -> Result<()> {
        let base = r#"gamescope -f -- %command% --title "Moon rise""#;
        let one = steam_args(base, "version", true)?;
        let two = steam_args(&one, "dinput8", true)?;
        assert_eq!(
            two,
            format!(r#"WINEDLLOVERRIDES="version=n,b;dinput8=n,b" {base}"#)
        );
        assert!(active(&two, "version")? && active(&two, "dinput8")?);
        assert_eq!(steam_args(&two, "version", true)?, two);
        assert_eq!(steam_args(&two, "dinput8", false)?, one);
        assert_eq!(steam_args(&one, "version", false)?, base);
        assert_eq!(
            steam_args("-skip", "winhttp", true)?,
            r#"WINEDLLOVERRIDES="winhttp=n,b" %command% -skip"#
        );
        assert_eq!(
            steam_args(
                "env WINEDLLOVERRIDES='foo,*DiNpUt8.DLL=b;bar=' %command%",
                "dinput8",
                true
            )?,
            r#"env WINEDLLOVERRIDES="foo=b;bar=;dinput8=n,b" %command%"#
        );
        for bad in [
            r#"WINEDLLOVERRIDES="$VAR" %command%"#,
            "WINEDLLOVERRIDES=x=b WINEDLLOVERRIDES=y=b %command%",
            "WINEDLLOVERRIDES=foo=b;bar=n %command%",
            "%command% WINEDLLOVERRIDES=foo=b",
        ] {
            assert!(steam_args(bad, "version", true).is_err())
        }
        Ok(())
    }
    #[test]
    fn merges_with_game_and_inherited_rules_without_clobbering() {
        let profile = Profile {
            wine_d3d: true,
            dlls: vec!["version".into(), "dxgi".into()],
            ..Default::default()
        };
        let out = for_profile("foo,VERSION=b;bar=n,b;dinput8=n,b", &profile);
        assert_eq!(
            out,
            "foo=b;bar=n,b;dinput8=n,b;d3d11=b;d3d10core=b;d3d9=b;version=n,b;dxgi=n,b"
        );
    }
    #[test]
    fn pairs_real_pe_headers_and_rejects_installers_links_and_wrong_bitness() -> Result<()> {
        let d = tempfile::tempdir()?;
        let dll = d.path().join("DINPUT8.DLL");
        let mut b = [0; 128];
        b[..2].copy_from_slice(b"MZ");
        b[60] = 64;
        b[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        b[87] = 0x20;
        fs::write(&dll, b)?;
        let candidate = Candidate::inspect(&dll)?;
        assert_eq!(candidate.name, "dinput8");
        let game = d.path().join("Moon.exe");
        fs::write(&game, b)?;
        assert!(!candidate.matches(&game));
        b[87] = 0;
        fs::write(&game, b)?;
        fs::write(d.path().join("setup.exe"), b)?;
        let link = d.path().join("version.dll");
        std::os::unix::fs::symlink(&dll, &link)?;
        assert!(Candidate::inspect(&link).is_err());
        b[68..70].copy_from_slice(&[0x4c, 1]);
        fs::write(d.path().join("moon32.exe"), b)?;
        assert_eq!(candidate.nearby(), [game]);
        fs::write(&dll, b)?;
        assert!(Candidate::inspect(&dll).is_err());
        Ok(())
    }
}

// User-dirs files are data, never source shell fragments from them. Do not
// attach a watch to the whole home directory if XDG downloads are disabled.
pub fn downloads() -> Vec<PathBuf> {
    let policy = crate::prefetch::Metadata::snapshot();
    let home = home();
    let mut paths = vec![home.join("Downloads")];
    let users = xdg("XDG_CONFIG_HOME", ".config").with_file_name("user-dirs.dirs");
    let mut text = String::new();
    if let Some(file) = policy.file(&users)
        && file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 64 << 10)
        && file.take(64 << 10).read_to_string(&mut text).is_ok()
        && let Some(value) = text
            .lines()
            .map(str::trim)
            .find_map(|line| line.strip_prefix("XDG_DOWNLOAD_DIR="))
        && let Some(dir) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'))
    {
        let path = dir
            .strip_prefix("$HOME/")
            .map_or_else(|| PathBuf::from(dir), |d| home.join(d));
        if path != home && path != Path::new("/") && !paths.contains(&path) {
            paths.push(path)
        }
    }
    paths.retain(|p| policy.directory(p));
    paths
}
pub fn destinations(op: &crate::Operation, files: &mut Vec<PathBuf>) {
    use crate::Operation;
    let mut add = |path: &Path| {
        if files.len() < 32 && loader(path).is_some() && !files.iter().any(|p| p == path) {
            files.push(path.to_owned())
        }
    };
    match op {
        Operation::Batch(pairs) => {
            for (_, dst) in pairs {
                add(dst)
            }
        }
        Operation::Rename(_, dst) => add(dst),
        Operation::Paste(paths, dir, _) => {
            for p in paths {
                if loader(p).is_some()
                    && let Some(name) = p.file_name()
                {
                    add(&dir.join(name))
                }
            }
        }
        _ => {}
    }
}
pub fn suggest(path: &Path, policy: &crate::prefetch::Metadata) -> Option<Candidate> {
    if loader(path).is_none()
        || path.ancestors().any(|d| {
            d.ends_with("drive_c/windows")
                || d.ends_with("redist")
                || d.ends_with("_CommonRedist")
                || d.ends_with("compatibilitytools.d")
                || d.ends_with("Trash/files")
                || d.file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b".newfm-"))
        })
    {
        return None;
    }
    let current = policy.file(path)?.metadata().ok()?;
    let candidate = Candidate::inspect(path).ok()?;
    (Stamp::of(&current) == candidate.stamp).then_some(candidate)
}
