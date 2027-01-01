use super::*;
use Page::*;
fn run(program: &str, args: &[&str]) -> Result<String> {
    system::query(program, args, 32, 40 << 20, &[0])
}
fn pacman(
    s: Source,
    page: Page,
    search: &str,
    online: bool,
    note: &mut String,
) -> Result<Vec<Package>> {
    let data = match (s, page) {
        (Aur, Discover) => {
            let mut results = if let Ok(bin) = Source::aur_helper() {
                let data = system::query(
                    bin,
                    &["-Ss", "--aur", "--color", "never", "--", search],
                    25,
                    8 << 20,
                    &[0, 1],
                )?;
                parse::arch(&data, page)
            } else {
                *note = "AUR metadata only · Install paru or yay to build packages".to_owned();
                let part = percent_encoding::utf8_percent_encode(
                    search,
                    percent_encoding::NON_ALPHANUMERIC,
                );
                let url = format!("https://aur.archlinux.org/rpc/v5/search/{part}?by=name-desc");
                let data = system::query(
                    "curl",
                    &[
                        "-q",
                        "--proto",
                        "=https",
                        "--max-time",
                        "15",
                        "--fail",
                        "--silent",
                        &url,
                    ],
                    18,
                    4 << 20,
                    &[0],
                )?;
                parse::aur(&data)?
            };
            let local = run("pacman", &["-Qq"])?;
            let installed = local.lines().collect::<HashSet<_>>();
            for row in &mut results {
                row.installed = installed.contains(row.name.as_ref())
            }
            return Ok(results);
        }
        (Aur, Installed) => {
            *note="Foreign packages · Includes manual installs and packages outside the configured repositories".into();
            system::query("pacman", &["-Qm", "--color", "never"], 10, 8 << 20, &[0, 1])?
        }
        (Aur, Updates) => system::query(
            Source::aur_helper()?,
            &["-Qua", "--color", "never"],
            32,
            8 << 20,
            &[0, 1],
        )?,
        (Pacman, Discover) => run("pacman", &["-Ss", "--color", "never"])?,
        (Pacman, Installed) => {
            if let Some(rows) = alpm::packages() {
                return Ok(rows);
            }
            run("pacman", &["-Qs", "--color", "never"])?
        }
        (Pacman, Updates) if online && runner::executable("checkupdates").is_some() => {
            *note = "Checked against a separate, freshly synchronized database".into();
            system::query("checkupdates", &["--nocolor"], 60, 8 << 20, &[0, 2])?
        }
        (Pacman, Updates) => {
            *note =
                "Local package databases · Update all refreshes repositories and upgrades together"
                    .into();
            system::query("pacman", &["-Qu", "--color", "never"], 10, 8 << 20, &[0, 1])?
        }
        _ => unreachable!(),
    };
    Ok(parse::arch(&data, page))
}
fn remote_query(s: Source, query: &str) -> Result<()> {
    ensure!(
        (2..=100).contains(&query.len())
            && !query.starts_with('-')
            && query
                .chars()
                .all(|c| c.is_alphanumeric() || " _.-".contains(c)),
        "Use 2–100 letters, numbers, spaces, hyphens, underscores or dots for {} searches",
        s.name()
    );
    Ok(())
}
fn flatpak(s: Source, page: Page, online: bool, local: Option<&[Package]>) -> Result<Vec<Package>> {
    // Flatpak --cached still falls back to a network request when a
    // remote has no summary. Only load remote refs on an explicit request.
    ensure!(
        page == Installed || online,
        "Refresh to contact configured remotes"
    );
    let scope = s.scope();
    let cols = "--columns=application:f,name:f,version:f,origin:f,branch:f,description:f";
    let from_cli;
    let installed = if let Some(rows) = local {
        rows
    } else {
        let output = run("flatpak", &["list", scope, "--app", cols])?;
        from_cli = parse::other(s, Installed, &output);
        if page == Installed {
            return Ok(from_cli);
        }
        &from_cli
    };
    let mut args = vec!["remote-ls", scope, "--app", cols];
    if page == Updates {
        args.push("--updates")
    }
    let data = run("flatpak", &args)?;
    let mut entries = parse::other(s, page, &data);
    let keys = installed
        .iter()
        .map(|p| ((&p.name, &p.branch, &p.repo), &p.version))
        .collect::<std::collections::HashMap<_, _>>();
    for p in &mut entries {
        if let Some(v) = keys.get(&(&p.name, &p.branch, &p.repo)) {
            p.installed = true;
            if page == Updates {
                p.version = (*v).clone()
            }
        }
    }
    Ok(entries)
}
fn portage_local() -> Result<Vec<Package>> {
    let mut list = vec![];
    for category in std::fs::read_dir("/var/db/pkg")?.flatten() {
        let Some(cat) = category
            .file_name()
            .to_str()
            .filter(|s| system::safe_name(s))
            .map(str::to_owned)
        else {
            continue;
        };
        if !category.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for pkg in std::fs::read_dir(category.path())?.flatten() {
            let text = pkg.file_name();
            let Some(text) = text.to_str() else { continue };
            let (n, version) = parse::split_version(text);
            list.push(Package::new(&format!("{cat}/{n}"), version, "", "", true))
        }
    }
    Ok(list)
}
fn rpm_ostree_local() -> Result<Vec<Package>> {
    let mut rows = parse::other(
        Ostree,
        Installed,
        &run(
            "rpm",
            &[
                "-qa",
                "--qf",
                "%{NAME}\\t%{VERSION}-%{RELEASE}\\tbase\\t%{SUMMARY}\\n",
            ],
        )?,
    );
    if let Ok(data) = run("rpm-ostree", &["status", "--json"]) {
        let data: serde_json::Value = serde_json::from_str(&data)?;
        if let Some(deploy) = data["deployments"]
            .as_array()
            .and_then(|l| l.iter().find(|d| d["booted"] == true))
        {
            let names = deploy["requested-packages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .collect::<HashSet<_>>();
            for r in &mut rows {
                if names.contains(r.name.as_ref()) {
                    r.repo = "layered".into()
                }
            }
        }
    }
    Ok(rows)
}
// Nix and Guix resolve an entire profile in one transaction. Let them
// report the dry run rather than deriving upgrades from version strings.
fn check_profile(s: Source) -> Result<String> {
    let (program, args) = match s {
        Nix => ("nix", &["profile", "upgrade", "--all", "--dry-run"][..]),
        Guix => ("guix", &["upgrade", "--dry-run"][..]),
        _ => bail!("Unsupported package profile"),
    };
    let mut cmd = system::command(program)?;
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let (status, mut out, err) =
        crate::helper::capture(&mut cmd, std::time::Duration::from_secs(60), 2 << 20)?;
    out.extend(err);
    let text = String::from_utf8_lossy(&out)
        .trim()
        .lines()
        .take(8)
        .collect::<Vec<_>>()
        .join("  ·  ");
    ensure!(status.success(), "{} profile · {text}", s.name());
    Ok(if text.is_empty() {
        "No pending changes reported".to_string()
    } else {
        text.chars().take(600).collect()
    })
}
pub fn load(s: Source, page: Page, query: &str, online: bool) -> Result<Inventory> {
    read_catalog(s, page, query, online, None)
}
pub(super) fn read_catalog(
    s: Source,
    page: Page,
    query: &str,
    online: bool,
    known: Option<&[Package]>,
) -> Result<Inventory> {
    let query = query.trim();
    if page == Discover && s.explicit_search() {
        remote_query(s, query)?
    }
    let mut note = String::new();
    let mut rows = match s {
        Pacman | Aur => pacman(s, page, query, online, &mut note)?,
        Apt => {
            let data = match page {
                Installed => run(
                    "dpkg-query",
                    &[
                        "-W",
                        "-f=${db:Status-Abbrev}\\t${binary:Package}\\t${Version}\\t${binary:Summary}\\n",
                    ],
                )?,
                Discover => run("apt", &["list"])?,
                Updates => run("apt", &["list", "--upgradable"])?,
            };
            parse::apt(&data, page)
        }
        Flatpak | FlatpakUser => flatpak(s, page, online, known)?,
        Xbps => {
            let data = match page {
                Installed => run("xbps-query", &["-l"])?,
                Discover => run("xbps-query", &["-Rs", "."])?,
                Updates => run("xbps-install", &["-un"])?,
            };
            parse::other(s, page, &data)
        }
        Dnf => {
            let spec = match page {
                Installed => "--installed",
                Updates => "--upgrades",
                Discover => "--available",
            };
            let mut args = vec!["-q"];
            if !online {
                args.push("--cacheonly");
                if page != Installed {
                    note = "Using cached repository metadata".into()
                }
            }
            args.extend([
                "repoquery",
                spec,
                "--qf",
                "%{name}\t%{evr}\t%{repoid}\t%{summary}",
            ]);
            parse::other(s, page, &run("dnf", &args)?)
        }
        Zypper => {
            let mut args = vec!["-n", "--no-refresh"];
            match page {
                Installed => args.extend(["search", "-s", "-i", "-t", "package"]),
                Discover => args.extend(["search", "-s", "-t", "package"]),
                Updates => args.push("list-updates"),
            }
            parse::other(s, page, &run("zypper", &args)?)
        }
        Apk => {
            let p = match page {
                Installed => "--installed",
                Discover => "--available",
                Updates => "--upgradable",
            };
            parse::other(s, page, &run("apk", &["list", p])?)
        }
        Snap => {
            let data = match page {
                Installed => run("snap", &["list"])?,
                Discover => run("snap", &["find", query])?,
                Updates => run("snap", &["refresh", "--list"])?,
            };
            parse::other(s, page, &data)
        }
        Brew => {
            let data = match page {
                Installed => run("brew", &["list", "--versions"])?,
                Discover => run("brew", &["formulae"])?,
                Updates => run("brew", &["outdated", "--verbose"])?,
            };
            parse::other(s, page, &data)
        }
        Portage if page == Installed => portage_local()?,
        Portage => {
            let args = if page == Discover {
                vec!["--search", "--color=n", query]
            } else {
                vec![
                    "--pretend",
                    "--color=n",
                    "--update",
                    "--deep",
                    "--newuse",
                    "@world",
                ]
            };
            parse::other(s, page, &run("emerge", &args)?)
        }
        Nix => {
            if page == Updates {
                note = check_profile(s)?;
                vec![]
            } else {
                let data = if page == Installed {
                    run("nix", &["profile", "list", "--json"])?
                } else {
                    run("nix", &["search", "nixpkgs", "--json", query])?
                };
                parse::nix(&data, page)?
            }
        }
        Ostree if page == Installed => rpm_ostree_local()?,
        Ostree if page == Updates => {
            note = system::query("rpm-ostree", &["upgrade", "--check"], 60, 2 << 20, &[0, 77])?
                .lines()
                .take(4)
                .collect::<Vec<_>>()
                .join("  ·  ");
            vec![]
        }
        Ostree => parse::other(s, page, &run("rpm-ostree", &["search", query])?),
        Guix if page == Updates => {
            note = check_profile(s)?;
            vec![]
        }
        Guix => {
            let data = if page == Installed {
                run("guix", &["package", "--list-installed"])?
            } else {
                run("guix", &["search", query])?
            };
            parse::other(s, page, &data)
        }
    };
    rows.retain(|p| valid(s, &p.name));
    rows.sort_unstable_by(|a, b| {
        (&a.name, &a.repo, &a.branch, &a.version).cmp(&(&b.name, &b.repo, &b.branch, &b.version))
    });
    rows.dedup_by(|a, b| {
        a.name == b.name && a.repo == b.repo && a.branch == b.branch && a.version == b.version
    });
    if known.is_none()
        && (page == Discover
            && matches!(
                s,
                Xbps | Dnf | Snap | Brew | Portage | Nix | Guix | Ostree | Zypper | Apk
            )
            || page == Updates && matches!(s, Xbps | Dnf | Snap | Apk))
    {
        // Most remote-only lists omit local markers entirely. Merge by
        // package id, never by a guessed launcher or by the display name.
        match load(s, Installed, "", false) {
            Ok(local) => reconcile(&mut rows, &local.rows, page, s),
            Err(e) => {
                if !note.is_empty() {
                    note.push_str("  ·  ")
                }
                note.push_str(&format!("Installed versions unavailable  ·  {e:#}"));
            }
        }
    }
    let cards = if page == Discover {
        appstream::discover(s, &rows)
    } else {
        Default::default()
    };
    Ok(Inventory {
        rows,
        note,
        cards,
        ..Default::default()
    })
}
fn reconcile(rows: &mut [Package], local: &[Package], page: Page, source: Source) {
    let map: std::collections::HashMap<_, _> = local.iter().map(|p| (p.name.as_ref(), p)).collect();
    for p in rows {
        if let Some(found) = map.get(p.name.as_ref()) {
            p.installed = true;
            if page == Updates && p.version.is_empty() {
                p.version = found.version.clone()
            }
            if source == Ostree {
                p.repo = found.repo.clone()
            }
            if p.summary.is_empty() {
                p.summary = found.summary.clone()
            }
        }
    }
}
#[test]
fn remote_inventory_merges_only_exact_package_ids() {
    let installed = parse::other(Dnf, Installed, "code\t1.0\t@System\tIDE");
    let mut discover = parse::other(
        Dnf,
        Discover,
        "code\t2.0\tmain\tCode\ncode-tools\t3.1\tmore\tTools",
    );
    reconcile(&mut discover, &installed, Discover, Dnf);
    assert!(discover[0].installed && !discover[1].installed);
    assert_eq!(&*discover[0].version, "2.0");
    let mut updates = parse::other(Dnf, Updates, "code\t2.0\tmain");
    reconcile(&mut updates, &installed, Updates, Dnf);
    assert_eq!(updates[0].version_label(), "1.0 → 2.0");
}
pub fn details(s: Source, p: &Package) -> Result<String> {
    let name = &*p.name;
    ensure!(valid(s, name), "Invalid package name");
    let result = match s {
        Pacman => run(
            "pacman",
            &[
                if p.installed { "-Qi" } else { "-Si" },
                "--color",
                "never",
                "--",
                name,
            ],
        ),
        Aur if p.installed => run("pacman", &["-Qi", "--color", "never", "--", name]),
        Aur => {
            return Ok(format!(
                "{}\n\nhttps://aur.archlinux.org/packages/{name}\n\nAUR packages build from community scripts. Inspect the PKGBUILD and changes in your helper before proceeding.",
                p.information()
            ));
        }
        Apt if p.installed => run("dpkg-query", &["-s", name]),
        Apt => run("apt-cache", &["show", "--no-all-versions", name]),
        Dnf | Ostree if p.installed => run("rpm", &["-qi", name]),
        Dnf => run("dnf", &["--cacheonly", "info", name]),
        Xbps => run(
            "xbps-query",
            &[if p.installed { "-S" } else { "-RS" }, name],
        ),
        Zypper => run("zypper", &["--no-refresh", "info", name]),
        Apk => run("apk", &["info", "-a", name]),
        Flatpak | FlatpakUser if p.installed => {
            run("flatpak", &["info", s.scope(), &p.flatpak_ref()?])
        }
        Flatpak | FlatpakUser if system::safe_name(&p.repo) => run(
            "flatpak",
            &[
                "remote-info",
                s.scope(),
                "--cached",
                &p.repo,
                &p.flatpak_ref()?,
            ],
        ),
        Snap if p.installed => run("snap", &["list", name]),
        Brew if p.installed => run("brew", &["info", name]),
        _ => return Ok(p.information()),
    };
    let text = result?;
    Ok(text
        .lines()
        .filter(|l| !l.starts_with("SHA") && !l.starts_with("MD5sum:"))
        .take(120)
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(600)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n"))
}
