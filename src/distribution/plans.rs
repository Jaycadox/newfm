use super::*;
use Action::*;
use std::path::Path;

fn operations(
    s: Source,
    a: Action,
    pkg: Option<&Package>,
) -> Result<(&'static str, bool, Vec<String>)> {
    let name = pkg.map(|p| p.name.as_ref()).unwrap_or_default();
    ensure!(
        if matches!(a, All | Refresh) {
            pkg.is_none()
        } else {
            valid(s, name)
        },
        "Choose a valid package"
    );
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut root = true;
    let (exe, v) = match s {
        Pacman => (
            "pacman",
            match a {
                Install | Upgrade => args(&["-S", "--needed", "--", name]),
                Reinstall => args(&["-S", "--", name]),
                Remove => args(&["-R", "--", name]),
                All => args(&["-Syu"]),
                Refresh => bail!("Use Update all to keep Arch repositories consistent"),
            },
        ),
        Aur if a == Remove => ("pacman", args(&["-R", "--", name])),
        Aur => {
            root = false;
            (
                Source::aur_helper()?,
                match a {
                    Install | Upgrade => args(&["-S", "--aur", "--needed", "--", name]),
                    All => args(&["-Sua"]),
                    _ => bail!("Unsupported AUR operation"),
                },
            )
        }
        Apt => (
            "apt-get",
            match a {
                Install => args(&["install", "--", name]),
                Upgrade => args(&["install", "--only-upgrade", "--", name]),
                Reinstall => args(&["install", "--reinstall", "--", name]),
                Remove => args(&["remove", "--", name]),
                Refresh => args(&["update"]),
                All => args(&["upgrade"]),
            },
        ),
        Dnf => (
            "dnf",
            match a {
                Install => args(&["install", "--", name]),
                Upgrade => args(&["upgrade", "--", name]),
                Reinstall => args(&["reinstall", "--", name]),
                Remove => args(&["remove", "--", name]),
                Refresh => args(&["makecache", "--refresh"]),
                All => args(&["upgrade", "--refresh"]),
            },
        ),
        Xbps => {
            if a == Remove {
                ("xbps-remove", args(&[name]))
            } else {
                (
                    "xbps-install",
                    match a {
                        Install => args(&[name]),
                        Upgrade => args(&["-u", name]),
                        Refresh => args(&["-S"]),
                        All => args(&["-Su"]),
                        _ => bail!("Unsupported XBPS action"),
                    },
                )
            }
        }
        Zypper => (
            "zypper",
            match a {
                Install => args(&["install", "--", name]),
                Upgrade => args(&["update", "--", name]),
                Reinstall => args(&["install", "--force", "--", name]),
                Remove => args(&["remove", "--", name]),
                Refresh => args(&["refresh"]),
                All => args(&["update"]),
            },
        ),
        Apk => (
            "apk",
            match a {
                Install => args(&["add", name]),
                Upgrade => args(&["upgrade", name]),
                Remove => args(&["del", name]),
                Reinstall => args(&["fix", "--reinstall", name]),
                Refresh => args(&["update"]),
                All => args(&["upgrade"]),
            },
        ),
        Flatpak | FlatpakUser => {
            root = false;
            let scope = s.scope();
            let reference = pkg
                .map(Package::flatpak_ref)
                .transpose()?
                .unwrap_or_default();
            (
                "flatpak",
                match a {
                    Install => {
                        let remote = &pkg.context("Missing origin")?.repo;
                        ensure!(
                            system::safe_name(remote),
                            "Choose a configured Flatpak remote"
                        );
                        args(&["install", scope, remote, &reference])
                    }
                    Remove => args(&["uninstall", scope, &reference]),
                    Upgrade => args(&["update", scope, &reference]),
                    All => args(&["update", scope]),
                    _ => bail!("Unsupported Flatpak action"),
                },
            )
        }
        Snap => (
            "snap",
            match a {
                Install => args(&["install", name]),
                Remove => args(&["remove", name]),
                Upgrade => args(&["refresh", name]),
                All => args(&["refresh"]),
                _ => bail!("Unsupported Snap action"),
            },
        ),
        Brew => {
            root = false;
            (
                "brew",
                match a {
                    Install => args(&["install", name]),
                    Reinstall => args(&["reinstall", name]),
                    Upgrade => args(&["upgrade", name]),
                    All => args(&["upgrade"]),
                    Remove => args(&["uninstall", name]),
                    Refresh => args(&["update"]),
                },
            )
        }
        Portage => (
            "emerge",
            match a {
                Install => args(&["--ask", name]),
                Remove => args(&["--ask", "--unmerge", name]),
                Refresh => args(&["--sync"]),
                All => args(&["--ask", "--update", "--deep", "--newuse", "@world"]),
                _ => bail!("Use Update all for Portage"),
            },
        ),
        Nix => {
            root = false;
            (
                "nix",
                match a {
                    Install => args(&["profile", "install", &format!("nixpkgs#{name}")]),
                    All => args(&["profile", "upgrade", "--all"]),
                    Remove => args(&["profile", "remove", name]),
                    _ => bail!("Unsupported Nix operation"),
                },
            )
        }
        Ostree => {
            root = false;
            (
                "rpm-ostree",
                match a {
                    Install => args(&["install", name]),
                    Remove => args(&["uninstall", name]),
                    All => args(&["upgrade"]),
                    _ => bail!("Unsupported rpm-ostree operation"),
                },
            )
        }
        Guix => {
            root = false;
            (
                "guix",
                match a {
                    Install => args(&["install", name]),
                    Remove => args(&["remove", name]),
                    All => args(&["upgrade"]),
                    Refresh => args(&["pull"]),
                    _ => bail!("Unsupported Guix operation"),
                },
            )
        }
    };
    Ok((exe, root, v))
}
/// A display snapshot can outlive a transaction in another application.
/// Re-check installed targets at their exact scope before offering changes.
pub fn review_plan(s: Source, a: Action, pkg: Option<&Package>) -> Result<Plan> {
    if (matches!(a, Remove | Reinstall) || a == Upgrade && matches!(s, Flatpak | FlatpakUser))
        && let Some(p) = pkg
    {
        let local = load(
            if s == Aur { Pacman } else { s },
            Page::Installed,
            "",
            false,
        )?;
        ensure!(
            local.rows.iter().any(|r| same_installed(s, r, p)),
            "This package changed. Refresh the package list and try again."
        );
    }
    action_plan(s, a, pkg)
}
fn same_installed(s: Source, local: &Package, p: &Package) -> bool {
    p.installed
        && local.installed
        && p.name == local.name
        && p.branch == local.branch
        && (s == Aur || p.version == local.version)
        && (!matches!(s, Flatpak | FlatpakUser | Ostree) || p.repo == local.repo)
}
pub fn action_plan(s: Source, a: Action, pkg: Option<&Package>) -> Result<Plan> {
    let (bin, root, args) = operations(s, a, pkg)?;
    let mut p = system::plan(bin, root)?;
    p.args(args);
    if matches!(s, Flatpak | FlatpakUser) {
        // The in-app review already named this exact origin, scope and
        // branch. Do not strand the worker on an unrendered TTY chooser.
        p.arg("--noninteractive");
        if pkg.is_some() {
            p.arg("--app");
        }
    }
    Ok(p)
}
// One reviewed transaction, one dependency solver and one authentication
// prompt. Keep each package as a literal argument using the same syntax
// and name validation as the package manager.
fn install_args(s: Source, names: &[String]) -> Result<(&'static str, bool, Vec<String>)> {
    ensure!(
        !matches!(s, Flatpak | FlatpakUser | Snap | Aur) && (1..=80).contains(&names.len()),
        "Choose native packages"
    );
    let mut command: Option<(&'static str, bool, Vec<String>)> = None;
    for name in names {
        let pkg = Package::new(name, "", "", "", false);
        let (bin, root, mut args) = operations(s, Install, Some(&pkg))?;
        let Some((_, _, all)) = &mut command else {
            command = Some((bin, root, args));
            continue;
        };
        all.push(args.pop().context("Missing package name")?);
    }
    command.context("No packages selected")
}
pub fn install_packages(s: Source, names: &[String]) -> Result<Plan> {
    let (program, root, args) = install_args(s, names)?;
    let mut plan = system::plan(program, root)?;
    plan.args(args);
    Ok(plan)
}
#[test]
fn one_native_transaction_keeps_every_argument_literal() {
    for (s, expected) in [
        (Pacman, vec!["-S", "--needed", "--", "ffmpeg", "git"]),
        (Apt, vec!["install", "--", "ffmpeg", "git"]),
        (
            Nix,
            vec!["profile", "install", "nixpkgs#ffmpeg", "nixpkgs#git"],
        ),
        (Xbps, vec!["ffmpeg", "git"]),
    ] {
        assert_eq!(
            install_args(s, &["ffmpeg".into(), "git".into()]).unwrap().2,
            expected
        );
        assert!(install_args(s, &["git".into(), "--remove".into()]).is_err());
    }
}
pub fn local_backend(path: &Path) -> Option<Source> {
    let file = path.file_name()?.to_str()?.to_ascii_lowercase();
    match file.rsplit_once('.')?.1 {
        "deb" => Some(Apt),
        "rpm" => Some(Dnf),
        "flatpak" | "flatpakref" => Some(FlatpakUser),
        "zst" | "gz" | "xz" | "bz2" | "lz4" | "lz" if file.contains(".pkg.tar.") => Some(Pacman),
        _ => None,
    }
}
pub fn local_plan(path: &Path) -> Result<(Source, Plan)> {
    ensure!(
        path.is_absolute() && path.symlink_metadata()?.is_file(),
        "Choose a regular package file"
    );
    let mut s = local_backend(path).context("Unsupported package type")?;
    if s == Dnf {
        s = [Ostree, Dnf, Zypper]
            .into_iter()
            .find(|s| s.available())
            .context("Install DNF or Zypper for RPM files")?
    }
    ensure!(s.available(), "{} is not installed", s.name());
    let mut p = match s {
        Pacman => {
            let mut p = system::plan("pacman", true)?;
            p.args(["-U", "--"]);
            p
        }
        Apt => {
            let mut p = system::plan("apt-get", true)?;
            p.args(["install", "--"]);
            p
        }
        Dnf | Zypper => {
            let mut p = system::plan(if s == Dnf { "dnf" } else { "zypper" }, true)?;
            p.args(["install", "--"]);
            p
        }
        FlatpakUser => {
            let mut p = system::plan("flatpak", false)?;
            p.args(["install", "--user"]);
            p
        }
        Ostree => {
            let mut p = system::plan("rpm-ostree", false)?;
            p.arg("install");
            p
        }
        _ => bail!("Package cannot be installed locally"),
    };
    p.arg(path);
    Ok((s, p))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_actions_are_literal_and_interactive() {
        for &s in Source::ALL {
            if s == Aur {
                continue;
            }
            let pkg = Package::new(
                if s == Portage {
                    "dev-lang/rust"
                } else {
                    "a-package"
                },
                "1",
                "",
                "flathub",
                false,
            );
            let (_, root, args) = operations(s, Install, Some(&pkg)).unwrap();
            assert_eq!(
                root,
                !matches!(s, Flatpak | FlatpakUser | Nix | Brew | Guix | Ostree)
            );
            assert!(
                !args
                    .iter()
                    .any(|v| matches!(v.as_str(), "-y" | "--noconfirm" | "--yes"))
            );
            assert!(operations(s, All, None).is_ok());
            for name in [
                "-y",
                "fake;echo",
                "../../pkg",
                "*",
                "x\ny",
                "one two",
                "pkg=1",
                "https://foo",
            ] {
                let p = Package::new(name, "", "", "", false);
                assert!(operations(s, Remove, Some(&p)).is_err())
            }
        }
        let mut p = Package::new("org.example.Drawing", "1", "", "studio", false);
        p.branch = "3.0".into();
        assert_eq!(
            operations(FlatpakUser, Install, Some(&p)).unwrap().2,
            ["install", "--user", "studio", "org.example.Drawing//3.0"]
        );
        assert!(operations(Pacman, Refresh, None).is_err());
    }
}

#[test]
fn prepared_removals_match_current_installed_identity() {
    let mut p = Package::new("org.studio.Sketch", "2.7", "Art", "stable-store", true);
    p.branch = "stable".into();
    let mut local = p.clone();
    assert!(same_installed(FlatpakUser, &local, &p));
    local.branch = "beta".into();
    assert!(!same_installed(FlatpakUser, &local, &p));
    local = p.clone();
    local.repo = "alternate".into();
    assert!(!same_installed(Flatpak, &local, &p));
    local = p.clone();
    local.version = "3.3".into();
    assert!(!same_installed(Pacman, &local, &p));
    local = p.clone();
    local.installed = false;
    assert!(!same_installed(Pacman, &local, &p));
    local = p.clone();
    local.repo = "local".into();
    assert!(same_installed(Pacman, &local, &p));
}
