// Snaps mount each installed revision. Only expose the current revision of
// applications, leaving base runtimes, themes and disabled revisions out.
use super::*;
use std::io::Read;

pub(super) fn snap(path: &Path, fs_type: &str) -> Option<String> {
    if !matches!(
        fs_type,
        "squashfs" | "fuse.snapfuse" | "fuse.squashfuse" | "fuse"
    ) {
        return None;
    }
    let relative = path
        .strip_prefix("/snap")
        .or_else(|_| path.strip_prefix("/var/lib/snapd/snap"))
        .ok()?;
    let mut parts = relative.iter();
    let name = parts.next()?.to_str()?;
    let rev = parts.next()?.to_str()?;
    if parts.next().is_some() || rev.strip_prefix('x').unwrap_or(rev).parse::<u64>().is_err() {
        return None;
    }
    Some(name.replace(['-', '_'], " "))
}

pub(super) fn current_snap(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::read_link(parent.join("current")).is_ok_and(|v| v.file_name() != path.file_name()) {
        return false;
    }
    fs::read_dir(path.join("meta/gui")).is_ok_and(|items| {
        items
            .flatten()
            .any(|e| e.path().extension().is_some_and(|ext| ext == "desktop"))
    })
}

// Flatpak instances are not separate host mounts. Their info files point
// at the exact deployment in use, even during a background update.
pub(super) fn flatpaks(runtime: &Path) -> Vec<Volume> {
    let mut result = vec![];
    let mut seen = HashSet::new();
    let Ok(entries) = fs::read_dir(runtime.join(".flatpak")) else {
        return result;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().parse::<u64>().is_err() {
            continue;
        }
        let read = |file: &str| -> Option<String> {
            let mut data = String::new();
            fs::File::open(entry.path().join(file))
                .ok()?
                .take(128 << 10)
                .read_to_string(&mut data)
                .ok()?;
            Some(data)
        };
        let Some(pid) = read("pid").and_then(|v| v.trim().parse::<u32>().ok()) else {
            continue;
        };
        if !Path::new("/proc").join(pid.to_string()).exists() {
            continue;
        }
        let Some(info) = read("info") else { continue };
        let key = gio::glib::KeyFile::new();
        if key
            .load_from_data(&info, gio::glib::KeyFileFlags::NONE)
            .is_err()
        {
            continue;
        }
        let Ok(id) = key.string("Application", "name") else {
            continue;
        };
        let Ok(root) = key.string("Instance", "app-path") else {
            continue;
        };
        let path = PathBuf::from(root.as_str());
        if !path.is_absolute() || !path.ends_with("files") || !seen.insert(path.clone()) {
            continue;
        }
        result.push(Volume {
            name: id.rsplit('.').next().unwrap_or(&id).to_string(),
            device: id.to_string(),
            id: format!("flatpak:{id}:{}", path.display()),
            fs: "Flatpak".into(),
            application: Some(Application::Flatpak),
            path: Some(path),
            ..Default::default()
        });
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    result
}

#[cfg(test)]
mod tests {
    use super::{Path, appimage, current_snap, flatpaks, fs, snap};
    use std::os::unix::fs::symlink;
    #[test]
    fn snap_current_revision_and_icon() {
        assert_eq!(
            snap(Path::new("/snap/orbit-studio/271"), "squashfs").as_deref(),
            Some("orbit studio")
        );
        assert!(snap(Path::new("/var/lib/snapd/snap/example/x1"), "fuse.snapfuse").is_some());
        assert!(snap(Path::new("/mnt/other/271"), "squashfs").is_none());
        let tmp = tempfile::tempdir().unwrap();
        for revision in ["1", "2"] {
            let gui = tmp.path().join(revision).join("meta/gui");
            fs::create_dir_all(&gui).unwrap();
            fs::write(
                gui.join("orbit.desktop"),
                "[Desktop Entry]\nName=Orbit Studio\nIcon=${SNAP}/meta/gui/orbit.png\n",
            )
            .unwrap();
            image::RgbaImage::new(32, 32)
                .save(gui.join("orbit.png"))
                .unwrap();
        }
        symlink("2", tmp.path().join("current")).unwrap();
        assert!(!current_snap(&tmp.path().join("1")));
        assert!(current_snap(&tmp.path().join("2")));
        let meta = appimage::inspect(&tmp.path().join("2"), "meta/gui", None);
        assert_eq!(meta.name.as_deref(), Some("Orbit Studio"));
        assert!(meta.icon.is_some());
    }
    #[test]
    fn flatpak_instances_share_one_browsable_deployment() {
        let tmp = tempfile::tempdir().unwrap();
        let files = tmp.path().join("deploy/files");
        fs::create_dir_all(files.join("share/applications")).unwrap();
        fs::write(
            files.join("share/applications/org.demo.Studio.desktop"),
            "[Desktop Entry]\nName=Demo Studio\nIcon=org.demo.Studio\n",
        )
        .unwrap();
        let icons = files.join("share/icons/hicolor/128x128/apps");
        fs::create_dir_all(&icons).unwrap();
        image::RgbaImage::new(32, 32)
            .save(icons.join("org.demo.Studio.png"))
            .unwrap();
        for i in 1..=2 {
            let instance = tmp.path().join(".flatpak").join(i.to_string());
            fs::create_dir_all(&instance).unwrap();
            fs::write(instance.join("pid"), std::process::id().to_string()).unwrap();
            fs::write(
                instance.join("info"),
                format!(
                    "[Application]\nname=org.demo.Studio\n[Instance]\napp-path={}\n",
                    files.display()
                ),
            )
            .unwrap();
        }
        let volumes = flatpaks(tmp.path());
        assert_eq!(volumes.len(), 1);
        assert_eq!(volumes[0].path.as_ref(), Some(&files));
        let meta = appimage::inspect(&files, "share/applications", Some(&volumes[0].device));
        assert_eq!(meta.name.as_deref(), Some("Demo Studio"));
        assert!(meta.icon.is_some());
        fs::remove_dir_all(tmp.path().join(".flatpak")).unwrap();
        assert!(flatpaks(tmp.path()).is_empty());
    }
}
