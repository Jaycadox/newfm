//! Presence checks only. Never run a helper, mount anything or activate a service.
use std::{
    collections::HashSet,
    env,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub const TERMINALS: &[&str] = &[
    "xdg-terminal-exec",
    "foot",
    "kitty",
    "alacritty",
    "ghostty",
    "konsole",
    "gnome-terminal",
    "xterm",
];

#[derive(PartialEq, Debug)]
pub struct Check {
    pub feature: &'static str,
    pub helper: String,
    pub found: bool,
}

pub fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn services(bus: gio::BusType) -> HashSet<String> {
    let mut names = HashSet::new();
    if let Ok(connection) = gio::bus_get_sync(bus, gio::Cancellable::NONE) {
        for method in ["ListNames", "ListActivatableNames"] {
            if let Ok(reply) = connection.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                500,
                gio::Cancellable::NONE,
            ) && let Some((list,)) = reply.get::<(Vec<String>,)>()
            {
                names.extend(list);
            }
        }
    }
    names
}

fn tools(dirs: &[PathBuf]) -> Vec<Check> {
    let mut rows = Vec::new();
    for (feature, name) in [
        ("Open with desktop apps", "xdg-open"),
        ("Network mounts", "gio"),
        ("Drive discovery", "lsblk"),
        ("Removable drives", "udisksctl"),
        ("Unmount fallback", "umount"),
        ("File identification", "/usr/bin/file"),
        ("Git integration", "git"),
        ("Extra image formats and layered graphics", "magick"),
        ("Video thumbnails", "ffmpegthumbnailer"),
        ("Extra audio codecs and frame previews", "ffmpeg"),
        ("Extra audio metadata", "ffprobe"),
        ("Extra archives (7z, RAR and others)", "bsdtar"),
        ("Office documents", "/usr/bin/libreoffice"),
        ("CAD models", "/usr/bin/DRAWEXE"),
        ("Conversion sandbox", "bwrap"),
        ("Shell scripts", "/usr/bin/bash"),
        ("Python syntax", "/usr/bin/python3"),
        ("GRUB syntax", "/usr/bin/grub-script-check"),
        ("Systemd unit checks", "/usr/bin/systemd-analyze"),
        ("Administrator fallback", "/usr/bin/sudo"),
        ("Terminal shell", "sh"),
    ] {
        rows.push(Check {
            feature,
            helper: name.into(),
            found: if Path::new(name).is_absolute() {
                executable(Path::new(name))
            } else {
                dirs.iter().any(|dir| executable(&dir.join(name)))
            },
        });
    }
    let package = ["unsquashfs", "7zz", "7z"]
        .into_iter()
        .find(|name| dirs.iter().any(|d| executable(&d.join(name))));
    let terminal = TERMINALS
        .iter()
        .copied()
        .find(|name| executable(&Path::new("/usr/bin").join(name)));
    for (feature, found, fallback) in [
        ("AppImage and Snap icons", package, "unsquashfs / 7zz / 7z"),
        (
            "External terminal",
            terminal,
            "xdg-terminal-exec or terminal",
        ),
    ] {
        rows.push(Check {
            feature,
            helper: found.unwrap_or(fallback).into(),
            found: found.is_some(),
        });
    }
    rows
}

pub fn scan() -> Vec<Check> {
    let dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    let mut rows = tools(&dirs);
    let library = "libmpv.so.2";
    let found = library_present(library);
    let sessions = library_present("libpoppler-glib.so.8");
    rows.push(Check {
        feature: "PDF previews",
        helper: if sessions {
            "libpoppler-glib.so.8"
        } else {
            "poppler-glib or poppler-utils"
        }
        .into(),
        found: sessions
            || ["pdfinfo", "pdftoppm"]
                .iter()
                .all(|name| dirs.iter().any(|dir| executable(&dir.join(name)))),
    });
    rows.push(Check {
        feature: "Audio and video playback",
        helper: library.into(),
        found,
    });
    rows.push(Check {
        feature: "Administrator file access",
        helper: "gvfsd-admin".into(),
        found: [
            "/usr/lib",
            "/usr/libexec",
            "/usr/lib/gvfs",
            "/usr/libexec/gvfs",
        ]
        .iter()
        .any(|dir| executable(&Path::new(dir).join("gvfsd-admin"))),
    });
    let system = services(gio::BusType::System);
    let session = services(gio::BusType::Session);
    for (feature, name, bus) in [
        ("Disk management", "org.freedesktop.UDisks2", &system),
        (
            "Polkit authorization",
            "org.freedesktop.PolicyKit1",
            &system,
        ),
        ("Virtual filesystems", "org.gtk.vfs.Daemon", &session),
    ] {
        rows.push(Check {
            feature,
            helper: name.into(),
            found: bus.contains(name),
        });
    }
    rows.sort_by_key(|r| r.found);
    rows
}

fn library_present(library: &str) -> bool {
    let paths = env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let bundled = env::var_os("NEWFM_HOST_PATH").is_some()
        && env::current_exe().is_ok_and(|exe| {
            exe.with_file_name("..")
                .join("lib/ui")
                .join(library)
                .is_file()
        });
    let found = bundled
        || env::split_paths(&paths)
            .filter(|p| !p.as_os_str().is_empty())
            .chain(
                [
                    "/usr/lib",
                    "/usr/lib64",
                    "/usr/local/lib",
                    "/usr/lib/x86_64-linux-gnu",
                    "/usr/lib/aarch64-linux-gnu",
                ]
                .map(PathBuf::from),
            )
            .any(|dir| dir.join(library).is_file());
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_tracks_install_permissions_alternatives_and_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = [tmp.path().to_path_buf()];
        let package = || {
            tools(&dirs)
                .into_iter()
                .find(|r| r.feature.contains("AppImage"))
                .unwrap()
        };
        let path = tmp.path().join("7zz");
        std::fs::write(&path, []).unwrap();
        assert!(!package().found);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(package().found);
        assert_eq!(package().helper, "7zz");
        std::fs::remove_file(path).unwrap();
        assert!(!package().found);
    }
}
