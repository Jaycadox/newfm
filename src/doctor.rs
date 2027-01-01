//! Scans only inspect presence. Installation and service activation require
//! a separate, explicit review.
mod install;
mod services;
pub use install::{Review, native};
pub use services::Service;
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

#[derive(PartialEq, Debug, Clone)]
pub struct Check {
    pub feature: &'static str,
    pub status: Status,
    pub provider: String,
    pub detail: String,
    pub missing: String,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Missing,
    Limited,
    Ready,
}

impl Check {
    fn built_in(feature: &'static str, detail: &'static str) -> Self {
        Self {
            feature,
            status: Status::Ready,
            provider: "Built in".into(),
            detail: detail.into(),
            missing: String::new(),
        }
    }
    fn with_fallback(mut self, label: &str, present: bool) -> Self {
        if present {
            self.provider.push_str(" + ");
            self.provider.push_str(label);
        } else {
            self.detail
                .push_str(&format!(". Optional fallback {label} is unavailable"));
        }
        self
    }
    // Each requirement is an AND. Resolve interchangeable providers first.
    fn requires(
        feature: &'static str,
        partial: Option<&str>,
        requirements: &[(&str, bool)],
    ) -> Self {
        let missing = requirements
            .iter()
            .filter(|(_, ok)| !*ok)
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(" + ");
        let provider = requirements
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(" + ");
        let status = if missing.is_empty() {
            Status::Ready
        } else if partial.is_some() {
            Status::Limited
        } else {
            Status::Missing
        };
        let detail = match status {
            Status::Ready => format!("Provided by {provider}"),
            Status::Limited => format!("{}. Full support needs {missing}", partial.unwrap()),
            Status::Missing => format!("Requires {provider}"),
        };
        Self {
            feature,
            status,
            provider,
            detail,
            missing,
        }
    }
    pub fn matches(&self, query: &str, label: &str) -> bool {
        let terms = format!(
            "{} {} {} {} {label}",
            self.feature, self.provider, self.detail, self.missing
        )
        .to_lowercase();
        query.split_whitespace().all(|term| terms.contains(term))
    }
}

fn features(has: impl Fn(&str) -> bool) -> Vec<Check> {
    let mut rows = vec![
        Check::built_in(
            "Image previews",
            "JPEG, PNG, SVG, GIF, WebP, TIFF, JPEG 2000, Farbfeld and more",
        ),
        Check::built_in(
            "Layered artwork",
            "PSD and PSB composites, Krita and OpenRaster previews",
        ),
        Check::built_in(
            "SQLite databases",
            "Read-only tables, column sorting and paged data",
        ),
        Check::built_in("PDF previews", "Hayro renders pages locally").with_fallback(
            "Poppler",
            has("libpoppler-glib.so.8") || (has("pdfinfo") && has("pdftoppm")),
        ),
        Check::built_in(
            "AppImage and Snap icons",
            "SquashFS reader for gzip, XZ, LZ4 and Zstandard",
        )
        .with_fallback("unsquashfs", has("unsquashfs"))
        .with_fallback("7-Zip", has("7zz") || has("7z")),
        Check::built_in("Archives and ebooks", "ZIP, TAR, TAR.GZ, EPUB, CBZ and CBT"),
        Check::built_in("Audio waveforms and tags", "WAV, FLAC, MP3 and more")
            .with_fallback("ffmpeg", has("ffmpeg"))
            .with_fallback("ffprobe", has("ffprobe")),
        Check::built_in("3D model previews", "OBJ, STL, 3MF, glTF, GLB and Collada"),
        Check::built_in(
            "Text and code previews",
            "Syntax highlighting and rendered Markdown",
        ),
    ];
    for (feature, program) in [
        ("Open with desktop apps", "xdg-open"),
        ("Git status and history", "git"),
        ("Extra image formats", "magick"),
        ("7z and RAR archives", "bsdtar"),
        ("Detailed file identification", "/usr/bin/file"),
        ("Shell syntax checks", "/usr/bin/bash"),
        ("Python syntax checks", "/usr/bin/python3"),
        ("GRUB script checks", "/usr/bin/grub-script-check"),
        ("Unmount network filesystems", "umount"),
        ("Protected editor saves via sudo", "/usr/bin/sudo"),
        ("Audio and video playback", "libmpv.so.2"),
    ] {
        rows.push(Check::requires(feature, None, &[(program, has(program))]));
    }
    let shell = portable_pty::CommandBuilder::new_default_prog().get_shell();
    rows.push(Check::requires(
        "Integrated terminal",
        None,
        &[(&shell, has(&shell))],
    ));
    let thumb = ["ffmpegthumbnailer", "ffmpeg"]
        .into_iter()
        .find(|name| has(name));
    rows.push(Check::requires(
        "Video thumbnails",
        None,
        &[(
            thumb.unwrap_or("ffmpegthumbnailer or ffmpeg"),
            thumb.is_some(),
        )],
    ));
    let terminal = TERMINALS
        .iter()
        .copied()
        .find(|name| has(&format!("/usr/bin/{name}")));
    rows.push(Check::requires(
        "External terminal",
        None,
        &[(
            terminal.unwrap_or("xdg-terminal-exec or terminal"),
            terminal.is_some(),
        )],
    ));
    for (feature, partial, requirements) in [
        (
            "Office previews and conversion",
            Some("Text and embedded previews available. Page layout needs conversion"),
            &["/usr/bin/libreoffice", "bwrap"][..],
        ),
        ("CAD previews", None, &["/usr/bin/DRAWEXE", "bwrap"]),
        (
            "Drive discovery",
            Some("Mounted volumes available. Unmounted devices need lsblk"),
            &["lsblk"],
        ),
        ("Mount and eject devices", None, &["udisksctl", "UDisks2"]),
        ("Disconnect virtual shares", None, &["gio", "GVfs"]),
        (
            "Administrator file access",
            None,
            &["gvfsd-admin", "GVfs", "Polkit"],
        ),
        (
            "Systemd unit checks",
            Some("Basic unit checks available"),
            &["/usr/bin/systemd-analyze"],
        ),
    ] {
        let deps: Vec<_> = requirements.iter().map(|&id| (id, has(id))).collect();
        rows.push(Check::requires(feature, partial, &deps));
    }
    tool_features(&has, &mut rows);
    rows.sort_by_key(|r| r.feature);
    rows
}

// Keep optional providers out of the score when the core operation is
// already available. Presence probes use the same environment as each launch.
fn tool_features(has: &impl Fn(&str) -> bool, rows: &mut Vec<Check>) {
    let tools = [
        Check::built_in(
            "System search and disk usage",
            "Local name index, recursive sizes and change tracking",
        ),
        Check::built_in(
            "Task manager",
            "Linux process, CPU, memory, disk and network counters. GPU support depends on the driver.",
        ),
        Check::built_in(
            "Image and data conversion",
            "JPEG, PNG, WebP, JSON, CSV, TOML and more",
        )
        .with_fallback("magick", has("magick")),
        Check::requires(
            "Audio and video conversion",
            None,
            &[
                ("host ffmpeg", has("host/ffmpeg")),
                ("host ffprobe", has("host/ffprobe")),
            ],
        ),
        Check::built_in("PDF conversion", "Render a selected PDF page to an image")
            .with_fallback("pdftotext", has("pdftotext")),
        Check::requires(
            "USB and SD image writing",
            Some("Save as image is available"),
            &[("UDisks2", has("UDisks2"))],
        )
        .with_fallback("xorriso", has("trusted/xorriso")),
        Check::requires(
            "Windows USB preparation",
            None,
            &[
                ("7-Zip", has("trusted/7zz") || has("trusted/7z")),
                ("bwrap", has("bwrap")),
            ],
        )
        .with_fallback("wimlib-imagex", has("trusted/wimlib-imagex")),
    ];
    rows.extend(tools);
    let mut windows = Vec::new();
    if has("host/wine") || has("host/wine64") {
        windows.push("Wine");
    }
    if has("host/umu-run") {
        windows.push("umu-run");
    }
    let mut win = Check::requires(
        "Standalone Windows applications",
        None,
        &[("wine or umu-run", !windows.is_empty())],
    );
    if !windows.is_empty() {
        win.provider = windows.join(" + ");
        win.detail =
            "Steam games can also use the Steam client’s own compatibility settings.".into();
    }
    rows.push(win);
    let mut managers = Vec::new();
    if has("host/systemctl") {
        managers.push("systemd")
    }
    if has("host/sv") {
        managers.push("runit")
    }
    if has("host/rc-service") && has("host/rc-status") {
        managers.push("OpenRC")
    }
    let mut services = Check::requires(
        "Service manager",
        None,
        &[("systemctl, sv or OpenRC", !managers.is_empty())],
    );
    if !managers.is_empty() {
        services.provider = managers.join(" + ");
        services.detail = format!(
            "Detected {}. Actions depend on your init system and permissions.",
            services.provider
        );
    }
    rows.push(services);
    let providers = crate::distribution::Source::ALL
        .iter()
        .filter(|source| {
            !matches!(
                source,
                crate::distribution::Source::FlatpakUser | crate::distribution::Source::Aur
            )
        })
        .filter(|source| has(&format!("host/{}", source.command_name())))
        .map(|source| {
            if *source == crate::distribution::Source::Flatpak {
                "Flatpak"
            } else {
                source.name()
            }
        })
        .collect::<Vec<_>>();
    let mut packages = Check::requires(
        "Package manager",
        None,
        &[("a supported package manager", !providers.is_empty())],
    );
    if !providers.is_empty() {
        packages.provider = providers.join(" + ");
        packages.detail = packages.provider.clone();
        if has("host/pacman") {
            if let Some(aur) = ["paru", "yay"]
                .into_iter()
                .find(|bin| has(&format!("host/{bin}")))
            {
                packages.detail.push_str(&format!(". AUR uses {aur}"))
            } else {
                packages.detail.push_str(". AUR builds need paru or yay")
            }
        }
    }
    rows.push(packages);
}

pub fn needs_attention(checks: &[Check]) -> bool {
    checks.iter().any(|check| check.status != Status::Ready)
}

pub fn scan() -> Vec<Check> {
    let dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    let host = crate::activation::session_value("PATH").unwrap_or_default();
    let host: Vec<_> = env::split_paths(&host)
        .filter(|d| d.is_absolute())
        .collect();
    let system = services(gio::BusType::System);
    let session = services(gio::BusType::Session);
    features(|id| match id {
        _ if id.starts_with("host/") => host.iter().any(|dir| executable(&dir.join(&id[5..]))),
        _ if id.starts_with("trusted/") => crate::system::trusted(&id[8..]).is_some(),
        "UDisks2" => system.contains("org.freedesktop.UDisks2"),
        "Polkit" => system.contains("org.freedesktop.PolicyKit1"),
        "GVfs" => session.contains("org.gtk.vfs.Daemon"),
        "libmpv.so.2" | "libpoppler-glib.so.8" => library_present(id),
        "gvfsd-admin" => [
            "/usr/lib",
            "/usr/libexec",
            "/usr/lib/gvfs",
            "/usr/libexec/gvfs",
        ]
        .iter()
        .any(|dir| executable(&Path::new(dir).join(id))),
        _ if Path::new(id).is_absolute() => executable(Path::new(id)),
        _ => dirs.iter().any(|dir| executable(&dir.join(id))),
    })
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
    fn check(feature: &str, available: &[&str]) -> Check {
        features(|id| available.contains(&id))
            .into_iter()
            .find(|r| r.feature == feature)
            .unwrap()
    }
    #[test]
    fn tools_check_host_providers_without_counting_optional_addons() {
        assert_eq!(
            check("Audio and video conversion", &["ffmpeg", "ffprobe"]).status,
            Status::Missing
        );
        assert_eq!(
            check(
                "Audio and video conversion",
                &["host/ffmpeg", "host/ffprobe"]
            )
            .status,
            Status::Ready
        );
        assert_eq!(
            check("Windows USB preparation", &["trusted/7z", "bwrap"]).status,
            Status::Ready
        );
        assert_eq!(
            check("USB and SD image writing", &["host/lsblk"]).status,
            Status::Limited
        );
        assert_eq!(
            check("Package manager", &["host/flatpak"]).provider,
            "Flatpak"
        );
        assert!(check("Package manager", &["host/pacman", "host/paru"]).matches("aur paru", ""));
        assert_eq!(check("Service manager", &["host/sv"]).provider, "runit");
        assert_eq!(
            check("Service manager", &["host/rc-service"]).status,
            Status::Missing
        );
        assert_eq!(
            check("Standalone Windows applications", &["host/umu-run"]).status,
            Status::Ready
        );
    }
    #[test]
    fn quick_setup_only_flags_incomplete_features() {
        assert!(!needs_attention(&[]));
        assert!(!needs_attention(&features(|_| true)));
        assert!(needs_attention(&features(|id| id != "lsblk")));
        assert!(needs_attention(&features(|id| id != "git")));
    }

    #[test]
    fn builtins_do_not_require_fallbacks() {
        for title in [
            "AppImage and Snap icons",
            "PDF previews",
            "Audio waveforms and tags",
            "Image previews",
        ] {
            assert_eq!(check(title, &[]).status, Status::Ready);
        }
        for (name, tool) in [
            ("PDF previews", "libpoppler-glib.so.8"),
            ("AppImage and Snap icons", "unsquashfs"),
        ] {
            assert_ne!(check(name, &[]).provider, check(name, &[tool]).provider);
        }
    }
    #[test]
    fn alternatives_and_partial_support() {
        for exe in ["ffmpeg", "ffmpegthumbnailer"] {
            assert_eq!(check("Video thumbnails", &[exe]).status, Status::Ready);
        }
        let office = check("Office previews and conversion", &["/usr/bin/libreoffice"]);
        assert_eq!(office.status, Status::Limited);
        assert_eq!(office.missing, "bwrap");
        assert!(office.matches("office bwrap", "Limited"));
        assert_eq!(
            check(
                "Office previews and conversion",
                &["/usr/bin/libreoffice", "bwrap"]
            )
            .status,
            Status::Ready
        );
        assert_eq!(
            check("Mount and eject devices", &["udisksctl"]).missing,
            "UDisks2"
        );
        assert_eq!(
            check("Administrator file access", &["GVfs", "Polkit"]).missing,
            "gvfsd-admin"
        );
    }
}
