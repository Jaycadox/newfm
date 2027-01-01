//! Publishing and forgetting an index are short, serialized operations.
//! Scanning, encoding and querying never hold this lock. A clear advances
//! the generation and pauses *automatic* creation. Only an explicit user
//! request can resume it, and old writers remain invalid after a resume.
use super::*;

const STATE: &str = "retention";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generation(u64);

struct State {
    file: fs::File,
    value: u64,
}
impl State {
    fn lock() -> Result<Self> {
        let file = private(STATE, OFlags::RDWR | OFlags::CREATE)?;
        Self::read(file)
    }
    fn read(file: fs::File) -> Result<Self> {
        file.lock()?;
        let mut data = [0; 8];
        if file.metadata()?.len() != 0 {
            file.read_exact_at(&mut data, 0)?;
        }
        Ok(Self {
            file,
            value: u64::from_le_bytes(data),
        })
    }
    fn advance(&mut self) -> Result<()> {
        self.value = self
            .value
            .checked_add(1)
            .context("Invalid index generation")?;
        self.file.write_all_at(&self.value.to_le_bytes(), 0)?;
        self.file.sync_data()?;
        Ok(())
    }
    fn select(mut self, explicit: bool) -> Result<Option<Generation>> {
        if self.value % 2 == 1 {
            if !explicit {
                return Ok(None);
            }
            self.advance()?;
        }
        Ok(Some(Generation(self.value)))
    }
    fn pause(&mut self) -> Result<()> {
        if self.value % 2 == 0 {
            self.advance()?;
        }
        Ok(())
    }
}
impl Generation {
    pub fn begin(explicit: bool) -> Result<Option<Self>> {
        if !available() || !enabled() {
            return Ok(None);
        }
        State::lock()?.select(explicit)
    }
    pub(in crate::catalog) fn guard(self) -> Result<Option<fs::File>> {
        let state = State::lock()?;
        Ok((state.value == self.0 && enabled()).then_some(state.file))
    }
    pub(in crate::catalog) fn current(self) -> bool {
        self.guard().is_ok_and(|g| g.is_some())
    }
}

pub fn size() -> u64 {
    if !available() {
        return 0;
    }
    [cache(), directory().join("changes")]
        .iter()
        .filter_map(|p| {
            let m = fs::symlink_metadata(p).ok()?;
            (m.is_file() && m.uid() == rustix::process::geteuid().as_raw()).then_some(m.len())
        })
        .fold(0, u64::saturating_add)
}
pub fn forget() -> Result<()> {
    ensure!(available(), "Index storage is unavailable");
    let mut state = State::lock()?;
    state.pause()?;
    for path in [cache(), directory().join("changes")] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("Could not remove the saved index"),
        }
    }
    remove_old();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_writers_stay_retired_when_automatic_maintenance_resumes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(STATE);
        let open = || {
            State::read(
                fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .truncate(false)
                    .open(&path)?,
            )
        };
        let first = open()?.select(false)?.unwrap();
        assert_eq!(open()?.select(true)?, Some(first));
        open()?.pause()?;
        assert_eq!(open()?.select(false)?, None);
        open()?.pause()?;
        assert_eq!(open()?.select(false)?, None);
        let resumed = open()?.select(true)?.unwrap();
        assert_ne!(resumed, first);
        assert_eq!(open()?.select(false)?, Some(resumed));
        fs::write(&path, [0; 3])?;
        assert!(open().is_err());
        Ok(())
    }
}
