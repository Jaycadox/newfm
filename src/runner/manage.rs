//! Reviewed Windows settings and downloads run in a transfer worker. The
//! transfer journal only sees the title and progress, never the game arguments.
use super::{
    overrides::{Candidate, Stamp},
    proton::{self, Release},
    *,
};
use crate::steam::settings;

#[derive(Serialize, Deserialize)]
pub enum Job {
    Install(Release, PathBuf),
    Remove(Release, PathBuf),
    Steam {
        edit: settings::Edit,
        loader: Option<Loader>,
    },
    Profile {
        loader: Loader,
        enabled: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub path: PathBuf,
    stamp: Stamp,
    pub profile: Profile,
}
impl Target {
    pub fn load(candidate: &Candidate, path: &Path) -> Result<Self> {
        let m = path.symlink_metadata()?;
        ensure!(
            m.is_file() && candidate.matches(path),
            "Choose a matching {} application",
            candidate.arch
        );
        Ok(Self {
            path: path.into(),
            stamp: Stamp::of(&m),
            profile: load(path)?,
        })
    }
    fn check(&self, candidate: &Candidate) -> Result<()> {
        let current = Self::load(candidate, &self.path)?;
        ensure!(
            current.stamp == self.stamp && current.profile == self.profile,
            "The application or its settings changed. Review the new version first."
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Loader {
    source: PathBuf,
    stamp: Stamp,
    pub target: Option<Target>,
}
impl Loader {
    pub fn new(file: &Candidate, target: Option<Target>) -> Self {
        Self {
            source: file.path.clone(),
            stamp: file.stamp.clone(),
            target,
        }
    }
    pub fn destination(&self) -> Option<PathBuf> {
        let dir = self.target.as_ref()?.path.parent()?;
        (self.source.parent() != Some(dir)).then(|| dir.join(self.source.file_name().unwrap()))
    }
    fn candidate(&self) -> Result<Candidate> {
        let file = Candidate::inspect(&self.source)?;
        ensure!(
            file.stamp == self.stamp,
            "The DLL changed. Review the new version first."
        );
        if let Some(target) = &self.target {
            target.check(&file)?
        }
        Ok(file)
    }
    // Never replace an installed DLL (including names that only differ in
    // case). Roll back our own copy if the settings transaction fails.
    fn with_loader(&self, enabled: bool, write: impl FnOnce() -> Result<()>) -> Result<()> {
        let file = self.candidate()?;
        let Some(dest) = self.destination().filter(|_| enabled) else {
            return write();
        };
        let parent = dest.parent().context("Choose an application folder")?;
        let name = dest.file_name().unwrap();
        for item in fs::read_dir(parent)? {
            ensure!(
                !item?.file_name().eq_ignore_ascii_case(name),
                "This game already has {}. Review that file instead.",
                name.to_string_lossy()
            );
        }
        let mut input = super::overrides::open(&file.path)?;
        ensure!(
            Stamp::of(&input.metadata()?) == self.stamp,
            "The DLL changed"
        );
        let len = input.metadata()?.len();
        ensure!(
            len <= 512 << 20,
            "Copy this large file into the game directory first"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        ensure!(
            std::io::copy(&mut (&mut input).take(len), &mut tmp)? == len
                && Stamp::of(&input.metadata()?) == self.stamp,
            "The DLL changed while copying"
        );
        tmp.as_file().sync_all()?;
        let handle = tmp.persist_noclobber(&dest)?;
        let copied = Stamp::of(&handle.metadata()?);
        let result = write();
        if result.is_err()
            && dest
                .symlink_metadata()
                .is_ok_and(|m| Stamp::of(&m) == copied)
        {
            fs::remove_file(&dest)
                .context("Couldn’t save the settings. The copied DLL is still present.")?;
        }
        result
    }
    fn profile(&self, enabled: bool) -> Result<String> {
        let target = self.target.as_ref().context("Choose a Windows program")?;
        let mut p = target.profile.clone();
        ensure!(
            !matches!(p.engine, Engine::Desktop | Engine::Steam),
            "Choose Wine, UMU, or Proton in the application profile first"
        );
        let name = overrides::loader(&self.source).context("Invalid DLL")?;
        p.dlls.retain(|s| s != name);
        if enabled {
            p.dlls.push(name.into())
        }
        self.with_loader(enabled, || {
            self.candidate()?;
            super::save(&target.path, &p)
        })?;
        Ok(if enabled {
            "DLL override enabled"
        } else {
            "DLL override removed"
        }
        .into())
    }
}
impl Job {
    pub fn run(self, cancel: &Path, progress: &mut proton::Report) -> Result<String> {
        let check = || -> Result<()> {
            ensure!(!cancel.exists(), "Cancelled");
            Ok(())
        };
        check()?;
        match self {
            Self::Install(r, path) => r.install(&path, progress),
            Self::Remove(r, path) => proton::remove(&path, &r),
            Self::Steam { edit, loader } => {
                let mut reported = false;
                edit.wait(|| {
                    if !reported {
                        progress("Waiting for Steam to close".into(), None, None)?;
                        reported = true;
                    }
                    check()
                })?;
                progress("Saving Steam options".into(), None, None)?;
                if let Some(dll) = loader {
                    dll.with_loader(true, || edit.apply())?;
                } else {
                    edit.apply()?
                }
                Ok("Steam options saved".into())
            }
            Self::Profile { loader, enabled } => loader.profile(enabled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downloaded_mod_never_overwrites_a_different_case_or_publishes_after_conflict() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("Game");
        fs::create_dir(&folder)?;
        let app = folder.join("Game.exe");
        let source = temp.path().join("version.dll");
        let mut bytes = [0; 128];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        fs::write(&app, bytes)?;
        bytes[87] = 0x20;
        fs::write(&source, bytes)?;
        let file = Candidate::inspect(&source)?;
        let loader = Loader::new(&file, Some(Target::load(&file, &app)?));
        let dst = loader.destination().unwrap();
        fs::write(folder.join("VERSION.DLL"), "old")?;
        assert!(loader.with_loader(true, || Ok(())).is_err());
        assert!(!dst.exists());
        assert_eq!(fs::read(folder.join("VERSION.DLL"))?, b"old");
        fs::remove_file(folder.join("VERSION.DLL"))?;
        assert!(
            loader
                .with_loader(true, || anyhow::bail!("stale settings"))
                .is_err()
        );
        assert!(!dst.exists());
        fs::write(&source, b"changed")?;
        assert!(loader.with_loader(true, || Ok(())).is_err());
        assert!(!dst.exists());
        Ok(())
    }
}
