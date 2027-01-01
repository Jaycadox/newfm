//! Resolve a closed set of feature requirements against the host distro.
//! The catalog only selects among known alternatives. Never turn search
//! text, desktop files or CLI output into a package name.
use super::{Check, Service, Status};
use crate::distribution::{self, Source, Source::*};
use crate::{runner, system};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};

pub fn native() -> Option<Source> {
    let info = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let priority = info
        .lines()
        .find_map(|l| l.strip_prefix("ID="))
        .map(|id| id.trim_matches(['\'', '"']));
    let distro = match priority {
        Some("arch" | "manjaro" | "endeavouros" | "cachyos" | "artix") => Some(Pacman),
        Some("ubuntu" | "debian" | "linuxmint" | "pop") => Some(Apt),
        Some("fedora" | "rhel" | "centos" | "rocky" | "almalinux") => Some(Dnf),
        Some("opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles") => Some(Zypper),
        Some("alpine") => Some(Apk),
        Some("void") => Some(Xbps),
        Some("gentoo") => Some(Portage),
        Some("nixos") => Some(Nix),
        Some("guix") => Some(Guix),
        _ => None,
    };
    let immutable = Path::new("/run/ostree-booted").exists();
    if immutable {
        return Ostree.available().then_some(Ostree);
    }
    distro
        .into_iter()
        .chain([
            Pacman, Apt, Dnf, Xbps, Zypper, Apk, Portage, Nix, Guix, Brew,
        ])
        .find(|s| s.available() && (*s != Apt || runner::executable("apt-get").is_some()))
}

// Each group needs one of the alternatives, in preference order.
fn names(s: Source, id: &str) -> Option<&'static str> {
    let id = id.strip_prefix("/usr/bin/").unwrap_or(id);
    if s == Portage {
        return Some(match id {
            "xdg-open" => "x11-misc/xdg-utils",
            "git" => "dev-vcs/git",
            "magick" => "media-gfx/imagemagick",
            "bsdtar" => "app-arch/libarchive",
            "file" => "sys-apps/file",
            "bash" => "app-shells/bash",
            "python3" => "dev-lang/python",
            "umount" | "lsblk" => "sys-apps/util-linux",
            "sudo" => "app-admin/sudo",
            "libmpv.so.2" => "media-video/mpv",
            "ffmpegthumbnailer or ffmpeg" | "host ffprobe" | "host ffmpeg" => "media-video/ffmpeg",
            "xdg-terminal-exec or terminal" => "x11-terms/xterm",
            "libreoffice" => "app-office/libreoffice",
            "bwrap" => "sys-apps/bubblewrap",
            "udisksctl" | "UDisks2" => "sys-fs/udisks",
            "gio" => "dev-libs/glib",
            "GVfs" | "gvfsd-admin" => "gnome-base/gvfs",
            "Polkit" => "sys-auth/polkit",
            "7-Zip" => "app-arch/7zip",
            "wine or umu-run" => "app-emulation/wine-vanilla",
            _ => return None,
        });
    }
    let user = matches!(s, Nix | Brew | Guix);
    if user
        && (matches!(
            id,
            "udisksctl"
                | "UDisks2"
                | "GVfs"
                | "gvfsd-admin"
                | "Polkit"
                | "xdg-terminal-exec or terminal"
                | "7-Zip"
                | "libmpv.so.2"
        ))
    {
        return None;
    }
    let fedora = matches!(s, Dnf | Ostree);
    Some(match id {
        "xdg-open" => "xdg-utils",
        "git" => "git",
        "magick" if fedora => "ImageMagick7|ImageMagick",
        "magick" if matches!(s, Zypper | Xbps) => "ImageMagick|imagemagick",
        "magick" => "imagemagick",
        "bsdtar" => match s {
            Apt | Apk => "libarchive-tools|bsdtar",
            Dnf | Ostree | Zypper => "bsdtar|libarchive-tools",
            _ => "libarchive|bsdtar",
        },
        "file" => "file",
        "bash" => "bash",
        "python3" if matches!(s, Pacman | Guix) => "python",
        "python3" => "python3",
        "umount" if s == Apt => "mount",
        "umount" if s == Apk => "util-linux-misc|util-linux",
        "lsblk" if s == Apk => "lsblk|util-linux",
        "umount" | "lsblk" => "util-linux",
        "sudo" => "sudo",
        "libmpv.so.2" => match s {
            Apt | Zypper => "libmpv2|mpv",
            Dnf | Ostree => "mpv-libs|mpv",
            Xbps | Apk => "libmpv|mpv",
            _ => "mpv",
        },
        "ffmpegthumbnailer or ffmpeg" | "host ffprobe" | "host ffmpeg" if fedora => {
            "ffmpeg-free|ffmpeg"
        }
        "ffmpegthumbnailer or ffmpeg" | "host ffprobe" | "host ffmpeg" => "ffmpeg",
        "xdg-terminal-exec or terminal" => "xterm",
        "libreoffice" if s == Pacman => "libreoffice-fresh|libreoffice-still",
        "libreoffice" if fedora => "libreoffice-writer libreoffice-calc libreoffice-impress",
        "libreoffice" => "libreoffice",
        "bwrap" => "bubblewrap",
        "DRAWEXE" if s == Apt => "occt-draw",
        "DRAWEXE" if s == Pacman => "opencascade",
        "DRAWEXE" if fedora => "opencascade-draw|opencascade",
        "udisksctl" | "UDisks2" => "udisks2",
        "gio" => match s {
            Apt => "libglib2.0-bin",
            Zypper => "glib2-tools",
            Apk => "glib-tools|glib",
            Guix | Nix | Brew => "glib",
            _ => "glib2|glib",
        },
        "GVfs" if s == Apt => "gvfs-daemons|gvfs",
        "gvfsd-admin" if s == Apt => "gvfs-backends",
        "GVfs" | "gvfsd-admin" => "gvfs",
        "Polkit" if s == Apt => "polkitd|policykit-1",
        "Polkit" => "polkit",
        "7-Zip" if s == Zypper => "7zip|p7zip",
        "7-Zip" if s == Apt => "7zip|p7zip-full",
        "7-Zip" => "7zip|p7zip",
        "wine or umu-run" if s == Nix => "wineWowPackages.stable",
        "wine or umu-run" if s == Brew => return None,
        "wine or umu-run" => "wine|umu-launcher",
        // Changing init systems, boot loaders or package managers is never
        // an automatic remedy for an unavailable optional check.
        _ => return None,
    })
}

impl Check {
    pub fn fixable(&self, source: Source) -> bool {
        self.status != Status::Ready
            && self.missing.split(" + ").all(|id| {
                let user_only = matches!(source, Nix | Guix | Brew);
                !(user_only && id.starts_with("/usr/")) && names(source, id).is_some()
            })
    }
}

fn local_names(s: Source) -> Option<HashSet<String>> {
    // Local data only. No refresh, mirror contact or AUR lookup on review.
    let list = match s {
        Pacman => system::query("pacman", &["-Slq"], 4, 8 << 20, &[0]).ok()?,
        Apt => system::query("apt-cache", &["pkgnames"], 4, 8 << 20, &[0]).ok()?,
        Dnf => system::query(
            "dnf",
            &["-q", "--cacheonly", "repoquery", "--qf", "%{name}"],
            5,
            8 << 20,
            &[0],
        )
        .ok()?,
        Apk => system::query("apk", &["--no-network", "search", "-q"], 4, 8 << 20, &[0]).ok()?,
        _ => return None,
    };
    let set = list
        .lines()
        .filter(|name| distribution::valid(s, name))
        .map(str::to_owned)
        .collect::<HashSet<_>>();
    (!set.is_empty()).then_some(set)
}
#[derive(Clone, Debug)]
pub struct Review {
    pub source: Source,
    pub features: Vec<&'static str>,
    pub packages: Vec<String>,
    pub services: Vec<Service>,
    pub skipped: Vec<&'static str>,
}
impl Review {
    pub fn prepare(source: Source, checks: Vec<Check>) -> Self {
        let local = local_names(source);
        Self::resolve(source, checks, local.as_ref())
    }
    fn resolve(source: Source, checks: Vec<Check>, local: Option<&HashSet<String>>) -> Self {
        let mut features = vec![];
        let mut packages = BTreeSet::new();
        let mut services = BTreeSet::new();
        let mut skipped = vec![];
        for check in checks {
            if check.status == Status::Ready {
                continue;
            }
            if !check.fixable(source) {
                skipped.push(check.feature);
                continue;
            }
            let wanted = check.missing.split(" + ").collect::<Vec<_>>();
            let selection = wanted
                .iter()
                .flat_map(|id| names(source, id).unwrap().split_ascii_whitespace())
                .map(|alternatives| {
                    alternatives
                        .split('|')
                        .find(|p| local.is_none_or(|l| l.contains(*p)))
                })
                .collect::<Option<Vec<_>>>();
            let Some(selection) = selection else {
                skipped.push(check.feature);
                continue;
            };
            features.push(check.feature);
            packages.extend(selection.into_iter().map(str::to_owned));
            if source != Ostree {
                services.extend(wanted.iter().filter_map(|id| Service::parse(id)));
            }
        }
        Self {
            source,
            features,
            packages: packages.into_iter().collect(),
            services: services.into_iter().collect(),
            skipped,
        }
    }
    pub fn plan(&self) -> Result<runner::Plan> {
        ensure!(
            native() == Some(self.source),
            "The package manager changed. Review this setup again."
        );
        distribution::install_packages(self.source, &self.packages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::features;

    #[test]
    fn shared_tools_deduplicate_and_offline_selection_is_literal() {
        let all = features(|_| false);
        let allowed = [
            "ffmpeg",
            "7zip",
            "git",
            "gvfs",
            "polkit",
            "bubblewrap",
            "sudo",
            "p7zip",
            "libmpv2",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let arch = Review::resolve(Pacman, all.clone(), Some(&allowed));
        assert_eq!(
            arch.packages,
            [
                "7zip",
                "bubblewrap",
                "ffmpeg",
                "git",
                "gvfs",
                "polkit",
                "sudo"
            ]
        );
        assert_eq!(arch.services, [Service::Polkit, Service::VirtualFiles]);
        assert!(arch.skipped.contains(&"CAD previews"));
        assert!(
            !arch
                .packages
                .iter()
                .any(|p| p.contains("grub") || p.contains("systemd"))
        );
        let apt = Review::resolve(Apt, all.clone(), None);
        assert!(apt.packages.contains(&"gvfs-backends".into()));
        assert!(apt.packages.contains(&"libmpv2".into()));
        let offline = Review::resolve(
            Apt,
            all,
            Some(
                &["p7zip-full".into(), "bubblewrap".into()]
                    .into_iter()
                    .collect(),
            ),
        );
        assert_eq!(offline.packages, ["bubblewrap", "p7zip-full"]);
        assert!(offline.services.is_empty());
    }
    #[test]
    fn ready_checks_and_unknown_remedies_never_install_anything() {
        let mut checks = features(|_| true);
        checks.push(Check::requires(
            "Integrated terminal",
            None,
            &[("/home/me/sh", false)],
        ));
        let plan = Review::resolve(Pacman, checks, None);
        assert!(plan.services.is_empty() && plan.packages.is_empty());
        assert_eq!(plan.skipped, ["Integrated terminal"]);
    }
    #[test]
    fn reviewed_native_package_names_are_valid_for_all_managers() {
        for &s in Source::ALL {
            if matches!(s, Flatpak | FlatpakUser | Snap | Aur) {
                continue;
            }
            let plan = Review::resolve(s, features(|_| false), None);
            assert!(plan.packages.len() >= 4);
            assert!(
                plan.packages
                    .iter()
                    .all(|name| distribution::valid(s, name)),
                "{s:?} {:?}",
                plan.packages
            );
        }
    }
}
