//! Resolve batch names off the UI thread. Numbers are stable in input order.
//! Never follow a destination symlink, including a dangling one. Publication
//! still uses NOREPLACE, even if someone adds a file after this preflight.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    io::ErrorKind,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Conflict {
    #[default]
    Number,
    Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Numbered,
    Skipped,
    Saved,
    Failed(String),
}

pub struct Output {
    pub path: PathBuf,
    pub state: State,
}

#[derive(Default)]
pub struct Plan {
    pub rows: Vec<Output>,
    pub checked: bool,
    pub skipped: usize,
    pub numbered: usize,
    pub failed: usize,
    pub saved: usize,
    pub bytes: u64,
}

fn occupied(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).context("Cannot check destination"),
    }
}

pub fn plan(
    input: &[PathBuf],
    dir: &Path,
    opts: &Options,
    conflict: Conflict,
    check_disk: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Plan> {
    ensure!(dir.is_absolute(), "Enter an absolute output folder");
    if check_disk {
        ensure!(dir.is_dir(), "Select an existing output folder");
    }
    let mut used = HashSet::with_capacity(input.len());
    let mut numbers = HashMap::<OsString, u32>::new();
    let mut plan = Plan {
        checked: check_disk,
        rows: Vec::with_capacity(input.len()),
        ..Plan::default()
    };
    for src in input {
        ensure!(!cancelled(), "Cancelled");
        let target = if opts.page_folder {
            pdf::folder(src)
        } else {
            destination(src, &opts.format)
        };
        let base = target.file_name().context("Missing output name")?;
        let mut path = dir.join(base);
        let mut state = State::Ready;
        while used.contains(path.file_name().unwrap()) || (check_disk && occupied(&path)?) {
            if conflict == Conflict::Skip {
                state = State::Skipped;
                plan.skipped += 1;
                break;
            }
            // A common basename across thousands of directories stays linear.
            let next = numbers.entry(base.to_owned()).or_insert(2);
            ensure!(!cancelled(), "Cancelled");
            ensure!(*next <= 100_000, "Too many name conflicts");
            let mut name = if opts.page_folder {
                base.to_owned()
            } else {
                target.file_stem().unwrap().to_owned()
            };
            name.push(format!(" ({next})"));
            if !opts.page_folder {
                name.push(".");
                name.push(&opts.format);
            }
            *next += 1;
            path.set_file_name(name);
            state = State::Numbered;
        }
        if state == State::Numbered {
            plan.numbered += 1;
        }
        used.insert(path.file_name().unwrap().to_owned());
        plan.rows.push(Output { path, state });
    }
    Ok(plan)
}

pub fn execute(
    inputs: &[PathBuf],
    dir: &Path,
    opts: &Options,
    conflict: Conflict,
    progress: &Progress,
) -> Result<Plan> {
    progress.set("Checking names", 0.);
    let mut plan = plan(inputs, dir, opts, conflict, true, || progress.cancelled())?;
    let count = inputs.len() - plan.skipped;
    for (input, row) in inputs.iter().zip(&mut plan.rows) {
        if progress.cancelled() {
            break;
        }
        if row.state == State::Skipped {
            continue;
        }
        let index = plan.saved + plan.failed;
        let label = format!(
            "{} of {count}  ·  {}",
            index + 1,
            crate::files::label(input)
        );
        let step = progress.step(label, index, count);
        match run(input, &row.path, opts, &step) {
            Ok(n) => {
                row.state = State::Saved;
                plan.bytes = plan.bytes.saturating_add(n);
                plan.saved += 1;
            }
            Err(_) if progress.cancelled() => break,
            Err(e) => {
                let stop = e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        ErrorKind::StorageFull
                            | ErrorKind::ReadOnlyFilesystem
                            | ErrorKind::QuotaExceeded
                    )
                });
                row.state = State::Failed(format!("{e:#}"));
                plan.failed += 1;
                if stop {
                    break;
                }
            }
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn batch_numbering_preserves_existing_files_and_recovers_from_bad_inputs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let mut inputs = vec![];
        for name in ["a", "b", "c"] {
            let dir = root.join(name);
            fs::create_dir(&dir)?;
            let path = dir.join("table.csv");
            fs::write(
                &path,
                if name == "b" {
                    "bad,bad\n1,2\n".into()
                } else {
                    format!("key\n{name}\n")
                },
            )?;
            inputs.push(path);
        }
        let opts = Options {
            format: "json".into(),
            ..Default::default()
        };
        fs::write(root.join("table.json"), "original")?;
        symlink(root.join("missing"), root.join("table (2).json"))?;
        let list = plan(&inputs, root, &opts, Conflict::Number, true, || false)?;
        assert_eq!(list.numbered, 3);
        assert_eq!(list.rows[2].path, root.join("table (5).json"));
        let report = execute(&inputs, root, &opts, Conflict::Number, &Progress::default())?;
        assert_eq!((report.saved, report.failed), (2, 1));
        assert!(matches!(report.rows[1].state, State::Failed(_)));
        assert_eq!(fs::read_to_string(root.join("table.json"))?, "original");
        assert!(root.join("table (2).json").is_symlink());
        assert!(!root.join("table (4).json").exists());
        for (i, v) in [(3, "a"), (5, "c")] {
            let file = fs::File::open(root.join(format!("table ({i}).json")))?;
            let data: serde_json::Value = serde_json::from_reader(file)?;
            assert_eq!(data[0]["key"], v);
        }
        let skipped = execute(&inputs, root, &opts, Conflict::Skip, &Progress::default())?;
        assert_eq!((skipped.skipped, skipped.saved), (3, 0));
        let progress = Progress::default();
        progress.cancel();
        assert!(execute(&inputs, root, &opts, Conflict::Number, &progress).is_err());
        Ok(())
    }
    #[test]
    fn offline_preview_and_page_folders_do_not_touch_storage() -> Result<()> {
        let inputs = [PathBuf::from("/a/v1.2.pdf"), PathBuf::from("/b/v1.2.pdf")];
        let opts = Options {
            format: "png".into(),
            page_folder: true,
            ..Default::default()
        };
        let dir = Path::new("/offline");
        let names = plan(&inputs, dir, &opts, Conflict::Number, false, || false)?;
        assert_eq!(names.rows[1].path, dir.join("v1.2 (pages) (2)"));
        let skip = plan(&inputs, dir, &opts, Conflict::Skip, false, || false)?;
        assert_eq!(skip.skipped, 1);
        Ok(())
    }
}
