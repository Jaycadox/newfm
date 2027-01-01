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
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    fs,
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

mod compatibility;
mod detection;
pub mod manage;
pub mod overrides;
mod progress;
pub mod proton;
pub use detection::Program;
pub use progress::Setup;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Gpu {
    #[default]
    System,
    Discrete,
    Nvidia,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum WineArch {
    #[default]
    Auto,
    Win32,
    Win64,
    Wow64,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Store {
    #[default]
    Auto,
    Steam,
    Epic,
    Gog,
    BattleNet,
    Ubisoft,
}

pub fn executable(name: &str) -> Option<PathBuf> {
    let env = activation::session_value("PATH")?;
    std::env::split_paths(&env)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| doctor::executable(p) && p.is_file())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    pub fn prepare_prefix(&self) -> Result<()> {
        if let Some(prefix) = self.env.get("WINEPREFIX") {
            let base = xdg("XDG_DATA_HOME", ".local/share").join("prefixes");
            let prefix = Path::new(prefix);
            if prefix.starts_with(&base) {
                fs::create_dir_all(&base)?;
            }
            // Proton creates pfx/ and locks a file in its parent first.
            // Wine must own creation of the prefix itself.
            if let Some(data) = self.env.get("STEAM_COMPAT_DATA_PATH") {
                let data = Path::new(data);
                ensure!(
                    data.is_absolute() && prefix == data.join("pfx"),
                    "Invalid Proton data path"
                );
                fs::create_dir_all(data).context("Could not create Proton data folder")?;
            } else if let Some(parent) = prefix.parent() {
                ensure!(
                    parent.is_dir(),
                    "Could not open the prefix folder {}",
                    parent.display()
                );
            }
        }
        Ok(())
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
    pub dlls: Vec<String>,
    pub wine_d3d: bool,
    pub no_esync: bool,
    pub no_fsync: bool,
    pub hud: bool,
    pub gamemode: bool,
    pub logs: bool,
    pub virtual_desktop: bool,
    pub isolated: bool,
    pub gpu: Gpu,
    pub arch: WineArch,
    pub store: Store,
    pub resolution: String,
    pub english: bool,
    pub mango: bool,
    pub no_nvapi: bool,
    pub cwd: String,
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
pub fn forget(exe: &Path) -> Result<()> {
    match fs::remove_file(profile_path(exe)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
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
    ensure!(
        p.cwd.is_empty() || Path::new(&p.cwd).is_absolute() || p.cwd.starts_with("~/"),
        "Working folder needs an absolute path or ~/…"
    );
    if !p.resolution.is_empty() {
        ensure!(
            p.resolution.split_once('x').is_some_and(|(a, b)| [a, b]
                .iter()
                .all(|s| s.parse::<u16>().is_ok_and(|n| (240..=16384).contains(&n)))),
            "Enter a resolution like 1920x1080"
        );
    }
    ensure!(
        p.dlls.len() <= 64 && p.dlls.iter().all(|n| overrides::valid(n)),
        "Invalid DLL override"
    );
    shell_words::split(&p.args).context("Check argument quotes")?;
    Ok(())
}
#[derive(Default, Clone)]
pub struct Runtimes {
    pub program: Option<Program>,
    pub wine: Option<PathBuf>,
    pub umu: Option<PathBuf>,
    pub steam: Option<PathBuf>,
    pub flatpak: Option<PathBuf>,
    pub proton: Vec<PathBuf>,
    pub saved: HashMap<PathBuf, Engine>,
    pub prefixes: Vec<PathBuf>,
    pub steam_prefixes: HashMap<PathBuf, Option<PathBuf>>,
    pub gamemode: Option<PathBuf>,
}
impl Runtimes {
    fn base(program: Option<Program>) -> Self {
        Self {
            program,
            wine: executable("wine").or_else(|| executable("wine64")),
            umu: executable("umu-run"),
            steam: executable("steam"),
            flatpak: executable("flatpak"),
            gamemode: executable("gamemoderun"),
            ..Default::default()
        }
    }
    pub fn prepare(s: &Steam, path: &Path, profile: &Profile) -> Result<Plan> {
        let program = Program::inspect(path)?;
        Self::prepare_launch(s, path, profile, Some(program))
    }
    fn prepare_launch(
        s: &Steam,
        path: &Path,
        profile: &Profile,
        program: Option<Program>,
    ) -> Result<Plan> {
        let mut runs = Self::base(program);
        // On a cold open the delayed Steam refresh may not have run yet.
        let fresh;
        let s = if path.ancestors().any(|p| p.ends_with("steamapps/common"))
            && s.game(path).is_none()
            || s.libraries.is_empty()
                && [path, Path::new(&profile.prefix)]
                    .iter()
                    .any(|p| p.ancestors().any(|a| a.ends_with("steamapps/compatdata")))
        {
            fresh = crate::steam::discover(&[path.to_owned()], false);
            &fresh
        } else {
            s
        };
        let prefix = runs.prefix_base(s, path, profile);
        let compat = s.compat(&prefix).is_some();
        let title = runs.use_steam(s, path, profile);
        if compat
            && !matches!(profile.engine, Engine::Steam | Engine::Desktop)
            && !(profile.engine == Engine::Auto && title)
        {
            ensure!(
                prefix.join("drive_c").is_dir(),
                "No Windows prefix here yet. Start the game through Steam first or choose a separate prefix."
            );
            runs.record_prefix(&prefix, &crate::prefetch::Metadata::snapshot());
        }
        // Launching a utility need not enumerate every other saved program,
        // prefix and Steam library. Full discovery is for the manager only.
        if matches!(profile.engine, Engine::Local(_))
            || profile.engine == Engine::Auto
                && !title
                && (compat
                    || runs.umu.is_none() && (runs.wine.is_none() || runs.game_like(s, path)))
        {
            runs.discover_proton(s)
        }
        let mut plan = runs.launch(s, path, profile)?;
        if (plan.env.contains_key("GAMEID") || plan.env.contains_key("STEAM_COMPAT_DATA_PATH"))
            && !plan.env.contains_key("STEAM_COMPAT_INSTALL_PATH")
            && let Some((lib, id)) = s.compat(&prefix)
            && let Some(game) = s.installed_game(lib, id)
        {
            plan.set("STEAM_COMPAT_INSTALL_PATH", game.directory);
        }
        Ok(plan)
    }
    pub fn detect(s: &Steam, target: Option<&Path>) -> Self {
        Self::inventory(s, target, false)
    }
    pub fn cached_inventory(s: &Steam) -> Self {
        Self::inventory(s, None, true)
    }
    fn inventory(s: &Steam, target: Option<&Path>, speculative: bool) -> Self {
        let policy = crate::prefetch::Metadata::snapshot();
        let mut runs = Self::base(target.and_then(|path| Program::inspect(path).ok()));
        let profiles = profile_dir();
        for file in (!speculative || policy.directory(&profiles))
            .then(|| fs::read_dir(profiles))
            .into_iter()
            .flatten()
            .flatten()
            .flatten()
            .take(512)
        {
            if file.file_type().is_ok_and(|m| m.is_file())
                && file.metadata().is_ok_and(|m| m.len() <= 1 << 20)
                && let Ok(data) = fs::read(file.path())
                && let Ok(saved) = serde_json::from_slice::<Saved>(&data)
                && saved.path.is_absolute()
                && file.path() == profile_path(&saved.path)
            {
                runs.saved.insert(saved.path, saved.profile.engine);
            }
        }
        if policy.directory(&home().join(".wine/drive_c")) {
            runs.prefixes.push(home().join(".wine"))
        }
        for base in [
            xdg("XDG_DATA_HOME", ".local/share").join("prefixes"),
            home().join("Games/umu"),
            home().join("Games/Heroic/Prefixes/default"),
            home().join(".local/share/bottles/bottles"),
            home().join(".var/app/com.usebottles.bottles/data/bottles/bottles"),
        ] {
            if !policy.directory(&base) {
                continue;
            }
            for entry in fs::read_dir(base).into_iter().flatten().flatten().take(256) {
                let path = entry.path();
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                for root in [path.join("pfx"), path] {
                    if policy.directory(&root.join("drive_c")) {
                        runs.prefixes.push(root);
                        break;
                    }
                }
            }
        }
        runs.prefixes.sort();
        runs.prefixes.dedup();
        let fresh;
        let s = if s.libraries.is_empty() {
            fresh = crate::steam::discover(&[], false);
            &fresh
        } else {
            s
        };
        runs.discover_proton(s);
        runs.discover_compat(s, &policy);
        runs
    }
    fn discover_proton(&mut self, s: &Steam) {
        let mut dirs = vec![
            home().join(".local/share/umu/compatibilitytools"),
            home().join(".local/share/Steam/compatibilitytools.d"),
            home().join(".config/heroic/tools/proton"),
            home().join(".var/app/com.heroicgameslauncher.hgl/config/heroic/tools/proton"),
        ];
        for lib in &s.libraries {
            dirs.push(lib.client.join("compatibilitytools.d"));
            dirs.push(lib.common.clone());
        }
        dirs.sort();
        dirs.dedup();
        let policy = crate::prefetch::Metadata::snapshot();
        for dir in dirs {
            if !policy.directory(&dir) {
                continue;
            }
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
                if file.file_type().is_ok_and(|f| f.is_dir())
                    && policy.directory(&path)
                    && verified_proton(&path)
                {
                    self.proton.push(path)
                }
            }
        }
        self.proton
            .sort_by_cached_key(|p| std::cmp::Reverse(version_key(&crate::files::label(p))));
        self.proton.dedup();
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
    pub fn launch(&self, s: &Steam, path: &Path, profile: &Profile) -> Result<Plan> {
        validate(profile)?;
        let game = s.game(path);
        let engine = if profile.engine == Engine::Auto {
            self.auto(s, path, profile)
        } else {
            profile.engine.clone()
        };
        let args = shell_words::split(&profile.args)?;
        let prefix = self.prefix(s, path, profile);
        let compat = s.compat(&prefix);
        let id = compat.map(|(_, id)| id).or_else(|| game.map(|g| g.id));
        let install = compat.map_or(game, |(library, id)| {
            s.games
                .values()
                .find(|g| (g.library, g.id) == (library, id))
        });
        let mut plan = match &engine {
            Engine::Desktop => {
                let mut p = Plan::new(executable("xdg-open").context("xdg-open is unavailable")?);
                p.arg(path);
                return Ok(p);
            }
            Engine::Auto if compat.is_some() => {
                anyhow::bail!("Install UMU or choose a Proton build for this Steam prefix")
            }
            Engine::Auto => {
                anyhow::bail!("Install Wine for Windows utilities or UMU-Proton for games.")
            }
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
                let client = compat
                    .and_then(|(i, _)| s.libraries.get(i))
                    .or_else(|| game.and_then(|g| s.libraries.get(g.library)))
                    .or_else(|| s.libraries.iter().find(|lib| dir.starts_with(&lib.client)))
                    .or_else(|| s.libraries.first())
                    .context("Install Steam or use UMU to run standalone Proton builds")?;
                let mut p = Plan::new(dir.join("proton"));
                p.set("STEAM_COMPAT_CLIENT_INSTALL_PATH", client.client.clone());
                let data = if prefix.ends_with("pfx") {
                    prefix.parent().unwrap().to_owned()
                } else {
                    prefix.clone()
                };
                p.set("STEAM_COMPAT_DATA_PATH", data);
                if let Some(id) = id {
                    for name in ["SteamAppId", "SteamGameId", "STEAM_COMPAT_APP_ID"] {
                        p.set(name, id.to_string())
                    }
                }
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
                    id.map_or_else(|| "umu-default".to_owned(), |id| format!("umu-{id}"))
                };
                p.set("GAMEID", id);
                let store = match profile.store {
                    Store::Auto if compat.is_some() || game.is_some() => Some("steam"),
                    Store::Auto => None,
                    Store::Steam => Some("steam"),
                    Store::Gog => Some("gog"),
                    Store::Epic => Some("egs"),
                    Store::BattleNet => Some("battlenet"),
                    Store::Ubisoft => Some("ubisoft"),
                };
                if let Some(value) = store {
                    p.set("STORE", value)
                }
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
            if !profile.cwd.is_empty() {
                plan.cwd = resolve(&profile.cwd);
                ensure!(plan.cwd.is_dir(), "Working folder is unavailable");
            }
            if engine != Engine::Wine
                && let Some(game) = install
            {
                plan.set("STEAM_COMPAT_INSTALL_PATH", &game.directory);
            }
            // Wine may rewrite argv[0] to a DOS path, or truncate a long
            // name. Tasks uses this display hint only for the matching EXE.
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                plan.set("NEWFM_WINDOWS_PROGRAM", path);
            }
            // UMU treats WINEPREFIX as STEAM_COMPAT_DATA_PATH. Passing the
            // inner pfx/ makes UMU create pfx/pfx and new tracking files.
            if compat.is_some() && engine != Engine::Wine && self.umu.is_some() {
                plan.set("WINEPREFIX", prefix.parent().unwrap());
            } else {
                plan.set("WINEPREFIX", prefix);
            }
            if engine == Engine::Wine {
                let arch = match profile.arch {
                    WineArch::Auto => None,
                    WineArch::Win32 => Some("win32"),
                    WineArch::Win64 => Some("win64"),
                    WineArch::Wow64 => Some("wow64"),
                };
                if let Some(arch) = arch {
                    plan.set("WINEARCH", arch)
                }
                if profile.virtual_desktop {
                    let size = if profile.resolution.is_empty() {
                        "1280x800"
                    } else {
                        &profile.resolution
                    };
                    plan.arg("explorer").arg(format!("/desktop=NewFM,{size}"));
                }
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
        if engine == Engine::Steam {
            return Ok(plan);
        }
        match profile.gpu {
            Gpu::System => {}
            Gpu::Discrete => plan.set("DRI_PRIME", "1"),
            Gpu::Nvidia => {
                plan.set("__NV_PRIME_RENDER_OFFLOAD", "1");
                plan.set("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
                plan.set("__VK_LAYER_NV_optimus", "NVIDIA_only");
            }
        }
        if profile.english {
            plan.set("LC_ALL", "C.UTF-8")
        }
        if profile.mango {
            plan.set("MANGOHUD", "1")
        }
        if profile.no_nvapi {
            plan.set("PROTON_DISABLE_NVAPI", "1");
            plan.set("DXVK_ENABLE_NVAPI", "0");
        }
        if profile.wine_d3d {
            plan.set("PROTON_USE_WINED3D", "1");
        }
        if profile.wine_d3d || !profile.dlls.is_empty() {
            let current = activation::session_value("WINEDLLOVERRIDES").unwrap_or_default();
            plan.set(
                "WINEDLLOVERRIDES",
                overrides::for_profile(
                    current.to_str().context("Invalid WINEDLLOVERRIDES")?,
                    profile,
                ),
            )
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
fn verified_proton(path: &Path) -> bool {
    let program = path.join("proton");
    let trusted = |p: &Path| {
        fs::symlink_metadata(p).is_ok_and(|m| {
            (m.is_file() || m.is_dir())
                && (m.uid() == rustix::process::getuid().as_raw() || m.uid() == 0)
                && m.mode() & 0o022 == 0
        })
    };
    trusted(path)
        && trusted(&program)
        && doctor::executable(&program)
        && ["toolmanifest.vdf", "compatibilitytool.vdf"]
            .iter()
            .any(|name| fs::symlink_metadata(path.join(name)).is_ok_and(|m| m.is_file()))
}
fn version_key(name: &str) -> (bool, Vec<u32>, String) {
    let normalized = name.to_ascii_lowercase();
    let stable = !["experimental", "bleeding", "hotfix", "beta"]
        .iter()
        .any(|s| normalized.contains(s));
    let numbers = normalized
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse().ok())
        .collect();
    (stable, numbers, normalized)
}
fn resolve(path: &str) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| path.into(), |p| home().join(p))
}
fn installer(p: &Path) -> bool {
    p.extension().is_some_and(|s| s.eq_ignore_ascii_case("msi"))
}
impl Runtimes {
    pub fn prefix(&self, s: &Steam, path: &Path, profile: &Profile) -> PathBuf {
        let mut root = self.prefix_base(s, path, profile);
        let direct = matches!(profile.engine, Engine::Local(_))
            || profile.engine == Engine::Auto
                && matches!(self.auto(s, path, profile), Engine::Local(_));
        if direct && self.umu.is_none() && !root.ends_with("pfx") {
            root.push("pfx");
        }
        root
    }
    fn prefix_base(&self, s: &Steam, path: &Path, profile: &Profile) -> PathBuf {
        if !profile.prefix.is_empty() {
            let mut root = resolve(&profile.prefix);
            if !root.ends_with("pfx") && s.compat(&root).is_some() {
                root.push("pfx");
            }
            return root;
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
        if !profile.isolated
            && let Some(dir) = self.program.as_ref().and_then(|p| p.game_dir.as_ref())
        {
            let key = blake3::hash(dir.as_os_str().as_encoded_bytes()).to_hex();
            let name = crate::files::label(dir)
                .chars()
                .take(40)
                .collect::<String>();
            base.push(format!("{name}-{}", &key[..10]));
        } else if profile.isolated || path.starts_with(home().join("Games")) {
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
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registered_game_installer_and_standalone_runners() -> Result<()> {
        use crate::steam::Library;
        let directory = PathBuf::from("/steam/steamapps/common/Test");
        let mut s = Steam::default();
        s.libraries.push(Library {
            common: directory.parent().unwrap().into(),
            client: "/steam".into(),
            label: "Steam".into(),
            flatpak: false,
        });
        s.games.insert(
            directory.clone(),
            Game {
                name: "Test".into(),
                id: 42,
                library: 0,
                stats: Default::default(),
                directory: directory.clone(),
            },
        );
        let mut r = Runtimes {
            wine: Some("/bin/wine".into()),
            steam: Some("/bin/steam".into()),
            flatpak: Some("/bin/flatpak".into()),
            ..Default::default()
        };
        let game = directory.join("Game.exe");
        let p = Profile::default();
        let launch = r.launch(&s, &game, &p)?;
        assert_eq!(launch.program, Path::new("/bin/steam"));
        assert_eq!(launch.args, ["-applaunch", "42"]);
        assert!(!launch.env.contains_key("WINEPREFIX"));
        let setup = directory.join("Setup.exe");
        assert!(r.launch(&s, &setup, &p).is_err());
        r.umu = Some("/bin/umu-run".into());
        let plan = r.launch(&s, &setup, &p)?;
        assert_eq!(plan.program, Path::new("/bin/umu-run"));
        assert_eq!(plan.env["WINEPREFIX"], "/steam/steamapps/compatdata/42");
        assert_eq!(plan.env["GAMEID"], "umu-42");
        assert_eq!(plan.env["STORE"], "steam");
        r.umu = None;
        s.libraries[0].flatpak = true;
        assert_eq!(
            r.launch(&s, &game, &p)?.args,
            ["run", "com.valvesoftware.Steam", "-applaunch", "42"]
        );
        r.flatpak = None;
        r.proton.push("/other/steamapps/common/Proton 77".into());
        assert_eq!(r.auto(&s, &game, &p), Engine::Auto);
        let proton = PathBuf::from("/steam/steamapps/common/Proton 10");
        r.proton.push(proton.clone());
        assert_eq!(r.auto(&s, &game, &p), Engine::Local(proton.clone()));
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("data");
        let direct = r.launch(
            &s,
            &game,
            &Profile {
                engine: Engine::Local(proton),
                prefix: data.display().to_string(),
                ..Default::default()
            },
        )?;
        assert_eq!(direct.env["STEAM_COMPAT_DATA_PATH"], data.as_os_str());
        assert_eq!(direct.env["WINEPREFIX"], data.join("pfx").as_os_str());
        direct.prepare_prefix()?;
        assert!(data.is_dir() && !data.join("pfx").exists());
        Ok(())
    }
    #[test]
    fn per_game_prefix_and_advanced_controls() -> Result<()> {
        let r = Runtimes {
            wine: Some("/bin/wine".into()),
            umu: Some("/bin/umu-run".into()),
            program: Some(Program {
                game_dir: Some("/games/Star".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let s = Steam::default();
        let exe = Path::new("/games/Star/Star.exe");
        let mut p = Profile {
            engine: Engine::Ge,
            gpu: Gpu::Nvidia,
            store: Store::Epic,
            no_nvapi: true,
            fps: "80".into(),
            ..Default::default()
        };
        assert_eq!(
            r.prefix(&s, exe, &p),
            r.prefix(&s, Path::new("/games/Star/Binaries/Win64/Shipping.exe"), &p)
        );
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.env["PROTONPATH"], "GE-Proton");
        assert_eq!(plan.env["STORE"], "egs");
        assert_eq!(plan.env["__NV_PRIME_RENDER_OFFLOAD"], "1");
        assert_eq!(plan.env["DXVK_ENABLE_NVAPI"], "0");
        assert_eq!(plan.env["VKD3D_FRAME_RATE"], "80");
        p.engine = Engine::Wine;
        p.arch = WineArch::Win32;
        p.virtual_desktop = true;
        p.resolution = "1680x1050".into();
        let plan = r.launch(&s, exe, &p)?;
        assert_eq!(plan.env["WINEARCH"], "win32");
        assert_eq!(plan.args[1], "/desktop=NewFM,1680x1050");
        p.resolution = "1920x1080 /etc".into();
        assert!(validate(&p).is_err());
        p.resolution.clear();
        p.cwd = "relative".into();
        assert!(validate(&p).is_err());
        p.cwd.clear();
        p.args = "'unclosed".into();
        assert!(validate(&p).is_err());
        assert!(version_key("Proton 10.0-1") > version_key("Proton 9.0-9"));
        assert!(version_key("Proton 10.0-1") > version_key("Experimental 11"));
        Ok(())
    }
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
        assert_eq!(r.auto(&s, exe, &p), Engine::Umu);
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
