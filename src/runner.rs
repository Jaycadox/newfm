//! Windows launch plans and per-file profiles. Never build a shell command
//! out of an executable name, a prefix, a game title or launch arguments.
use crate::{
    activation, doctor,
    files::{config, home, xdg},
    steam::{Game, Steam},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub fn executable(name: &str) -> Option<PathBuf> {
    let env = activation::session_value("PATH")?;
    std::env::split_paths(&env)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| doctor::executable(p) && p.is_file())
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: BTreeMap<String, OsString>,
    pub cwd: PathBuf,
}
impl Plan {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            program: bin.into(),
            args: vec![],
            env: BTreeMap::new(),
            cwd: home(),
        }
    }
    pub fn arg(&mut self, arg: impl Into<OsString>) -> &mut Self {
        self.args.push(arg.into());
        self
    }
    pub fn args<I: IntoIterator<Item = impl Into<OsString>>>(&mut self, args: I) -> &mut Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
    fn set(&mut self, name: &str, value: impl Into<OsString>) {
        self.env.insert(name.into(), value.into());
    }
    pub fn line(&self) -> String {
        shell_words::join(
            std::iter::once(self.program.as_os_str())
                .chain(self.args.iter().map(|s| s.as_os_str()))
                .map(|v| v.to_string_lossy()),
        )
    }
}
#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Engine {
    #[default]
    Auto,
    Wine,
    Umu,
    Ge,
    Steam,
    Local(PathBuf),
    Desktop,
}
impl Engine {
    pub fn name(&self) -> String {
        match self {
            Self::Auto => "Automatic".into(),
            Self::Wine => "Wine".into(),
            Self::Umu => "UMU-Proton".into(),
            Self::Ge => "GE-Proton".into(),
            Self::Steam => "Steam".into(),
            Self::Desktop => "System default".into(),
            Self::Local(dir) => crate::files::label(dir),
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Profile {
    pub engine: Engine,
    pub args: String,
    pub prefix: String,
    pub fps: String,
    pub game_id: String,
    pub wine_d3d: bool,
    pub no_esync: bool,
    pub no_fsync: bool,
    pub hud: bool,
    pub gamemode: bool,
    pub logs: bool,
    pub virtual_desktop: bool,
    pub isolated: bool,
}
fn profile_dir() -> PathBuf {
    config().with_file_name("windows")
}
fn profile_path(exe: &Path) -> PathBuf {
    profile_dir().join(
        blake3::hash(exe.as_os_str().as_encoded_bytes())
            .to_hex()
            .as_str(),
    )
}
#[derive(Serialize, Deserialize)]
struct Saved {
    path: PathBuf,
    dev: u64,
    ino: u64,
    profile: Profile,
}
pub fn load(exe: &Path) -> Result<Profile> {
    let data = match fs::read(profile_path(exe)) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.into()),
    };
    let m = fs::metadata(exe)?;
    let saved: Saved = serde_json::from_slice(&data)?;
    Ok(
        if saved.path == exe && saved.dev == m.dev() && saved.ino == m.ino() {
            saved.profile
        } else {
            Profile::default()
        },
    )
}
pub fn save(exe: &Path, p: &Profile) -> Result<()> {
    let m = fs::metadata(exe)?;
    ensure!(m.is_file(), "Choose a file");
    validate(p)?;
    let dir = profile_dir();
    fs::create_dir_all(&dir)?;
    let temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(
        temp.as_file(),
        &Saved {
            path: exe.to_owned(),
            dev: m.dev(),
            ino: m.ino(),
            profile: p.clone(),
        },
    )?;
    temp.persist(profile_path(exe))?;
    Ok(())
}
fn validate(p: &Profile) -> Result<()> {
    ensure!(
        p.prefix.is_empty() || Path::new(&p.prefix).is_absolute() || p.prefix.starts_with("~/"),
        "Prefix needs an absolute path or ~/…"
    );
    ensure!(
        p.fps.is_empty() || p.fps.parse::<u16>().is_ok_and(|n| (1..=1000).contains(&n)),
        "Frame limit must be between 1 and 1000"
    );
    ensure!(
        p.game_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
        "Invalid UMU game ID"
    );
    shell_words::split(&p.args).context("Check argument quotes")?;
    Ok(())
}
#[derive(Default, Clone)]
pub struct Runtimes {
    pub wine: Option<PathBuf>,
    pub umu: Option<PathBuf>,
    pub steam: Option<PathBuf>,
    pub flatpak: Option<PathBuf>,
    pub proton: Vec<PathBuf>,
    pub saved: Vec<PathBuf>,
    pub prefixes: Vec<PathBuf>,
    pub gamemode: Option<PathBuf>,
}
impl Runtimes {
    pub fn detect(s: &Steam) -> Self {
        let mut runs = Self {
            wine: executable("wine").or_else(|| executable("wine64")),
            umu: executable("umu-run"),
            steam: executable("steam"),
            flatpak: executable("flatpak"),
            gamemode: executable("gamemoderun"),
            ..Default::default()
        };
        for file in fs::read_dir(profile_dir())
            .into_iter()
            .flatten()
            .flatten()
            .take(512)
        {
            if let Ok(data) = fs::read(file.path())
                && let Ok(saved) = serde_json::from_slice::<Saved>(&data)
            {
                runs.saved.push(saved.path)
            }
        }
        runs.saved.sort();
        if home().join(".wine/drive_c").is_dir() {
            runs.prefixes.push(home().join(".wine"))
        }
        for base in [
            xdg("XDG_DATA_HOME", ".local/share").join("prefixes"),
            home().join("Games/umu"),
        ] {
            for entry in fs::read_dir(base).into_iter().flatten().flatten().take(256) {
                let path = entry.path();
                if path.join("drive_c").is_dir() {
                    runs.prefixes.push(path)
                }
            }
        }
        let mut dirs = vec![
            home().join(".local/share/Steam/compatibilitytools.d"),
            home().join(".local/share/umu/compatibilitytools"),
        ];
        for lib in &s.libraries {
            dirs.push(lib.client.join("compatibilitytools.d"));
            if crate::prefetch::local_volume(&lib.common) {
                dirs.push(lib.common.clone());
            }
        }
        dirs.sort();
        dirs.dedup();
        for dir in dirs {
            for file in fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .take(4096)
            {
                let path = file.path();
                if dir.ends_with("common")
                    && !file.file_name().to_string_lossy().starts_with("Proton")
                {
                    continue;
                }
                if doctor::executable(&path.join("proton")) && path.join("proton").is_file() {
                    runs.proton.push(path)
                }
            }
        }
        runs.proton
            .sort_by_cached_key(|p| std::cmp::Reverse(crate::files::label(p)));
        runs.proton.dedup();
        runs.prefixes.sort();
        runs
    }
    pub fn steam_bin(&self, s: &Steam, g: &Game) -> Option<Plan> {
        let mut launch = if s.libraries[g.library].flatpak {
            let mut plan = Plan::new(self.flatpak.clone()?);
            plan.args(["run", "com.valvesoftware.Steam"]);
            plan
        } else {
            Plan::new(self.steam.clone()?)
        };
        launch.args(["-applaunch", &g.id.to_string()]);
        Some(launch)
    }
    pub fn auto(&self, s: &Steam, exe: &Path) -> Engine {
        let game = s.game(exe);
        let is_installer = installer(exe)
            || matches!(
                exe.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("setup" | "install" | "uninstall" | "unins000")
            );
        if !is_installer
            && let Some(g) = game
            && self.steam_bin(s, g).is_some()
        {
            return Engine::Steam;
        }
        let games = game.is_some()
            || exe.starts_with(home().join("Games"))
            || exe.components().any(|c| c.as_os_str() == "compatdata");
        if self.wine.is_some() && (!games || is_installer) {
            return Engine::Wine;
        }
        if self.umu.is_some() {
            return Engine::Umu;
        }
        if games && let Some(runtime) = self.proton.first() {
            return Engine::Local(runtime.clone());
        }
        if self.wine.is_some() {
            return Engine::Wine;
        }
        if let Some(runtime) = self.proton.first() {
            return Engine::Local(runtime.clone());
        }
        Engine::Auto
    }
    pub fn launch(&self, s: &Steam, path: &Path, profile: &Profile) -> Result<Plan> {
        validate(profile)?;
        let game = s.game(path);
        let engine = if profile.engine == Engine::Auto {
            self.auto(s, path)
        } else {
            profile.engine.clone()
        };
        let args = shell_words::split(&profile.args)?;
        let prefix = prefix(s, path, profile);
        let mut plan = match &engine {
            Engine::Desktop => {
                let mut p = Plan::new(executable("xdg-open").context("xdg-open is unavailable")?);
                p.arg(path);
                return Ok(p);
            }
            Engine::Auto => anyhow::bail!("Install Wine or UMU-Proton, then refresh the runners."),
            Engine::Steam => self
                .steam_bin(
                    s,
                    game.context("This file isn't in a registered Steam game")?,
                )
                .context("Steam launcher missing")?,
            Engine::Wine => Plan::new(self.wine.clone().context("Wine is not installed")?),
            Engine::Local(dir) if self.umu.is_none() => {
                ensure!(
                    self.proton.contains(dir),
                    "This Proton version is no longer installed"
                );
                let client = s
                    .libraries
                    .first()
                    .context("Install Steam or use UMU to run standalone Proton builds")?;
                let mut p = Plan::new(dir.join("proton"));
                p.set("STEAM_COMPAT_CLIENT_INSTALL_PATH", client.client.clone());
                let data = if prefix.ends_with("pfx") {
                    prefix.parent().unwrap().to_owned()
                } else {
                    prefix.clone()
                };
                p.set("STEAM_COMPAT_DATA_PATH", data);
                p.arg("run");
                p
            }
            _ => {
                let mut p = Plan::new(
                    self.umu
                        .clone()
                        .context("Install umu-launcher for this runner")?,
                );
                let id = if !profile.game_id.is_empty() {
                    profile.game_id.clone()
                } else {
                    game.map_or_else(|| "umu-default".to_owned(), |g| format!("umu-{}", g.id))
                };
                p.set("GAMEID", id);
                if let Engine::Local(dir) = &engine {
                    ensure!(self.proton.contains(dir), "Proton build missing");
                    p.set("PROTONPATH", dir)
                } else if engine == Engine::Ge {
                    p.set("PROTONPATH", "GE-Proton")
                }
                p
            }
        };
        plan.cwd = path.parent().unwrap_or(Path::new("/")).to_owned();
        if engine != Engine::Steam {
            plan.set("WINEPREFIX", prefix);
            if engine == Engine::Wine && profile.virtual_desktop {
                plan.args(["explorer", "/desktop=NewFM,1280x800"]);
            }
            if installer(path) {
                plan.args(["msiexec", "/i"]);
            }
            plan.arg(path);
        }
        if !args.is_empty() {
            ensure!(
                engine != Engine::Steam,
                "Use Steam launch options or a direct runner to pass arguments"
            );
            plan.args(args);
        }
        if profile.wine_d3d {
            plan.set("PROTON_USE_WINED3D", "1");
            plan.set("WINEDLLOVERRIDES", "d3d11,d3d10core,dxgi,d3d9=b")
        }
        if profile.no_esync {
            plan.set("PROTON_NO_ESYNC", "1");
            plan.set("WINEESYNC", "0")
        }
        if profile.no_fsync {
            plan.set("PROTON_NO_FSYNC", "1");
            plan.set("WINEFSYNC", "0")
        }
        if profile.logs {
            plan.set("PROTON_LOG", "1");
            plan.set("UMU_LOG", "1")
        } else {
            plan.set("WINEDEBUG", "-all")
        }
        if profile.hud {
            plan.set("DXVK_HUD", "fps,frametimes,gpuload,devinfo")
        }
        if !profile.fps.is_empty() {
            plan.set("DXVK_FRAME_RATE", profile.fps.clone());
            plan.set("VKD3D_FRAME_RATE", profile.fps.clone())
        }
        if profile.gamemode {
            let bin = self.gamemode.clone().context("GameMode is unavailable")?;
            plan.args
                .insert(0, std::mem::replace(&mut plan.program, bin).into());
        }
        Ok(plan)
    }
}
fn installer(p: &Path) -> bool {
    p.extension().is_some_and(|s| s.eq_ignore_ascii_case("msi"))
}
pub fn prefix(s: &Steam, path: &Path, profile: &Profile) -> PathBuf {
    if !profile.prefix.is_empty() {
        return if let Some(relative) = profile.prefix.strip_prefix("~/") {
            home().join(relative)
        } else {
            profile.prefix.clone().into()
        };
    }
    if !profile.isolated {
        if let Some(root) = path
            .ancestors()
            .find(|p| p.ends_with("drive_c"))
            .and_then(Path::parent)
        {
            return root.to_owned();
        }
        if let Some(game) = s.game(path) {
            return s.prefix(game);
        }
    }
    let mut base = xdg("XDG_DATA_HOME", ".local/share").join("prefixes");
    if profile.isolated || path.starts_with(home().join("Games")) {
        let key =
            blake3::hash(path.parent().unwrap_or(path).as_os_str().as_encoded_bytes()).to_hex();
        base.push(format!(
            "{}-{}",
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .take(40)
                .collect::<String>(),
            &key[..10]
        ));
    } else {
        base.push("Windows")
    }
    base
}
pub fn check_windows(path: &Path) -> Result<()> {
    let mut f = fs::File::open(path)?;
    ensure!(f.metadata()?.is_file(), "Choose a Windows program");
    let mut b = [0; 64];
    f.read_exact(&mut b)
        .context("Incomplete Windows executable")?;
    if installer(path) {
        ensure!(
            b.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
            "Invalid MSI file"
        );
        return Ok(());
    }
    ensure!(&b[..2] == b"MZ", "Missing Windows executable header");
    f.seek(std::io::SeekFrom::Start(
        u32::from_le_bytes(b[60..64].try_into()?) as u64,
    ))?;
    f.read_exact(&mut b[..24])?;
    ensure!(
        &b[..4] == b"PE\0\0" && b[23] & 0x20 == 0,
        "Not a launchable Windows executable"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_routing_and_literal_arguments() -> Result<()> {
        let mut r = Runtimes {
            wine: Some("/bin/wine".into()),
            umu: Some("/bin/umu-run".into()),
            ..Default::default()
        };
        let s = Steam::default();
        let exe = Path::new("/games/Space name/drive_c/Tools/setup.exe");
        let p = Profile {
            args: r#"--title "literal value" $HOME ;"#.into(),
            ..Default::default()
        };
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.env["WINEPREFIX"], "/games/Space name");
        assert_eq!(
            plan.args,
            [
                exe.as_os_str(),
                "--title".as_ref(),
                "literal value".as_ref(),
                "$HOME".as_ref(),
                ";".as_ref()
            ]
        );
        r.wine = None;
        assert_eq!(r.auto(&s, exe), Engine::Umu);
        assert_eq!(
            r.launch(&s, &home().join("game.msi"), &p)?.args[0],
            "msiexec"
        );
        Ok(())
    }
}
pub fn windows(e: &crate::Entry) -> bool {
    !e.dir && (e.regular || e.link) && matches!(e.ext.as_str(), "exe" | "msi")
}
