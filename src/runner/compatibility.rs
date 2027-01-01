//! Resolve Steam compatibility data and select a runner without probing disk
//! on the UI thread. config_info may identify a known runner, never supply one.
use super::*;
use crate::prefetch::Metadata;

fn last_proton(data: &Path, policy: &Metadata) -> Option<PathBuf> {
    let file = policy.file(&data.join("config_info"))?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 64 << 10 {
        return None;
    }
    let mut text = String::new();
    file.take(8192).read_to_string(&mut text).ok()?;
    // Proton writes version, fonts_dir, lib_dir, Steam client, ... .
    let lib = Path::new(text.lines().nth(2)?);
    if !lib.is_absolute() || !lib.ends_with("files/lib") {
        return None;
    }
    Some(lib.parent()?.parent()?.to_owned())
}

impl Runtimes {
    pub(super) fn record_prefix(&mut self, prefix: &Path, policy: &Metadata) {
        let previous = prefix.parent().and_then(|data| last_proton(data, policy));
        self.steam_prefixes.insert(prefix.to_owned(), previous);
    }

    pub(super) fn discover_compat(&mut self, s: &Steam, policy: &Metadata) {
        let mut remaining = 8192;
        for library in &s.libraries {
            let Some(apps) = library.common.parent() else {
                continue;
            };
            let base = apps.join("compatdata");
            if !policy.directory(&base) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&base) else {
                continue;
            };
            for item in entries.take(remaining).flatten() {
                remaining -= 1;
                if !item.file_type().is_ok_and(|t| t.is_dir())
                    || !item
                        .file_name()
                        .to_str()
                        .is_some_and(|n| n.parse::<u32>().is_ok_and(|id| id > 0))
                {
                    continue;
                }
                let prefix = item.path().join("pfx");
                if policy.directory(&prefix.join("drive_c")) {
                    self.record_prefix(&prefix, policy);
                }
            }
            if remaining == 0 {
                break;
            }
        }
    }

    fn trusted_proton<'a>(&'a self, steam: &'a Steam) -> impl Iterator<Item = &'a PathBuf> {
        // An arbitrary secondary library from libraryfolders.vdf must never
        // implicitly supply a native executable to run for an unrelated EXE.
        self.proton.iter().filter(move |dir| {
            steam.libraries.iter().any(|lib| {
                dir.parent().is_some_and(|p| {
                    p == lib.client.join("compatibilitytools.d")
                        || p == lib.client.join("steamapps/common")
                })
            })
        })
    }

    fn is_installer(&self, exe: &Path) -> bool {
        self.program
            .as_ref()
            .map_or_else(|| detection::is_setup(exe), |p| p.setup)
    }
    pub(super) fn use_steam(&self, s: &Steam, exe: &Path, p: &Profile) -> bool {
        !p.isolated
            && p.prefix.is_empty()
            && !self.is_installer(exe)
            && s.game(exe).is_some_and(|g| self.steam_bin(s, g).is_some())
    }
    pub fn game_like(&self, s: &Steam, exe: &Path) -> bool {
        s.game(exe).is_some()
            || self.program.as_ref().is_some_and(|p| p.game_dir.is_some())
            || exe.starts_with(home().join("Games"))
            || exe.components().any(|c| c.as_os_str() == "compatdata")
    }
    pub fn auto(&self, s: &Steam, exe: &Path, p: &Profile) -> Engine {
        if self.use_steam(s, exe, p) {
            return Engine::Steam;
        }
        let prefix = self.prefix_base(s, exe, p);
        let steam_prefix = s.compat(&prefix).is_some();
        if steam_prefix {
            if let Some(Some(previous)) = self.steam_prefixes.get(&prefix)
                && let Some(dir) = self.trusted_proton(s).find(|dir| *dir == previous)
            {
                return Engine::Local(dir.clone());
            }
        } else if self.wine.is_some() && (!self.game_like(s, exe) || self.is_installer(exe)) {
            return Engine::Wine;
        }
        if self.umu.is_some() {
            return Engine::Umu;
        }
        if let Some(runtime) = self.trusted_proton(s).next() {
            return Engine::Local(runtime.clone());
        }
        if self.wine.is_some() && !steam_prefix {
            return Engine::Wine;
        }
        Engine::Auto
    }

    pub fn steam_helper(s: &Steam, prefix: &Path, exe: &str) -> Result<Plan> {
        ensure!(s.compat(prefix).is_some(), "Choose a Steam prefix");
        ensure!(
            matches!(exe, "winecfg" | "uninstaller"),
            "Unknown prefix tool"
        );
        let profile = Profile {
            prefix: prefix
                .to_str()
                .context("Prefix path needs UTF-8")?
                .to_owned(),
            ..Default::default()
        };
        let mut plan = Self::prepare_launch(s, Path::new(exe), &profile, None)?;
        plan.cwd = prefix.to_owned();
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steam::Library;
    use std::os::unix::fs::symlink;

    fn steam(client: &Path) -> Steam {
        let common = client.join("steamapps/common");
        let mut steam = Steam::default();
        for (name, id) in [("First", 42), ("Second", 55)] {
            let directory = common.join(name);
            steam.games.insert(
                directory.clone(),
                Game {
                    name: name.into(),
                    id,
                    directory,
                    library: 0,
                    stats: Default::default(),
                },
            );
        }
        steam.libraries.push(Library {
            common,
            client: client.to_owned(),
            label: "Steam".into(),
            flatpak: false,
        });
        steam
    }
    #[test]
    fn route_by_selected_prefix_and_honor_explicit_overrides() -> Result<()> {
        let s = steam(Path::new("/steam"));
        let exe = Path::new("/steam/steamapps/common/First/Game.exe");
        let msi = Path::new("/downloads/Update.msi");
        let first = Path::new("/steam/steamapps/compatdata/42");
        let other = Path::new("/steam/steamapps/compatdata/55");
        let root = other.join("pfx");
        let mut p = Profile {
            prefix: root.display().to_string(),
            ..Default::default()
        };
        let mut r = Runtimes {
            steam: Some("/bin/steam".into()),
            wine: Some("/bin/wine".into()),
            umu: Some("/bin/umu-run".into()),
            ..Default::default()
        };
        assert_eq!(s.compat(other), Some((0, 55)));
        assert_eq!(s.compat(&root), Some((0, 55)));
        for path in [
            "/elsewhere/steamapps/compatdata/55/pfx",
            "/steam/steamapps/compatdata/../55",
            "/steam/steamapps/compatdata/055",
            "/steam/steamapps/compatdata/55/pfx/pfx",
        ] {
            assert!(s.compat(Path::new(path)).is_none());
        }
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.program, Path::new("/bin/umu-run"));
        assert_eq!(plan.env["WINEPREFIX"], other.as_os_str());
        assert_eq!(plan.env["GAMEID"], "umu-55");
        assert_eq!(plan.env["STORE"], "steam");
        assert_eq!(
            plan.env["STEAM_COMPAT_INSTALL_PATH"],
            "/steam/steamapps/common/Second"
        );
        assert_eq!(plan.args, [exe.as_os_str()]);
        let plan = r.launch(&s, msi, &p)?;
        assert_eq!(plan.args, ["msiexec", "/i", "/downloads/Update.msi"]);
        let plan = r.launch(&s, &root.join("drive_c/Helper.exe"), &Profile::default())?;
        assert_eq!(plan.env["WINEPREFIX"], other.as_os_str());
        assert_eq!(plan.env["GAMEID"], "umu-55");

        p.game_id = "umu-override".into();
        p.store = Store::Gog;
        p.prefix = first.display().to_string();
        let plan = r.launch(&s, msi, &p)?;
        assert_eq!(plan.env["GAMEID"], "umu-override");
        assert_eq!(plan.env["STORE"], "gog");
        assert_eq!(plan.env["WINEPREFIX"], first.as_os_str());
        p.engine = Engine::Wine;
        assert_eq!(
            r.launch(&s, msi, &p)?.env["WINEPREFIX"],
            first.join("pfx").as_os_str()
        );
        p.engine = Engine::Umu;
        p.prefix = "/games/standalone/pfx".into();
        assert_eq!(
            r.launch(&s, msi, &p)?.env["WINEPREFIX"],
            "/games/standalone/pfx"
        );
        let isolated = Profile {
            isolated: true,
            ..Default::default()
        };
        assert_ne!(
            r.launch(&s, exe, &isolated)?.env["WINEPREFIX"],
            first.as_os_str()
        );
        r.umu = None;
        assert_eq!(
            r.auto(&s, &root.join("drive_c/Helper.exe"), &Profile::default()),
            Engine::Auto
        );
        Ok(())
    }

    #[test]
    fn use_recorded_build_only_from_trusted_candidates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let s = steam(dir.path());
        let common = dir.path().join("steamapps/common");
        let data = dir.path().join("steamapps/compatdata/42");
        let pfx = data.join("pfx");
        fs::create_dir_all(pfx.join("drive_c"))?;
        fs::create_dir_all(data.with_file_name("55").join("pfx"))?;
        let matching = common.join("Proton 9");
        let other = dir.path().join("extra/steamapps/common/Proton 15");
        let mut r = Runtimes {
            umu: Some("/bin/umu-run".into()),
            proton: vec![other.clone(), common.join("Proton 10"), matching.clone()],
            ..Default::default()
        };
        let config = data.join("config_info");
        fs::write(
            &config,
            format!("9.0\nfonts\n{}/files/lib/\n", matching.display()),
        )?;
        let policy = Metadata::snapshot();
        r.discover_compat(&s, &policy);
        assert_eq!(r.steam_prefixes.len(), 1);
        let p = Profile {
            prefix: pfx.display().to_string(),
            ..Default::default()
        };
        let exe = Path::new("/mod-helper.exe");
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.env["PROTONPATH"], matching.as_os_str());
        assert_eq!(plan.env["WINEPREFIX"], data.as_os_str());

        fs::write(
            &config,
            format!("15.0\nfonts\n{}/files/lib/\n", other.display()),
        )?;
        r.discover_compat(&s, &policy);
        assert_eq!(r.auto(&s, exe, &p), Engine::Umu);
        fs::rename(&config, data.join("other"))?;
        symlink("other", &config)?;
        r.discover_compat(&s, &policy);
        assert_eq!(r.steam_prefixes[&pfx], None);
        r.umu = None;
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.program, common.join("Proton 10/proton"));
        assert_eq!(plan.env["SteamAppId"], "42");
        assert_eq!(plan.env["STEAM_COMPAT_DATA_PATH"], data.as_os_str());
        assert_eq!(plan.env["WINEPREFIX"], pfx.as_os_str());
        Ok(())
    }
}
