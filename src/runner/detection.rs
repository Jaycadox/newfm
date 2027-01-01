//! Bounded probes for an explicitly chosen program. No recursive drive walks.
use super::*;
use std::os::unix::fs::OpenOptionsExt;

#[derive(Clone, Default, Debug)]
pub struct Program {
    pub architecture: &'static str,
    pub kind: &'static str,
    pub game_dir: Option<PathBuf>,
    pub setup: bool,
}
pub(super) fn architecture(f: &mut fs::File, header: &[u8; 64], dll: bool) -> Result<&'static str> {
    let mut b = *header;
    ensure!(&b[..2] == b"MZ", "Missing Windows executable header");
    f.seek(std::io::SeekFrom::Start(
        u32::from_le_bytes(b[60..64].try_into()?) as u64,
    ))?;
    f.read_exact(&mut b[..24])?;
    ensure!(
        &b[..4] == b"PE\0\0" && (b[23] & 0x20 != 0) == dll,
        "{}",
        if dll {
            "Not a Windows DLL"
        } else {
            "Not a launchable Windows executable"
        }
    );
    let architecture = match u16::from_le_bytes([b[4], b[5]]) {
        0x14c => "x86",
        0x8664 => "x64",
        0xaa64 => "ARM64",
        0xa641 => "ARM64EC",
        _ => "PE",
    };
    Ok(architecture)
}
impl Program {
    pub fn inspect(path: &Path) -> Result<Self> {
        let mut f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)?;
        ensure!(f.metadata()?.is_file(), "Choose a Windows program");
        let mut b = [0; 64];
        f.read_exact(&mut b)
            .context("Incomplete Windows executable")?;
        if installer(path) {
            ensure!(
                b.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
                "Invalid MSI file"
            );
            return Ok(Self {
                architecture: "MSI",
                kind: "Installer",
                setup: true,
                ..Default::default()
            });
        }
        let architecture = architecture(&mut f, &b, false)?;
        let setup = is_setup(path);
        let mut p = Self {
            architecture,
            kind: if setup { "Setup" } else { "Application" },
            setup,
            ..Default::default()
        };
        if !setup {
            if let Some((root, label)) = game_layout(path) {
                p.game_dir = Some(root);
                p.kind = label;
            } else if path.ancestors().any(|a| a.ends_with("drive_c")) {
                p.kind = "Installed application";
            }
        }
        Ok(p)
    }
}

pub(super) fn is_setup(path: &Path) -> bool {
    if installer(path) {
        return true;
    }
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    [
        "setup",
        "install",
        "unins",
        "vc_redist",
        "vcredist",
        "dxsetup",
        "dotnet",
        "uninstall",
        "oalinst",
        "ueprereq",
        "prereq",
        "redist",
        "crashreport",
    ]
    .iter()
    .any(|prefix| stem.starts_with(prefix))
        || stem.ends_with("setup")
        || stem.ends_with("installer")
        || path.ancestors().any(|p| {
            p.file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("_CommonRedist"))
        })
}

fn game_layout(path: &Path) -> Option<(PathBuf, &'static str)> {
    let dir = path.parent()?;
    if let Some(bin) = dir.ancestors().take(3).find(|p| {
        p.file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Binaries"))
    }) {
        let root = bin.parent()?;
        if dir
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Win64") || s.eq_ignore_ascii_case("Win32"))
        {
            return Some((root.to_owned(), "Unreal Engine"));
        }
    }
    if path
        .ancestors()
        .any(|p| p.ends_with("steamapps/common") || p.ends_with("compatdata"))
    {
        return Some((dir.to_owned(), "Steam"));
    }
    // Metadata in sibling directories is only speculative on local SSDs.
    if crate::prefetch::local_volume(dir)
        && let Some(kind) = markers(dir, path)
    {
        return Some((dir.to_owned(), kind));
    }
    if path.starts_with(home().join("Games")) {
        return Some((dir.to_owned(), "Game"));
    }
    None
}
fn markers(dir: &Path, exe: &Path) -> Option<&'static str> {
    let mut data = exe.file_stem()?.to_os_string();
    data.push("_Data");
    if fs::symlink_metadata(dir.join(data)).is_ok_and(|m| m.is_dir()) {
        return Some("Unity");
    }
    for (file, label) in [
        ("UnityPlayer.dll", "Unity"),
        ("GameAssembly.dll", "Unity"),
        ("steam_api64.dll", "Steamworks"),
        ("steam_api.dll", "Steamworks"),
        ("EOSSDK-Win64-Shipping.dll", "Epic Online Services"),
        ("Galaxy64.dll", "GOG Galaxy"),
        ("SDL2.dll", "SDL"),
        ("SDL3.dll", "SDL"),
    ] {
        if fs::symlink_metadata(dir.join(file)).is_ok_and(|m| m.is_file()) {
            return Some(label);
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognize_setups_inside_steam_and_read_machine() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let f = temp.path().join("Setup_x64.ExE");
        let mut data = [0u8; 100];
        data[0..2].copy_from_slice(b"MZ");
        data[60] = 64;
        data[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        fs::write(&f, data)?;
        let p = Program::inspect(&f)?;
        assert!(p.setup);
        assert_eq!(p.architecture, "x64");
        assert!(is_setup(Path::new("Game/_CommonRedist/bin/runtime.exe")));
        assert!(is_setup(Path::new("Game/Unins001.exe")));
        assert!(!is_setup(Path::new("Game/Space.exe")));
        assert_eq!(
            game_layout(Path::new("/Game/Binaries/Win64/Game.exe")),
            Some(("/Game".into(), "Unreal Engine"))
        );
        fs::create_dir(temp.path().join("Test_Data"))?;
        assert_eq!(
            markers(temp.path(), &temp.path().join("Test.exe")),
            Some("Unity")
        );
        data[87] = 0x20;
        fs::write(&f, data)?;
        assert!(Program::inspect(&f).is_err());
        Ok(())
    }
}
