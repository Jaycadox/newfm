//! Per-user application menu entries. Their presence is the setting, so
//! removing a shortcut outside NewFM is respected. Keep launchers independent
//! of the service and use the installer's rollback-capable file transaction.
use super::{
    install::regular,
    transaction::{Stamp, Transaction, stamp},
    *,
};
use crate::activation::Tool;

impl Tool {
    pub fn app_id(self) -> String {
        format!("newfm-{}", self.flag().trim_start_matches('-'))
    }
    pub fn app_name(self) -> &'static str {
        match self {
            Self::Search => "System Search",
            Self::Usage => "Disk Usage",
            Self::Windows => "Proton & Wine",
            Self::Tasks => "Task Manager",
            Self::Services => "Service Manager",
            Self::Software => "Packages",
            _ => self.title(),
        }
    }
    fn icon_data(self) -> String {
        // Use the tool's actual vector glyph on a rounded NewFM tile. No
        // dependency on the desktop's icon theme, fonts or temporary mounts.
        let (color, svg) = match self {
            Self::Search => ("#2463cf", include_str!("../../assets/mdi/magnify.svg")),
            Self::Usage => ("#0b8275", include_str!("../../assets/mdi/harddisk.svg")),
            Self::Windows => ("#713eac", include_str!("../../assets/mdi/application.svg")),
            Self::Tasks => ("#0878ad", include_str!("../../assets/mdi/pulse.svg")),
            Self::Services => ("#48546d", include_str!("../../assets/mdi/server.svg")),
            Self::Software => ("#ce5310", include_str!("../../assets/mdi/layers.svg")),
            _ => unreachable!(),
        };
        let glyph = svg
            .split_once('>')
            .unwrap()
            .1
            .split_once("</svg>")
            .unwrap()
            .0;
        let body = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="{color}"/><g transform="translate(8 8) scale(2)" fill="#fff">{glyph}</g></svg>"##
        );
        format!(
            "{body}\n<!-- {} {} -->\n",
            self.app_id(),
            blake3::hash(body.as_bytes())
        )
    }
    fn desktop(self, exe: &Path) -> Result<String> {
        ensure!(
            self.application(),
            "That action needs a selected file or disk"
        );
        let cmd = crate::service::quote(exe, true)?;
        let id = self.app_id();
        let name = self.app_name();
        let flag = self.flag();
        let body = format!(
            "[Desktop Entry]\nType=Application\nName={name} (NewFM)\nExec={cmd} --standalone {flag}\nIcon={id}\nStartupWMClass={id}\nStartupNotify=true\nTerminal=false\nCategories=System;\nX-NewFM-Tool={id}\n"
        );
        Ok(format!(
            "{body}X-NewFM-Content={}\n",
            blake3::hash(body.as_bytes())
        ))
    }
}

struct Paths {
    desktop: PathBuf,
    svg: PathBuf,
    tool: Tool,
}
impl Paths {
    fn at(data: &Path, tool: Tool) -> Self {
        let id = tool.app_id();
        Self {
            desktop: data.join(format!("applications/{id}.desktop")),
            svg: data.join(format!("icons/hicolor/scalable/apps/{id}.svg")),
            tool,
        }
    }
    fn read(&self, icon: bool) -> Result<Option<(Stamp, String)>> {
        let path = if icon { &self.svg } else { &self.desktop };
        let Some(before) = stamp(path)? else {
            return Ok(None);
        };
        let mut text = String::new();
        regular(path, 32 << 10)?.read_to_string(&mut text)?;
        let id = self.tool.app_id();
        let ours = if icon {
            text.split_once("\n<!-- ").is_some_and(|(body, mark)| {
                mark == format!("{id} {} -->\n", blake3::hash(body.as_bytes()))
            })
        } else {
            text.split_once("X-NewFM-Content=")
                .is_some_and(|(body, mark)| {
                    body.ends_with(&format!("X-NewFM-Tool={id}\n"))
                        && mark == format!("{}\n", blake3::hash(body.as_bytes()))
                })
        };
        ensure!(
            ours,
            "A different or edited file exists at {}",
            path.display()
        );
        Ok(Some((before, text)))
    }
    fn stage(&self, tx: &mut Transaction, exe: Option<&Path>) -> Result<bool> {
        ensure!(self.tool.application(), "Not an application");
        let mut changed = false;
        for (icon, path) in [(true, &self.svg), (false, &self.desktop)] {
            let old = self.read(icon)?;
            if let Some(exe) = exe {
                let text = if icon {
                    self.tool.icon_data()
                } else {
                    self.tool.desktop(exe)?
                };
                if old.as_ref().is_none_or(|(_, s)| s != &text) {
                    tx.bytes(path, old.map(|(s, _)| s), text.as_bytes())?;
                    changed = true;
                }
            } else if let Some((s, _)) = old {
                tx.remove(path, s)?;
                changed = true;
            }
        }
        Ok(changed)
    }
}

fn data() -> Result<PathBuf> {
    let data = crate::files::xdg("XDG_DATA_HOME", ".local/share");
    ensure!(
        data.is_absolute() && crate::files::home() != Path::new("/"),
        "A user home directory is required"
    );
    Ok(data.parent().unwrap().to_owned())
}
fn command() -> Result<PathBuf> {
    if let Some(cmd) = registered_command() {
        let alias = crate::files::home().join(".local/bin/newfm");
        return Ok(if same(&cmd, &alias) { alias } else { cmd });
    }
    crate::service::executable()
}

#[derive(Default)]
pub struct Inventory {
    pub tools: Vec<Tool>,
    pub repair: Vec<Tool>,
    pub target: Option<PathBuf>,
    pub error: Option<String>,
}
pub fn inspect() -> Inventory {
    let mut list = Inventory::default();
    let mut inspect = || -> Result<()> {
        let root = data()?;
        let exe = command()?;
        list.target = Some(exe.clone());
        for k in Tool::ALL.iter().copied().filter(|k| k.application()) {
            let paths = Paths::at(&root, k);
            match paths.read(false) {
                Ok(Some((_, text))) => {
                    list.tools.push(k);
                    if text != k.desktop(&exe)?
                        || !matches!(paths.read(true),Ok(Some((_,text))) if text==k.icon_data())
                    {
                        list.repair.push(k)
                    }
                }
                Ok(None) => {}
                Err(e) => list.error = Some(e.to_string()),
            }
        }
        Ok(())
    };
    if let Err(err) = inspect() {
        list.error = Some(err.to_string());
    }
    list
}
pub fn set(k: Tool, enabled: bool) -> Result<()> {
    let mut changes = Transaction::default();
    let paths = Paths::at(&data()?, k);
    let cmd = enabled.then(command).transpose()?;
    paths.stage(&mut changes, cmd.as_deref())?;
    changes.activate()?;
    changes.commit();
    Ok(())
}

// A portable install and native/AppImage switches migrate existing launchers
// in the same transaction as the program. Ignore unrelated copies and local
// edits. Do not let a third-party desktop file prevent a NewFM update.
pub(super) fn integrate(tx: &mut Transaction, source: &Source, target: &Path) -> Result<bool> {
    let root = data()?;
    let mut changed = false;
    for k in Tool::ALL.iter().copied().filter(|k| k.application()) {
        let paths = Paths::at(&root, k);
        let Ok(Some((_, text))) = paths.read(false) else {
            continue;
        };
        if paths.read(true).is_err() {
            continue;
        }
        if [
            Some(source.path.as_path()),
            source.companion.as_deref(),
            source.registered.as_deref(),
            Some(target),
        ]
        .into_iter()
        .flatten()
        .filter_map(|p| crate::service::quote(p, true).ok())
        .any(|cmd| {
            text.lines()
                .any(|line| line == format!("Exec={cmd} --standalone {}", k.flag()))
        }) {
            changed |= paths.stage(tx, Some(target))?;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversible_per_tool_entries_survive_migrations_and_protect_user_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for k in Tool::ALL.iter().copied().filter(|k| k.application()) {
            let p = Paths::at(dir.path(), k);
            let from = Path::new("/tmp/My $50% NewFM.AppImage");
            let to = Path::new("/home/test/.local/bin/newfm");
            let mut tx = Transaction::default();
            p.stage(&mut tx, Some(from))?;
            assert!(!p.desktop.exists());
            tx.activate()?;
            tx.commit();
            assert!(p.read(false)?.unwrap().1.contains("50%% NewFM.AppImage"));
            let svg = p.read(true)?.unwrap().1;
            roxmltree::Document::parse(&svg)?;
            let mut change = Transaction::default();
            p.stage(&mut change, Some(to))?;
            change.activate()?;
            assert_eq!(p.read(false)?.unwrap().1, k.desktop(to)?);
            change.rollback()?;
            assert_eq!(p.read(false)?.unwrap().1, k.desktop(from)?);
            fs::write(&p.desktop, "[Desktop Entry]\nName=Local edit\n")?;
            assert!(p.stage(&mut Transaction::default(), None).is_err());
            assert!(p.stage(&mut Transaction::default(), Some(to)).is_err());
            fs::write(&p.desktop, k.desktop(from)?)?;
            let mut changes = Transaction::default();
            p.stage(&mut changes, None)?;
            changes.activate()?;
            changes.commit();
            assert!(!p.desktop.exists() && !p.svg.exists());
        }
        Ok(())
    }
}
