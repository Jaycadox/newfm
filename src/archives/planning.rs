use super::*;
#[derive(Clone, Copy)]
pub struct Options {
    pub effort: usize,
    pub dictionary: u32,
    pub threads: u32,
    pub hide_names: bool,
    pub verify: bool,
    pub hidden: bool,
    pub clean: bool,
    pub timestamps: bool,
    pub permissions: bool,
    pub wrap: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            effort: 2,
            dictionary: 4,
            threads: 1,
            hide_names: true,
            verify: false,
            hidden: true,
            clean: false,
            timestamps: true,
            permissions: true,
            wrap: false,
        }
    }
}
impl Options {
    pub fn level(self, format: Format) -> u32 {
        (match format {
            Format::Zip => [0, 1, 6, 9],
            Format::Seven => [0, 1, 4, 7],
            Format::Zstd => [1, 2, 5, 15],
            Format::Xz => [0, 1, 4, 6],
            Format::Tar => [0; 4],
            _ => [1, 2, 6, 9],
        })[self.effort]
    }
    pub fn include(self, name: &std::ffi::OsStr) -> bool {
        let s = name.to_string_lossy();
        (self.hidden || !s.starts_with('.'))
            && (!self.clean
                || !matches!(
                    s.as_ref(),
                    ".git"
                        | ".hg"
                        | ".svn"
                        | ".DS_Store"
                        | "Thumbs.db"
                        | "__MACOSX"
                        | "__pycache__"
                        | "node_modules"
                        | "target"
                ))
    }
}
pub struct Estimate {
    pub files: usize,
    pub folders: usize,
    pub input: u64,
    pub output: u64,
    pub sampled: u64,
    pub names: Vec<String>,
}
pub fn estimate(
    paths: &[PathBuf],
    fmt: Format,
    o: Options,
    p: &Progress,
    index: Option<&crate::catalog::Catalog>,
) -> Result<Estimate> {
    let mut items = vec![];
    for src in paths {
        gather(
            src,
            Path::new(src.file_name().context("Missing name")?),
            &mut items,
            p,
            o,
            index,
        )?;
    }
    let folders = items.iter().filter(|(_, m)| m.dir).count();
    let files = items.len() - folders;
    let input = items.iter().try_fold(0u64, |sum, (_, m)| {
        sum.checked_add(m.size).context("Archive is too large")
    })?;
    let complete = items.len() <= 64 && files <= 8 && items.iter().all(|(_, m)| m.size <= 65536);
    let names = items
        .iter()
        .take(60)
        .map(|(_, m)| format!("{}{}", m.path.display(), if m.dir { "/" } else { "" }))
        .collect();
    let header = items
        .iter()
        .map(|(_, m)| match fmt {
            Format::Zip => 128 + m.path.as_os_str().len() as u64 * 2,
            Format::Seven => 40,
            _ => 512 + (512 - m.size % 512) % 512,
        })
        .sum::<u64>();
    let mut output = input.saturating_add(header);
    let mut sampled = 0;
    if !complete && fmt == Format::Tar {
        output = output.saturating_add(1024);
    } else if complete || input > 0 && !(fmt == Format::Zip && o.effort == 0) {
        // Sample the largest eight inputs in RAM. Never read an entire
        // large file or emit a plaintext sample to a named temp file.
        if !complete && items.len() > 8 {
            items.select_nth_unstable_by_key(8, |(_, m)| std::cmp::Reverse(m.size));
            items.truncate(8);
        }
        let file = File::from(rustix::fs::memfd_create(
            "newfm-sample",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        let mut writer = Writer::new(&file, fmt, "", o)?;
        let mut buf = vec![0; 128 * 1024];
        let mut sample = Vec::with_capacity(65536);
        let meter = Progress::default();
        for (path, m) in &items {
            p.check()?;
            if m.size == 0 {
                if complete {
                    writer.member(m, &mut std::io::empty(), &meter, &mut buf)?;
                }
                continue;
            }
            sample.clear();
            // A cached size is only an estimate. Reject stale or special
            // inputs before sampling, even if a name was replaced by a FIFO.
            let src = File::options()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(path)?;
            let meta = src.metadata()?;
            if index.is_some() && (!meta.is_file() || meta.len() != m.size) {
                return estimate(paths, fmt, o, p, None);
            }
            ensure!(meta.is_file(), "Expected a regular file");
            src.take(65536).read_to_end(&mut sample)?;
            sampled += sample.len() as u64;
            let mut part = m.clone();
            part.size = sample.len() as u64;
            writer.member(&part, &mut &sample[..], &meter, &mut buf)?;
        }
        writer.finish()?;
        let n = file.metadata()?.len();
        output = if complete {
            n
        } else {
            let overhead = match fmt {
                Format::Zip => 128 * files.min(8) as u64,
                Format::Seven => 96,
                _ => 0,
            };
            let ratio = n.saturating_sub(overhead) as f64 / sampled.max(1) as f64;
            ((input as f64 * ratio.clamp(0.001, 1.01)) as u64).saturating_add(
                if matches!(fmt, Format::Zip | Format::Seven) {
                    header
                } else {
                    header / 10
                },
            )
        };
    }
    Ok(Estimate {
        files,
        folders,
        input,
        output,
        sampled,
        names,
    })
}
