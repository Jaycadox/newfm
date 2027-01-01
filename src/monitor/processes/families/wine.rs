//! Wine children do not necessarily descend from wineserver. The prefix is
//! the connection, including for helpers whose comm has no ".exe" suffix.
//! Only inspect user-owned Wine loaders. Keep no command lines or environment
//! snapshots in the process table, never walk a prefix looking for executables.
use super::*;
use crate::steam::Steam;
use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Component, sync::OnceLock};

#[derive(Debug)]
pub(in crate::monitor::processes) struct Wine {
    pub(super) prefix: Arc<Path>,
    server: bool,
    program: Option<PathBuf>,
    id: Option<u32>,
    proton: bool,
    launch: bool,
    // Remember misses too. Never re-open a manifest on each one-second tick.
    game: OnceLock<Option<(String, PathBuf, u32)>>,
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.as_os_str().len() <= 4096
        && path != Path::new("/")
        && !path.components().any(|c| c == Component::ParentDir)
        && !path
            .as_os_str()
            .as_bytes()
            .iter()
            .any(|c| c.is_ascii_control())
}
fn exe(path: &Path) -> bool {
    absolute(path)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}
fn program(raw: &[u8], prefix: &Path) -> Option<PathBuf> {
    let value = raw
        .strip_prefix(b"\"")
        .and_then(|s| s.strip_suffix(b"\""))
        .unwrap_or(raw);
    let path = if let [drive, b':', b'\\' | b'/', tail @ ..] = value {
        let tail = tail
            .iter()
            .map(|c| if *c == b'\\' { b'/' } else { *c })
            .collect::<Vec<_>>();
        let tail = Path::new(OsStr::from_bytes(&tail));
        if tail.is_absolute() {
            return None;
        }
        match drive.to_ascii_uppercase() {
            b'C' => prefix.join("drive_c").join(tail),
            b'Z' => Path::new("/").join(tail),
            _ => return None,
        }
    } else {
        PathBuf::from(OsStr::from_bytes(value))
    };
    exe(&path).then_some(path)
}

#[derive(Default)]
struct Hints {
    prefix: Option<PathBuf>,
    compat: Option<PathBuf>,
    newfm: Option<PathBuf>,
    steam: Option<u32>,
}
impl Hints {
    fn read(data: &[u8]) -> Self {
        let mut hints = Hints::default();
        for field in data.split(|b| *b == 0) {
            let Some(split) = field.iter().position(|b| *b == b'=') else {
                continue;
            };
            let (key, val) = (&field[..split], &field[split + 1..]);
            match key {
                b"WINEPREFIX" | b"STEAM_COMPAT_DATA_PATH" | b"NEWFM_WINDOWS_PROGRAM" => {
                    let path = Path::new(OsStr::from_bytes(val));
                    if !absolute(path) {
                        continue;
                    }
                    match key {
                        b"WINEPREFIX" => hints.prefix = Some(path.to_owned()),
                        b"STEAM_COMPAT_DATA_PATH" => hints.compat = Some(path.to_owned()),
                        _ if exe(path) => hints.newfm = Some(path.to_owned()),
                        _ => {}
                    }
                }
                b"SteamAppId" | b"STEAM_COMPAT_APP_ID" | b"SteamGameId" | b"GAMEID" => {
                    let val = if key == b"GAMEID" {
                        let Some(id) = val.strip_prefix(b"umu-") else {
                            continue;
                        };
                        id
                    } else {
                        val
                    };
                    let id = std::str::from_utf8(val)
                        .ok()
                        .and_then(|s| s.parse::<u32>().ok())
                        .filter(|id| *id != 0);
                    if hints.steam.is_none() || key == b"SteamAppId" && id.is_some() {
                        hints.steam = id
                    }
                }
                _ => {}
            }
        }
        hints
    }
    fn process(self, name: &str, server: bool, args: &[u8]) -> Wine {
        let compat = self.compat.map(|path| {
            if path.ends_with("pfx") {
                path
            } else {
                path.join("pfx")
            }
        });
        let prefix = match (self.prefix, compat.as_ref()) {
            (Some(p), Some(inner)) if inner.parent() == Some(p.as_path()) => inner.clone(),
            (Some(p), _) => p,
            (None, Some(path)) => path.clone(),
            (None, None) => crate::files::home().join(".wine"),
        };
        let proton = compat.is_some()
            || prefix
                .ancestors()
                .any(|path| path.ends_with("steamapps/compatdata"));
        let mut launch = false;
        let mut path = None;
        if !server {
            let from_args = args
                .split(|b| *b == 0)
                .take(2)
                .find_map(|arg| program(arg, &prefix));
            // A launch hint is inherited by all the Wine services. Only apply
            // it to the program itself, never turn svchost into the game.
            if let Some(requested) = self.newfm
                && (from_args.as_ref() == Some(&requested) || same_name(name, &requested))
            {
                path = Some(requested);
                launch = true;
            } else {
                path = from_args;
            }
        }
        Wine {
            prefix: prefix.into(),
            server,
            program: path,
            id: self.steam,
            proton,
            launch,
            game: OnceLock::new(),
        }
    }
}
fn same_name(comm: &str, path: &Path) -> bool {
    let Some(file) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    file.eq_ignore_ascii_case(comm)
        || (comm.len() == 15 && file.get(..15).is_some_and(|s| s.eq_ignore_ascii_case(comm)))
}

pub(super) fn probe(p: &Process, bin: &str) -> Option<Wine> {
    let server = match bin.trim_end_matches(" (deleted)") {
        "wineserver" | "wineserver64" | "wineserver32" | "wineserver-stable"
        | "wineserver-staging" => true,
        "wine" | "wine64" | "wine32" | "wine-preloader" | "wine64-preloader"
        | "wine32-preloader" | "wine-staging" | "wine64-staging" => false,
        _ => return None,
    };
    let base = PathBuf::from(format!("/proc/{}", p.id.pid));
    let hints = {
        let mut data = Vec::new();
        fs::File::open(base.join("environ"))
            .ok()?
            .take(128 << 10)
            .read_to_end(&mut data)
            .ok()?;
        // A partial record might omit the prefix and combine unrelated apps.
        if data.len() == 128 << 10 {
            return None;
        }
        Hints::read(&data)
    };
    let mut args = [0; 4096];
    let n = if server {
        0
    } else {
        fs::File::open(base.join("cmdline"))
            .ok()
            .and_then(|mut f| f.read(&mut args).ok())
            .unwrap_or(0)
    };
    Some(hints.process(&p.name, server, &args[..n]))
}

fn rank(p: &Process, w: &Wine) -> (u8, u64, u64) {
    let filename = w
        .program
        .as_deref()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .unwrap_or(&p.name)
        .to_ascii_lowercase();
    let role = if w.server
        || matches!(
            filename.as_str(),
            "services.exe"
                | "svchost.exe"
                | "winedevice.exe"
                | "plugplay.exe"
                | "rpcss.exe"
                | "wineboot.exe"
                | "winemenubuilder.exe"
                | "winemenubuilder"
                | "explorer.exe"
                | "rundll32.exe"
                | "conhost.exe"
                | "dllhost.exe"
                | "system32"
                | "start.exe"
                | "taskhost.exe"
                | "winedbg.exe"
                | "wineserver"
                | "winebus.exe"
                | "winebrowser.exe"
                | "winecfg.exe.so"
                | "wineconsole.exe"
                | "cmd.exe"
                | "wine-preloader"
                | "wine64-preloader"
                | "wine"
                | "wine64"
                | "steam.exe"
                | "steamservice.exe"
                | "steamwebhelper.exe"
                | "steamwebhelper."
                | "steamclient.exe"
                | "gameoverlayui.exe"
                | "microsoftedgeupdate.exe"
                | "googleupdate.exe"
                | "microsoftedgeup"
                | "msedgewebview2.exe"
                | "wermgr.exe"
                | "werfault.exe"
                | "taskhostw.exe"
                | "fontdrvhost.exe"
                | "backgroundtaskhost.exe"
                | "searchindexer.exe"
        ) {
        0
    } else if filename.contains("crash")
        || filename.contains("launcher")
        || filename.contains("updater")
        || filename.contains("helper")
        || filename.starts_with("easyanticheat")
        || filename == "setup.exe"
    {
        1
    } else if w.launch {
        4
    } else if w.program.is_some() {
        3
    } else {
        2
    };
    // Prefer the actual game over an upstream launcher. Coarse memory bands
    // avoid flipping the title between similar-sized sibling processes.
    (
        role,
        p.mem.checked_ilog2().unwrap_or(0) as u64,
        u64::MAX - p.id.start,
    )
}

impl Wine {
    fn resolve(&self, steam: &Steam) -> Option<&(String, PathBuf, u32)> {
        if steam.libraries.is_empty() {
            return None;
        }
        self.game
            .get_or_init(|| {
                let direct = self.program.as_ref().and_then(|p| steam.game(p));
                let compat = steam.compat(&self.prefix);
                let id = compat
                    .map(|(_, id)| id)
                    .or(self.id)
                    .or_else(|| direct.map(|g| g.id))?;
                let from_cache = direct.filter(|g| g.id == id).or_else(|| {
                    steam
                        .games
                        .values()
                        .find(|g| g.id == id && compat.is_none_or(|(i, _)| g.library == i))
                });
                let library = compat
                    .map(|(i, _)| i)
                    .or_else(|| from_cache.map(|g| g.library))
                    .or_else(|| {
                        let path = self.program.as_ref()?;
                        steam
                            .libraries
                            .iter()
                            .position(|l| path.starts_with(&l.common))
                    })
                    .or_else(|| (steam.libraries.len() == 1).then_some(0))?;
                let client = steam.libraries.get(library)?.client.clone();
                // On a cold inventory, only read this particular app’s manifest.
                let name = from_cache
                    .map(|g| g.name.clone())
                    .or_else(|| steam.installed_game(library, id).map(|g| g.name))?;
                Some((name, client, id))
            })
            .as_ref()
    }
}
fn leaf(path: &Path) -> &str {
    let base = if path.ends_with("pfx") {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    base.file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("Windows")
}
fn describe(tasks: &HashMap<u32, Process>, ids: &[Identity], steam: &Steam) -> Family {
    let get = |id: &Identity| {
        let p = &tasks[&id.pid];
        let Some(Source::Wine(w)) = p.source.as_deref() else {
            unreachable!()
        };
        (p, w)
    };
    let anchor = *ids
        .iter()
        .min_by_key(|id| (!get(id).1.server, id.start, id.pid))
        .unwrap();
    let lead = *ids
        .iter()
        .max_by_key(|id| {
            let (p, w) = get(id);
            (rank(p, w), std::cmp::Reverse(id.pid))
        })
        .unwrap();
    let (p, main) = get(&lead);
    let program = rank(p, main).0 > 0;
    let game = program.then(|| main.resolve(steam)).flatten();
    let title = if let Some((name, _, _)) = game {
        name.clone()
    } else if program {
        main.program
            .as_deref()
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .unwrap_or(&p.name)
            .to_string()
    } else if main.proton {
        "Proton".into()
    } else {
        "Wine".into()
    };
    let exe = if program { main.program.clone() } else { None };
    let artwork = game.map(|(_, client, id)| (client.clone(), *id));
    let prefix = main.prefix.clone();
    let title = if !program {
        format!("{title} · {}", leaf(&prefix))
    } else {
        title
    };
    Family {
        title: title.into(),
        anchor,
        primary: if program { lead } else { anchor },
        icon: Some(Icon::windows(artwork, exe.clone())),
        windows: Some(Windows {
            prefix,
            program: exe,
            proton: main.proton,
        }),
    }
}

pub(super) fn assign(
    tasks: &mut HashMap<u32, Process>,
    prefixes: HashMap<(u32, Arc<Path>), Vec<Identity>>,
    steam: &Steam,
) {
    let mut groups = prefixes
        .into_values()
        .map(|ids| (describe(tasks, &ids, steam), ids))
        .collect::<Vec<_>>();
    // A user can be playing the same game with two compatibility prefixes.
    // Only add disambiguation when needed, show the full path on hover.
    let mut count = HashMap::new();
    for (f, _) in &groups {
        *count.entry(f.title.clone()).or_insert(0usize) += 1;
    }
    for (f, _) in &mut groups {
        if count[&f.title] > 1
            && let Some(info) = &f.windows
        {
            let name = leaf(&info.prefix);
            if !f.title.ends_with(name) {
                f.title = format!("{} · {name}", f.title).into();
            }
        }
    }
    count.clear();
    for (f, _) in &groups {
        *count.entry(f.title.clone()).or_insert(0usize) += 1;
    }
    for (mut f, members) in groups {
        if count[&f.title] > 1 {
            f.title = format!("{} · PID {}", f.title, f.anchor.pid).into();
        }
        let shared = Arc::new(f);
        for id in members {
            tasks.get_mut(&id.pid).unwrap().family = Some(shared.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_umu_proton_and_wine_without_guessing_arbitrary_drive_paths() {
        let prefix = Path::new("/games/steamapps/compatdata/501/pfx");
        for environment in [
            "STEAM_COMPAT_DATA_PATH=/games/steamapps/compatdata/501\0SteamAppId=501\0",
            "WINEPREFIX=/games/steamapps/compatdata/501/pfx\0GAMEID=umu-501\0",
            "WINEPREFIX=/games/steamapps/compatdata/501\0STEAM_COMPAT_DATA_PATH=/games/steamapps/compatdata/501\0STEAM_COMPAT_APP_ID=501\0",
        ] {
            let wine = Hints::read(environment.as_bytes()).process(
                "Game.exe",
                false,
                b"C:\\Program Files\\Game.exe\0",
            );
            assert_eq!(wine.id, Some(501));
            assert!(wine.proton);
            assert_eq!(&*wine.prefix, prefix);
            assert_eq!(
                wine.program.unwrap(),
                prefix.join("drive_c/Program Files/Game.exe")
            );
        }
        assert_eq!(
            program(br"Z:\games\Game.exe", prefix),
            Some("/games/Game.exe".into())
        );
        for arg in [
            "x.exe",
            r"D:\Game.exe",
            r"C:\..\Game.exe",
            "/dev/null",
            "/x/../game.exe",
            "https://example.org/game.exe",
        ] {
            assert!(program(arg.as_bytes(), prefix).is_none(), "{arg}");
        }
        let inherited = b"WINEPREFIX=/home/a/.wine\0NEWFM_WINDOWS_PROGRAM=/games/game.exe\0";
        let helper =
            Hints::read(inherited).process("svchost.exe", false, b"C:\\Windows\\svchost.exe\0");
        assert!(!helper.launch);
        assert!(helper.program.unwrap().ends_with("svchost.exe"));
        assert!(
            Hints::read(inherited)
                .process("game.exe", false, b"game.exe\0")
                .launch
        );
    }
    #[test]
    fn same_game_on_two_prefixes_uses_distinct_stable_servers_and_clears_stale_artwork() {
        let mut s = Snapshot::default();
        for (base, prefix) in [(10, "First"), (20, "Second")] {
            for (off, name) in [
                (0, "launcher.exe"),
                (1, "wineserver"),
                (2, "svchost.exe"),
                (3, "game.exe"),
            ] {
                let pid = base + off;
                let hints = Hints {
                    prefix: Some(PathBuf::from(format!("/tmp/{prefix}"))),
                    ..Default::default()
                };
                let info = hints.process(name, off == 1, format!("C:\\games\\{name}").as_bytes());
                s.processes.insert(
                    pid,
                    Process {
                        name: name.into(),
                        id: Identity {
                            pid,
                            start: pid.into(),
                        },
                        uid: 1000,
                        mem: if off == 2 { 4 << 30 } else { 32768 },
                        source: Some(Arc::new(Source::Wine(info))),
                        ..Default::default()
                    },
                );
            }
        }
        let steam = Steam::default();
        let mut b = Branches::default();
        let list = |s: &Snapshot, b: &Branches, q: &str| {
            arrange(
                s,
                q,
                Grouping::Apps,
                ProcessOrder::Pid,
                false,
                b,
                Categories::default(),
            )
        };
        super::super::assign(&mut s.processes, &s.applications, &steam);
        let folded = list(&s, &b, "wine");
        assert_eq!(folded.len(), 2);
        assert_eq!((folded[0].pid, folded[1].pid), (11, 21));
        assert_eq!(folded[1].label(&s.processes[&21]), "game.exe · Second");
        assert_eq!(folded[0].label(&s.processes[&11]), "game.exe · First");
        b.toggle(&folded[0], &s);
        assert_eq!(
            list(&s, &b, "first")
                .iter()
                .map(|r| r.pid)
                .collect::<Vec<_>>(),
            [11, 10, 11, 12, 13]
        );
        s.processes.remove(&13);
        s.processes.remove(&10);
        super::super::assign(&mut s.processes, &s.applications, &steam);
        let changed = list(&s, &b, "");
        assert_eq!(changed[0].label(&s.processes[&11]), "Wine · First");
        assert!(s.processes[&12].windows().unwrap().program.is_none());
        assert_eq!(changed[1].indent, 1);
    }
}
