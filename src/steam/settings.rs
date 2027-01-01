//! Explicit, per-game Steam edits. An update carries only the fields the
//! user reviewed. Locate them again after Steam quits, so its final write
//! and any concurrent edits to unrelated fields survive.
use super::{Game, Steam, keyvalues as kv, roots};
use crate::{
    files::{home, label},
    prefetch::Metadata,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Account {
    pub id: u32,
    pub display: String,
    pub args: String,
}
#[derive(Clone, Debug)]
pub struct Options {
    pub client: PathBuf,
    pub game: u32,
    pub title: String,
    pub accounts: Vec<Account>,
    pub runner: Option<String>,
    // display label and Steam's internal compatibility tool name
    pub choices: Vec<(String, String)>,
    pub active: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Edit {
    client: PathBuf,
    game: u32,
    args: Option<(u32, String, String)>,
    tool: Option<(Option<String>, Option<String>)>,
}
fn argument_path<'a>(id: &'a str) -> [&'a str; 7] {
    [
        "UserLocalConfigStore",
        "Software",
        "Valve",
        "Steam",
        "apps",
        id,
        "LaunchOptions",
    ]
}
fn tool_path<'a>(id: &'a str) -> [&'a str; 7] {
    [
        "InstallConfigStore",
        "Software",
        "Valve",
        "Steam",
        "CompatToolMapping",
        id,
        "name",
    ]
}
fn account_path(client: &Path, id: u32) -> PathBuf {
    client
        .join("userdata")
        .join(id.to_string())
        .join("config/localconfig.vdf")
}
fn client_path(client: &Path) -> PathBuf {
    client.join("config/config.vdf")
}
fn valid_tool(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 180
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || " -._()+".contains(c))
}
pub fn tool_id(root: &Path) -> Option<String> {
    let vdf = super::file(&root.join("compatibilitytool.vdf"), 512 << 10, None)?;
    let key = kv::first_child(&vdf, &["compatibilitytools", "compat_tools"]).ok()?;
    valid_tool(&key).then_some(key)
}
fn native_id(title: &str) -> Option<String> {
    let version = title.strip_prefix("Proton ")?;
    Some(match version {
        "Experimental" => "proton_experimental".into(),
        "Hotfix" => "proton_hotfix".into(),
        _ => {
            let (major, minor) = version.split_once('.')?;
            let major = major.parse::<u32>().ok()?;
            let minor = minor.split_whitespace().next()?.parse::<u32>().ok()?;
            if major >= 7 && minor == 0 {
                format!("proton_{major}")
            } else if major <= 6 {
                format!("proton_{major}{minor}")
            } else {
                return None;
            }
        }
    })
}
fn read(path: &Path, policy: &Metadata) -> Result<Vec<u8>> {
    let file = policy
        .file(path)
        .context("Steam settings must be in a local, non-linked file")?;
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == rustix::process::geteuid().as_raw()
            && m.nlink() == 1
            && m.len() <= 64 << 20,
        "Unexpected Steam settings file"
    );
    let mut b = Vec::with_capacity(m.len() as usize);
    file.take((64 << 20) + 1).read_to_end(&mut b)?;
    ensure!(
        b.len() == m.len() as usize,
        "Steam is changing its settings. Try again."
    );
    Ok(b)
}
fn active_pid() -> Option<rustix::process::Pid> {
    #[cfg(feature = "ui-test")]
    if let Some(marker) = std::env::var_os("NEWFM_TEST_STEAM_PID") {
        let pid = fs::read_to_string(marker)
            .ok()?
            .trim()
            .parse::<i32>()
            .ok()?;
        return (pid > 1 && Path::new("/proc").join(pid.to_string()).exists())
            .then(|| rustix::process::Pid::from_raw(pid))
            .flatten();
    }
    let owner = rustix::process::geteuid().as_raw();
    fs::read_dir("/proc").ok()?.flatten().find_map(|p| {
        let pid = rustix::process::Pid::from_raw(
            p.file_name()
                .to_str()?
                .parse::<u32>()
                .ok()?
                .try_into()
                .ok()?,
        )?;
        if p.metadata().ok()?.uid() != owner {
            return None;
        }
        let name = fs::read(p.path().join("comm")).ok()?;
        (name == b"steam\n"
            && fs::read_link(p.path().join("exe")).is_ok_and(|e| e.ends_with("steam")))
        .then_some(pid)
    })
}
fn check_client(path: &Path, policy: &Metadata) -> Result<()> {
    ensure!(
        roots(&home(), policy).iter().any(|(root, _)| root == path),
        "This Steam installation is no longer available"
    );
    Ok(())
}
pub fn check_unused(client: &Path, tool: &str) -> Result<()> {
    let policy = Metadata::snapshot();
    check_client(client, &policy)?;
    ensure!(
        active_pid().is_none(),
        "Close Steam before moving this build to Trash"
    );
    let path = client_path(client);
    if path.try_exists()? {
        let data = read(&path, &policy)?;
        let name = format!("\"{tool}\"");
        ensure!(
            !data
                .windows(name.len())
                .any(|s| s.eq_ignore_ascii_case(name.as_bytes())),
            "Choose another Proton build for the Steam games using this version first"
        );
    }
    Ok(())
}
impl Options {
    pub fn load(steam: &Steam, game: &Game, protons: &[PathBuf]) -> Result<Self> {
        let client = &steam
            .libraries
            .get(game.library)
            .context("Steam library unavailable")?
            .client;
        let policy = Metadata::snapshot();
        check_client(client, &policy)?;
        let id = game.id.to_string();
        let mut accounts = vec![];
        let names = super::file(
            &client.join("config/loginusers.vdf"),
            1 << 20,
            Some(&policy),
        );
        let users = client.join("userdata");
        if policy.directory(&users) {
            for u in fs::read_dir(users)?.take(256).flatten() {
                let Some(uid) = u
                    .file_name()
                    .to_str()
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|&v| v > 0)
                else {
                    continue;
                };
                let path = account_path(client, uid);
                let Ok(data) = read(&path, &policy) else {
                    continue;
                };
                let Ok(args) = kv::get(&data, &argument_path(&id)) else {
                    continue;
                };
                let steam_id = (76561197960265728u64 + uid as u64).to_string();
                let get = |key: &str| {
                    kv::get(names.as_deref()?, &["users", &steam_id, key])
                        .ok()
                        .flatten()
                };
                let display = get("PersonaName")
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 160 && !s.chars().any(char::is_control)
                    })
                    .map_or_else(
                        || format!("Steam ID {uid}"),
                        |name| format!("{name}    {uid}"),
                    );
                accounts.push((
                    (
                        get("MostRecent").as_deref() == Some("1"),
                        fs::metadata(&path)?.modified().ok(),
                    ),
                    Account {
                        id: uid,
                        display,
                        args: args.unwrap_or_default(),
                    },
                ));
                if accounts.len() >= 24 {
                    break;
                }
            }
        }
        accounts.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        let path = client_path(client);
        let runner = if path.try_exists()? {
            kv::get(&read(&path, &policy)?, &tool_path(&id))?
        } else {
            None
        };
        let mut choices = vec![];
        for p in protons {
            let title = label(p);
            let name = if p
                .parent()
                .is_some_and(|d| d == client.join("compatibilitytools.d"))
            {
                tool_id(p)
            } else if steam
                .libraries
                .iter()
                .any(|lib| &lib.client == client && p.parent() == Some(&lib.common))
            {
                tool_id(p).or_else(|| native_id(&title))
            } else {
                None
            };
            if let Some(key) = name
                && !choices.iter().any(|(_, k)| *k == key)
            {
                choices.push((title, key))
            }
        }
        Ok(Self {
            client: client.clone(),
            game: game.id,
            title: game.name.clone(),
            accounts: accounts.into_iter().map(|(_, a)| a).collect(),
            runner,
            choices,
            active: active_pid().is_some(),
        })
    }
    pub fn edit(
        &self,
        account: usize,
        text: String,
        runner: Option<String>,
    ) -> Result<Option<Edit>> {
        let mut edit = Edit {
            client: self.client.clone(),
            game: self.game,
            args: None,
            tool: None,
        };
        if let Some(a) = self.accounts.get(account) {
            if a.args != text {
                ensure!(
                    text.len() <= 16384 && !text.chars().any(char::is_control),
                    "Use one line of launch options"
                );
                edit.args = Some((a.id, a.args.clone(), text));
            }
        } else {
            ensure!(text.is_empty(), "Choose a Steam account")
        }
        if runner != self.runner {
            ensure!(
                runner
                    .as_ref()
                    .is_none_or(|k| self.choices.iter().any(|(_, id)| k == id)),
                "Select an installed Proton build"
            );
            edit.tool = Some((self.runner.clone(), runner));
        }
        Ok((edit.args.is_some() || edit.tool.is_some()).then_some(edit))
    }
}
struct Change {
    path: PathBuf,
    old: Vec<u8>,
    new: Vec<u8>,
}
fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().context("Missing settings folder")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
impl Change {
    fn prepare(&self, policy: &Metadata) -> Result<()> {
        ensure!(
            self.old == read(&self.path, policy)?,
            "Steam settings changed. Reopen the game and try again."
        );
        let backup = self.path.with_extension("vdf.newfm-backup");
        if let Ok(m) = fs::symlink_metadata(&backup) {
            ensure!(
                m.is_file()
                    && m.uid() == rustix::process::geteuid().as_raw()
                    && m.nlink() == 1
                    && m.mode() & 0o077 == 0,
                "Check the existing Steam settings backup"
            );
        }
        atomic(&backup, &self.old)
    }
    fn finish(&self, policy: &Metadata) -> Result<()> {
        ensure!(
            self.old == read(&self.path, policy)?,
            "Steam settings changed before saving"
        );
        atomic(&self.path, &self.new)
    }
}
impl Edit {
    fn plan(&self, policy: &Metadata) -> Result<Vec<Change>> {
        ensure!(self.game != 0);
        let mut writes = vec![];
        let id = self.game.to_string();
        if let Some((account, old, text)) = &self.args {
            ensure!(*account != 0);
            let path = account_path(&self.client, *account);
            let data = read(&path, policy)?;
            let key = argument_path(&id);
            let current = kv::get(&data, &key)?.unwrap_or_default();
            if current != *text {
                ensure!(
                    current == *old,
                    "Steam launch options changed. Review the new options first."
                );
                let mut new = data.clone();
                kv::edit(&mut new, &key, (!text.is_empty()).then_some(text.as_str()))?;
                writes.push(Change {
                    path,
                    old: data,
                    new,
                });
            }
        }
        if let Some((old, next)) = &self.tool {
            let path = client_path(&self.client);
            let data = read(&path, policy)?;
            let mut key = tool_path(&id);
            let current = kv::get(&data, &key)?;
            if current != *next {
                ensure!(
                    current == *old,
                    "The Steam compatibility tool changed. Review it first."
                );
                let mut new = data.clone();
                if let Some(tool) = next {
                    ensure!(valid_tool(tool), "Invalid compatibility tool");
                    kv::edit(&mut new, &key, Some(tool))?;
                    for (field, val) in [("config", ""), ("priority", "250")] {
                        key[6] = field;
                        if kv::get(&new, &key)?.is_none() {
                            kv::edit(&mut new, &key, Some(val))?
                        }
                    }
                } else {
                    kv::edit(&mut new, &key[..6], None)?
                }
                writes.push(Change {
                    path,
                    old: data,
                    new,
                });
            }
        }
        Ok(writes)
    }
    pub fn wait(&self, mut waiting: impl FnMut() -> Result<()>) -> Result<()> {
        use rustix::process::{PidfdFlags, pidfd_open};
        use std::time::{Duration, Instant};
        check_client(&self.client, &Metadata::snapshot())?;
        while let Some(pid) = active_pid() {
            waiting()?;
            if let Ok(fd) = pidfd_open(pid, PidfdFlags::empty()) {
                loop {
                    match crate::helper::ready(&fd, Instant::now() + Duration::from_secs(1)) {
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => waiting()?,
                        _ => break,
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(350));
        }
        Ok(())
    }
    pub fn apply(&self) -> Result<()> {
        let policy = Metadata::snapshot();
        check_client(&self.client, &policy)?;
        ensure!(
            active_pid().is_none(),
            "Steam restarted. Review the options again."
        );
        self.commit(&policy)
    }
    fn commit(&self, policy: &Metadata) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = self.client.join("config");
        ensure!(
            policy.directory(&dir),
            "Steam configuration folder unavailable"
        );
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(".newfm-options.lock"))?;
        lock.lock()?;
        let writes = self.plan(policy)?;
        for w in &writes {
            w.prepare(policy)?
        }
        for (i, w) in writes.iter().enumerate() {
            if let Err(e) = w.finish(policy) {
                for prior in &writes[..i] {
                    if read(&prior.path, policy).is_ok_and(|d| d == prior.new) {
                        atomic(&prior.path, &prior.old)?
                    }
                }
                return Err(e);
            }
        }
        lock.unlock()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GLOBAL: &[u8] =
        br#""InstallConfigStore" { "software" { "Valve" { "Steam" { "Other" "keep" } } } }"#;
    const USER:&[u8]=br#""UserLocalConfigStore" { "software" { "Valve" { "Steam" { "apps" { "1" { "LaunchOptions" "different" } } } } } }"#;
    fn fixture(dir: &Path) -> Result<Options> {
        let client = dir.to_owned();
        for (path, data) in [
            (client_path(dir), GLOBAL),
            (account_path(dir, 11), USER),
            (account_path(dir, 22), USER),
        ] {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, data)?;
        }
        Ok(Options {
            client,
            game: 42,
            title: "Moon".into(),
            accounts: vec![
                Account {
                    id: 11,
                    display: "One".into(),
                    args: String::new(),
                },
                Account {
                    id: 22,
                    display: "Two".into(),
                    args: String::new(),
                },
            ],
            runner: None,
            choices: vec![("GE".into(), "GE-Proton11".into())],
            active: false,
        })
    }
    #[test]
    fn only_the_reviewed_account_and_game_change() -> Result<()> {
        let dir = tempfile::tempdir_in("/dev/shm")?;
        let mut options = fixture(dir.path())?;
        let policy = Metadata::snapshot();
        let command = r#"WINEDLLOVERRIDES="dinput8=n,b" %command% --test "two words""#;
        let runner = Some("GE-Proton11".into());
        let edit = options.edit(1, command.into(), runner.clone())?.unwrap();
        let path = account_path(dir.path(), 22);
        let global = client_path(dir.path());
        // An unrelated change during Steam shutdown must be retained.
        let mut bytes = USER.to_vec();
        kv::edit(&mut bytes, &argument_path("43"), Some("--keep"))?;
        fs::write(&path, &bytes)?;
        edit.commit(&policy)?;
        edit.commit(&policy)?;
        let changed = read(&path, &policy)?;
        assert_eq!(read(&account_path(dir.path(), 11), &policy)?, USER);
        assert_eq!(
            kv::get(&changed, &argument_path("42"))?.as_deref(),
            Some(command)
        );
        assert_eq!(
            kv::get(&changed, &argument_path("43"))?.as_deref(),
            Some("--keep")
        );
        assert_eq!(
            kv::get(&changed, &argument_path("1"))?.as_deref(),
            Some("different")
        );
        assert_eq!(kv::get(&read(&global, &policy)?, &tool_path("42"))?, runner);
        let backup = path.with_extension("vdf.newfm-backup");
        assert_eq!(read(&backup, &policy)?, bytes);
        assert_eq!(fs::metadata(&backup)?.mode() & 0o077, 0);
        options.runner = runner;
        options.accounts[1].args = command.into();
        options
            .edit(1, String::new(), None)?
            .unwrap()
            .commit(&policy)?;
        assert_eq!(kv::get(&read(&global, &policy)?, &tool_path("42"))?, None);
        assert_eq!(kv::get(&read(&path, &policy)?, &argument_path("42"))?, None);
        Ok(())
    }
    #[test]
    fn stale_edits_and_linked_backups_do_not_write_either_file() -> Result<()> {
        let dir = tempfile::tempdir_in("/dev/shm")?;
        let options = fixture(dir.path())?;
        let policy = Metadata::snapshot();
        let edit = options
            .edit(1, "-one".into(), Some("GE-Proton11".into()))?
            .unwrap();
        let path = account_path(dir.path(), 22);
        let global = client_path(dir.path());
        let mut changed = GLOBAL.to_vec();
        kv::edit(&mut changed, &tool_path("42"), Some("other"))?;
        fs::write(&global, &changed)?;
        assert!(edit.commit(&policy).is_err());
        assert_eq!(read(&global, &policy)?, changed);
        assert_eq!(read(&path, &policy)?, USER);
        fs::write(&global, GLOBAL)?;
        std::os::unix::fs::symlink(&path, global.with_extension("vdf.newfm-backup"))?;
        assert!(edit.commit(&policy).is_err());
        assert_eq!(read(&path, &policy)?, USER);
        assert_eq!(read(&global, &policy)?, GLOBAL);
        Ok(())
    }
}
