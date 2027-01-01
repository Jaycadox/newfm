//! Explicit, local lookups. Never infer an owner from a similar package name.
//! In particular, dpkg and XBPS take glob patterns even for an absolute path.
use super::*;
use std::path::{Component, PathBuf};

pub fn package_location(path: &Path) -> bool {
    [
        "/usr",
        "/opt",
        "/etc",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/boot",
        "/var",
        "/snap",
        "/home/linuxbrew/.linuxbrew",
    ]
    .iter()
    .any(|base| path.starts_with(base))
        || path.starts_with(crate::files::home().join(".local/share/flatpak"))
}

fn literal(path: &str) -> String {
    let mut pattern = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}
fn owners(source: Source, path: &str, text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in text.lines().take(4096) {
        let name = match source {
            Pacman | Dnf | Zypper | Ostree | Portage => line.trim(),
            Apt | Xbps => {
                let Some((prefix, filename)) = line.split_once(": ") else {
                    continue;
                };
                if filename != path {
                    continue;
                }
                if source == Xbps {
                    parse::split_version(prefix).0
                } else {
                    prefix
                }
            }
            Apk => {
                let Some((filename, package)) = line.split_once(" is owned by ") else {
                    continue;
                };
                if filename != path {
                    continue;
                }
                parse::split_version(package).0
            }
            _ => continue,
        };
        for name in name.split(", ").take(256) {
            if valid(source, name) && names.len() < 4096 {
                names.push(name.to_owned());
            }
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

fn deployment(path: &Path) -> Option<(Source, String)> {
    let data = crate::files::home().join(".local/share/flatpak/app");
    for (source, root) in [
        (FlatpakUser, data.as_path()),
        (Flatpak, Path::new("/var/lib/flatpak/app")),
        (Snap, Path::new("/snap")),
        (Snap, Path::new("/var/lib/snapd/snap")),
        (Brew, Path::new("/home/linuxbrew/.linuxbrew/Cellar")),
    ] {
        if let Ok(part) = path.strip_prefix(root)
            && let Some(Component::Normal(name)) = part.components().next()
            && let Some(name) = name.to_str()
            && valid(source, name)
        {
            return Some((source, name.to_owned()));
        }
    }
    None
}

pub fn owner(path: &Path, sources: &[Source]) -> Result<(Source, Vec<String>)> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "Choose an absolute file path"
    );
    if let Some((source, name)) = deployment(path)
        && sources.contains(&source)
    {
        return Ok((source, vec![name]));
    }
    let path = path.to_str().context("Package lookup needs a UTF-8 path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "This path cannot be matched to package records"
    );
    let escaped = literal(path);
    let mut tried = false;
    let mut last_error = None;
    for &source in sources {
        if source == Pacman
            && let Some(names) = alpm::owners(path)
        {
            return Ok((source, names));
        }
        let (program, args): (_, &[&str]) = match source {
            Pacman => ("pacman", &["-Qoq", "--", path]),
            Apt => ("dpkg-query", &["-S", "--", &escaped]),
            Zypper | Dnf | Ostree => ("rpm", &["-qf", "--qf", "%{NAME}\\n", "--", path]),
            Xbps => ("xbps-query", &["-o", &escaped]),
            Apk => ("apk", &["info", "--who-owns", path]),
            Portage if runner::executable("qfile").is_some() => ("qfile", &["-Cq", "--", path]),
            _ => continue,
        };
        tried = true;
        match system::query(program, args, 8, 1 << 20, &[0, 1]) {
            Ok(text) => {
                let names = owners(source, path, &text);
                if !names.is_empty() {
                    return Ok((source, names));
                }
            }
            Err(e) => last_error = Some(e),
        }
    }
    if let Some(e) = last_error {
        return Err(e);
    }
    ensure!(tried, "No supported local package database is available");
    bail!("No installed package claims this path")
}

pub fn owner_rows(source: Source, names: &[String], list: &Inventory) -> Vec<usize> {
    list.rows
        .iter()
        .enumerate()
        .filter_map(|(i, pkg)| {
            let name = pkg.name.as_ref();
            let matches = names.binary_search_by(|n| n.as_str().cmp(name)).is_ok()
                || source == Apt
                    && !name.contains(':')
                    && names
                        .iter()
                        .any(|n| n.split_once(':').is_some_and(|(base, _)| base == name));
            (pkg.installed && matches && list.provider(i).is_none_or(|s| s == source)).then_some(i)
        })
        .collect()
}

impl Source {
    pub fn has_manifest(self) -> bool {
        matches!(
            self,
            Pacman | Aur | Apt | Zypper | Dnf | Ostree | Xbps | Apk | Brew
        )
    }
}

/// A view into the manifest, including virtual parents which may only
/// exist as the prefix of a stored path. No PathBuf per file or tree node.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    row: u32,
    end: u16,
    pub descendants: u32,
}

// A single string plus 4 bytes per item. Rendering and filtering this list
// never stats files. Preserve spaces, symlink names and directory markers.
#[derive(Default)]
pub struct Manifest {
    data: String,
    starts: Vec<u32>,
    pub truncated: bool,
}
impl Manifest {
    pub fn references(paths: &[PathBuf]) -> Self {
        let mut text = String::new();
        for path in paths.iter().take(128) {
            if let Some(s) = path
                .to_str()
                .filter(|s| s.starts_with('/') && !s.chars().any(char::is_control))
            {
                text.push_str(s);
                text.push('\n');
            }
        }
        Self::parse(Pacman, &text)
    }
    pub(super) fn relative(text: &str) -> Self {
        Self::parse_lines(Pacman, text, true)
    }
    fn parse(source: Source, text: &str) -> Self {
        Self::parse_lines(source, text, false)
    }
    fn parse_lines(source: Source, text: &str, relative: bool) -> Self {
        let mut m = Self {
            data: String::with_capacity(
                text.len() + if relative { text.len() / 12 + 1 } else { 0 },
            ),
            ..Self::default()
        };
        for line in text.lines() {
            let line = if source == Xbps {
                line.split_once(" -> ").map_or(line, |(link, _)| link)
            } else {
                line
            };
            if line.is_empty()
                || line.len() > 4096
                || line.chars().any(char::is_control)
                || line.contains('\u{fffd}')
            {
                continue;
            }
            if source == Apk && !line.starts_with('/') {
                if line.ends_with(" contains:") || line.contains(" contains: ") {
                    continue;
                }
            } else if !relative && !line.starts_with('/') {
                continue;
            }
            if matches!(line, "/" | "/." | ".")
                || line.contains("//")
                || line.contains("/./")
                || line.ends_with("/.")
                || line.starts_with("./")
                || Path::new(line)
                    .components()
                    .any(|c| c == Component::ParentDir)
            {
                continue;
            }
            if m.starts.len() >= 250_000 {
                m.truncated = true;
                break;
            }
            m.starts.push(m.data.len() as u32);
            if !line.starts_with('/') {
                m.data.push('/');
            }
            m.data.push_str(line);
        }
        m
    }
    pub fn load(source: Source, package: &Package) -> Result<Self> {
        let name = package.name.as_ref();
        ensure!(
            package.installed && valid(source, name),
            "Select an installed package"
        );
        if matches!(source, Pacman | Aur)
            && let Some(list) = alpm::manifest(package)
        {
            return Ok(list);
        }
        let (program, args): (_, &[&str]) = match source {
            Pacman | Aur => ("pacman", &["-Qlq", "--", name]),
            Apt => ("dpkg-query", &["-L", "--", name]),
            Zypper | Dnf | Ostree => ("rpm", &["-ql", "--", name]),
            Xbps => ("xbps-query", &["-f", name]),
            Apk => ("apk", &["info", "-L", name]),
            Brew => ("brew", &["list", "--verbose", "--formula", name]),
            _ => bail!("No local file list for this source"),
        };
        let text = system::query(program, args, 12, 24 << 20, &[0])?;
        Ok(Self::parse(source, &text))
    }
    pub fn len(&self) -> usize {
        self.starts.len()
    }
    pub fn path(&self, i: usize) -> Option<&str> {
        let start = *self.starts.get(i)? as usize;
        let end = self
            .starts
            .get(i + 1)
            .map_or(self.data.len(), |n| *n as usize);
        self.data.get(start..end)
    }
    pub fn item_path(&self, item: Item) -> Option<&str> {
        self.path(item.row as usize)?.get(..item.end as usize)
    }
    /// Empty query projects the recorded files onto one directory. A
    /// nonempty query searches the entire subtree, never the host filesystem.
    pub fn browse(&self, parent: &str, query: &str, live: impl Fn() -> bool) -> Vec<Item> {
        if !parent.starts_with('/') || !parent.ends_with('/') {
            return vec![];
        }
        let query = query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut seen = std::collections::HashMap::<&str, Item>::new();
        let mut scratch = String::new();
        for i in 0..self.len() {
            if i % 512 == 0 && !live() {
                return vec![];
            }
            let path = self.path(i).unwrap();
            let Some(rest) = path.strip_prefix(parent).filter(|rest| !rest.is_empty()) else {
                continue;
            };
            let part = if terms.is_empty() {
                rest.find('/')
                    .map_or(path, |at| &path[..parent.len() + at + 1])
            } else {
                scratch.clear();
                if path.is_ascii() {
                    scratch.push_str(path);
                    scratch.make_ascii_lowercase();
                } else {
                    scratch.extend(path.chars().flat_map(char::to_lowercase));
                }
                if !terms.iter().all(|term| scratch.contains(term)) {
                    continue;
                }
                path
            };
            let key = part.trim_end_matches('/');
            let node = seen.entry(key).or_insert(Item {
                row: i as u32,
                end: part.len() as u16,
                descendants: 0,
            });
            // dpkg and rpm often list a directory without a trailing slash.
            // A longer child path is also evidence that this is a folder.
            if part.len() > node.end as usize {
                node.row = i as u32;
                node.end = part.len() as u16;
            }
            node.descendants += u32::from(path.len() > part.len());
        }
        let mut rows = seen.into_values().collect::<Vec<_>>();
        if !live() {
            return vec![];
        }
        rows.sort_unstable_by_key(|&item| {
            let p = self.item_path(item).unwrap();
            (!p.ends_with('/'), p)
        });
        rows
    }
}

pub fn install_folder(source: Source, package: &Package) -> Result<PathBuf> {
    let name = package.name.as_ref();
    ensure!(
        package.installed && valid(source, name),
        "Select an installed package"
    );
    let path = match source {
        Flatpak | FlatpakUser => PathBuf::from(
            system::read(
                "flatpak",
                &[
                    "info",
                    source.scope(),
                    "--show-location",
                    &package.flatpak_ref()?,
                ],
            )?
            .trim_end(),
        ),
        Snap => ["/snap", "/var/lib/snapd/snap"]
            .into_iter()
            .map(|dir| Path::new(dir).join(name).join("current"))
            .find(|dir| dir.is_dir())
            .context("Snap mount unavailable")?,
        _ => bail!("No installation folder for this source"),
    };
    ensure!(
        path.is_absolute() && path.is_dir(),
        "Installation folder unavailable"
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owners_are_exact_and_can_be_shared() {
        let path = "/usr/lib/a [*]?";
        assert_eq!(literal(path), r"/usr/lib/a \[\*\]\?");
        let names = owners(
            Apt,
            path,
            "libred:amd64, red-data: /usr/lib/a [*]?\nother: /usr/lib/a 0\nred-data: /usr/lib/a [*]?\n--no: /usr/lib/a [*]?",
        );
        assert_eq!(names, ["libred:amd64", "red-data"]);
        let mut list = Inventory::default();
        for name in ["libred:amd64", "libred:i386", "red-data", "red-data-old"] {
            list.rows.push(Package::new(name, "", "", "", true));
        }
        assert_eq!(owner_rows(Apt, &names, &list), [0, 2]);
        assert_eq!(
            owners(Apk, "/bin/sh", "/bin/sh is owned by busybox-1.37.0-r12"),
            ["busybox"]
        );
        assert_eq!(
            owners(Xbps, "/usr/bin/app", "test-app-4.1_1: /usr/bin/app"),
            ["test-app"]
        );
        assert_eq!(owners(Pacman, path, "ok\n--bad\nok\n../../bad\n"), ["ok"]);
        assert!(owner(Path::new("/usr/../bin/echo"), &[Pacman]).is_err());
    }
    #[test]
    fn package_deployments_keep_their_scope() {
        let user = crate::files::home().join(
            ".local/share/flatpak/app/app.example.Paint/x86_64/stable/active/files/bin/paint",
        );
        assert_eq!(
            deployment(&user),
            Some((FlatpakUser, "app.example.Paint".into()))
        );
        assert_eq!(
            deployment(Path::new(
                "/var/lib/flatpak/app/app.example.Paint/current/active"
            )),
            Some((Flatpak, "app.example.Paint".into()))
        );
        assert_eq!(
            deployment(Path::new("/var/lib/snapd/snap/test-app/20/bin")),
            Some((Snap, "test-app".into()))
        );
        assert_eq!(deployment(Path::new("/snap/--flag/9")), None);
    }
    #[test]
    fn virtual_directories_are_scoped_and_inferred_without_probing_disk() {
        let files = Manifest::parse(
            Apt,
            "/usr\n/usr/bin\n/usr/bin/code\n/usr/bin/code-extra\n/usr/share/icons/t.png\n/usr/share/icons/\n/usr/binutils/as\n/usr/../private\n//usr/unwanted\n/usr/./other\n/opt/雪/f\n/off\n",
        );
        let paths = |p: &str, q: &str| {
            files
                .browse(p, q, || true)
                .into_iter()
                .map(|n| files.item_path(n).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths("/", ""), ["/opt/", "/usr/", "/off"]);
        assert_eq!(
            paths("/usr/", ""),
            ["/usr/bin/", "/usr/binutils/", "/usr/share/"]
        );
        assert_eq!(
            paths("/usr/bin/", ""),
            ["/usr/bin/code", "/usr/bin/code-extra"]
        );
        assert_eq!(paths("/usr/", "share t.png"), ["/usr/share/icons/t.png"]);
        assert!(paths("/usr/bin/", "binutils").is_empty());
        assert_eq!(paths("/opt/", ""), ["/opt/雪/"]);
        assert_eq!(files.browse("/usr/", "", || true)[0].descendants, 2);
    }
    #[test]
    fn stored_paths_keep_unusual_names_and_filter_without_disk_probes() {
        let files = Manifest::parse(
            Pacman,
            "/usr/bin/\n/usr/bin/a [*]?\n/share/中文/Étoile test.toml\n/var/../etc/shadow\n/\n/.\nnot-a-path\n",
        );
        assert_eq!(files.len(), 3);
        assert_eq!(files.path(1), Some("/usr/bin/a [*]?"));
        assert_eq!(files.path(2), Some("/share/中文/Étoile test.toml"));
        assert_eq!(files.path(3), None);
        let matches = files.browse("/", "éTOILE 中文 toml", || true);
        assert_eq!(matches.len(), 1);
        assert_eq!(
            files.item_path(matches[0]),
            Some("/share/中文/Étoile test.toml")
        );
        assert_eq!(files.browse("/", "bin", || true).len(), 2);
        assert!(files.browse("/", "bin", || false).is_empty());
        let files = Manifest::parse(
            Apk,
            "busybox-1.37.0-r12 contains:\nbin/sh\n/usr/share/doc/BusyBox.txt\n",
        );
        assert_eq!(files.len(), 2);
        assert_eq!(files.path(0), Some("/bin/sh"));
    }
}
