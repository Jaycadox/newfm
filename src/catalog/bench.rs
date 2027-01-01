//! Repeatable release timing sample with no access to real user files.
use super::*;

pub(crate) fn fixture() -> Catalog {
    let mut c = Catalog {
        root: "/fixture".into(),
        ..Default::default()
    };
    c.push(0, b"", 0, 0, true);
    let stems = [
        "README",
        "libssl",
        "LICENSE",
        "my-document",
        "session",
        "accounts",
        "cloud_backup",
        "IMG_20260403",
        "src",
        "Contents",
        "libavcodec",
        "DSC0028",
        "unit-tests",
        "Renderer",
        "index",
        "avatar",
        "capture",
        "game_data",
        "design-system",
        "download",
        "Aperçu",
        "notes",
        "settings",
        "options",
        "report",
        "button",
        "plugin",
        "error",
        "model",
        "test",
        "icons",
    ];
    let formats = [
        "txt", "rs", "md", "png", "cpp", "jpg", "h", "json", "js", "o", "mkv", "pdf", "css",
    ];
    let mut seed = 32_u32;
    let (mut logical, mut allocated) = (0, 4096);
    for project in 0..100 {
        let (mut group_size, mut group_disk) = (0, 4096);
        let group = c.push(0, format!("project-{project}").as_bytes(), 0, 4096, true);
        for module in 0..100 {
            let dir = c.push(group, format!("module-{module}").as_bytes(), 0, 4096, true);
            let (mut dir_size, mut dir_disk) = (0, 4096);
            for i in 0..100 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let size = (seed & 0x00ff_ffff) as u64;
                let disk = size.next_multiple_of(4096);
                let stem = stems[seed as usize % stems.len()];
                let ext = formats[(seed >> 8) as usize % formats.len()];
                let name = format!("{stem}-{i:03}.{ext}");
                c.push(dir, name.as_bytes(), size, disk, false);
                dir_size += size;
                dir_disk += disk;
            }
            c.rows[dir].extent = c.rows.len() as u32;
            c.rows[dir].store_size(dir_size, dir_disk, &mut c.large);
            group_size += dir_size;
            group_disk += dir_disk;
        }
        c.rows[group].extent = c.rows.len() as u32;
        c.rows[group].store_size(group_size, group_disk, &mut c.large);
        logical += group_size;
        allocated += group_disk;
    }
    c.rows[0].extent = c.rows.len() as u32;
    c.rows[0].store_size(logical, allocated, &mut c.large);
    c.rows.shrink_to_fit();
    c.names.shrink_to_fit();
    c
}
#[test]
#[ignore = "release timing sample"]
fn catalog_cost() -> Result<()> {
    let c = fixture();
    let mut packed = Vec::new();
    let start = Instant::now();
    c.write(&mut packed)?;
    let written = start.elapsed();
    let mut times = Vec::new();
    for _ in 0..7 {
        let start = Instant::now();
        let restored = Catalog::read(&packed[..], &c.root)?;
        times.push(start.elapsed());
        assert_eq!(restored.rows.len(), c.rows.len());
    }
    times.sort();
    let restored = Catalog::read(&packed[..], &c.root)?;
    eprintln!(
        "{} items, {} bytes RAM, {} compressed, save {:.2?}, median load {:.2?}",
        c.rows.len() - 1,
        c.memory(),
        packed.len(),
        written,
        times[3]
    );
    assert_eq!(c.rows.len(), restored.rows.len());
    drop(c);
    for (text, sort) in [
        ("a", Sort::Relevance),
        ("re", Sort::Relevance),
        ("rndr", Sort::Relevance),
        ("nonexistentfilena", Sort::Relevance),
        ("ext:jpg", Sort::Relevance),
        ("path:project-41", Sort::Relevance),
        ("type:folder", Sort::Relevance),
        ("type:image", Sort::Relevance),
        ("*.jpg", Sort::Relevance),
        ("!path:project-4 type:image size:>=3m", Sort::Relevance),
        ("", Sort::Largest),
        ("", Sort::Name),
    ] {
        let q = Query {
            text: text.into(),
            recursive: true,
            files_only: sort == Sort::Largest,
            sort,
            ..Default::default()
        };
        let mut times = vec![];
        let mut n = 0;
        for _ in 0..5 {
            let start = Instant::now();
            let result = std::hint::black_box(restored.query(&q, || true));
            times.push(start.elapsed());
            n = result.total;
        }
        times.sort();
        eprintln!(
            "{text:<20} {sort:?} · {n} results · median {:.2?}",
            times[2]
        );
    }
    let q = Query {
        recursive: true,
        files_only: true,
        sort: Sort::Largest,
        disk: true,
        ..Default::default()
    };
    let mut times: Vec<_> = (0..7)
        .map(|_| {
            let start = Instant::now();
            let (r, a) = std::hint::black_box(restored.usage(&q, &HashSet::default(), || true));
            assert_eq!(r.total, 1_000_000);
            assert_eq!(a.len(), 25);
            start.elapsed()
        })
        .collect();
    times.sort();
    eprintln!("Largest on disk + map · median {:.2?}", times[3]);
    Ok(())
}

#[test]
#[ignore = "release timing sample"]
fn live_merge_cost() -> Result<()> {
    // Exercise the merge hot path without filesystem cache or disk variability.
    let mut before = Catalog::default();
    before.push(0, b"", 0, 0, true);
    for i in 0..300_000 {
        before.push(0, format!("file-{i:07}.rs").as_bytes(), 20, 4096, false);
    }
    before.rows[0].extent = before.rows.len() as u32;
    let mut changes = changes::Changes::default();
    changes.mark(Path::new("new"), false);
    for mode in ["ordered", "adjacent swaps", "shuffled"] {
        let mut times = vec![];
        for _ in 0..7 {
            let mut scan = Scan {
                data: Catalog {
                    ..Default::default()
                },
                hardlinks: HashSet::new(),
                link_change: false,
                queue: None,
                previous: Default::default(),
                progress: &AtomicUsize::default(),
                live: &|| true,
            };
            scan.data.reserve(before.rows.len(), before.names.len())?;
            scan.data.push(0, b"", 0, 0, true);
            let start = Instant::now();
            let mut reuse = Reuse::new(&before, 0, &changes);
            for pos in 0..300_000 {
                if pos == 120 {
                    assert!(matches!(
                        reuse.visit(OsStr::new("new"), FileType::RegularFile, &mut scan, 0)?,
                        Visit::Read(None)
                    ));
                }
                let i = match mode {
                    "ordered" => pos,
                    "adjacent swaps" => pos ^ 1,
                    _ => (pos * 155921) % 300_000,
                };
                let name = before.name(i + 1);
                if !matches!(
                    reuse.visit(name, FileType::RegularFile, &mut scan, 0)?,
                    Visit::Copied(_)
                ) {
                    panic!("missing id {i}")
                }
            }
            assert!(!reuse.lost_links());
            assert_eq!(scan.data.rows.len(), before.rows.len());
            times.push(start.elapsed());
        }
        times.sort();
        eprintln!("{mode} · 300k siblings, median {:.2?}", times[3]);
    }
    Ok(())
}

// Larger than both limits in the old implementation. No fixture directories
// or real files need to be crawled for this benchmark.
#[test]
#[ignore = "large release timing and memory sample"]
fn millions() -> Result<()> {
    let count = 6_100_000usize;
    let mut c = Catalog {
        root: "/fixture".into(),
        ..Default::default()
    };
    c.reserve(count + 1, count * 43)?;
    c.push(0, b"", 0, 0, true);
    let stems = [
        "Report",
        "chart",
        "DSC11190",
        "item",
        "archive",
        "Companion",
        "manual",
        "d3d12",
        "render",
        "toolkit",
        "Note",
        "README",
        "My_Document",
        "OpenGL",
        "shader",
        "design",
        "libstd",
        "assembly",
        "startup",
        "source",
        "buttons",
        "invoice",
        "Camera",
        "favicon",
    ];
    let extensions = [
        "zip", "txt", "md", "pdf", "rs", "css", "mp4", "png", "mov", "jpg", "ts", "o",
    ];
    let mut state = 47u32;
    for i in 0..count {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let stem = stems[state as usize % stems.len()];
        let ext = extensions[(state >> 11) as usize % extensions.len()];
        let n = format!("{stem}-{state:08x}-{i:08}-{state:08x}.{ext}");
        c.reserve(1, n.len())?;
        c.push(0, n.as_bytes(), state as u64, 4096, false);
    }
    c.rows[0].extent = c.rows.len() as u32;
    eprintln!(
        "{} rows, {} name bytes, {} capacity",
        c.rows.len() - 1,
        c.names.len(),
        c.memory()
    );
    assert!(c.names.len() > 192 << 20);
    let q = |text: &str| Query {
        text: text.into(),
        recursive: true,
        ..Default::default()
    };
    let now = Instant::now();
    c.prepare();
    eprintln!("Prepare {:?}", now.elapsed());
    let now = Instant::now();
    let all = c.display(&q(""), || true);
    eprintln!("empty {:?} in {:?}", all.len(), now.elapsed());
    assert_eq!(all.get(count - 1), Some(count as u32));
    assert_eq!(all.get(count), None);
    for text in [
        "a", "re", "rend", "d3d12", "zzz", "img", "000", "manual", "startup",
    ] {
        let query = q(text);
        let mut times = vec![];
        let start = Instant::now();
        let normal = c.query(&query, || true);
        let before = start.elapsed();
        for _ in 0..5 {
            c.recents = Default::default();
            let start = Instant::now();
            let found = c.display(&query, || true);
            times.push(start.elapsed());
            assert_eq!(found.total, normal.total, "{text}");
        }
        times.sort();
        eprintln!(
            "{text} {} hits, median {:.2?}, general {:.2?}",
            normal.total, times[2], before
        );
    }
    c.recents = Default::default();
    for text in [
        "r", "re", "ren", "rend", "rende", "render", "rende", "rend", "render", "zz",
    ] {
        let now = Instant::now();
        let found = c.display(&q(text), || true);
        eprintln!("typed {text} {} hits in {:.2?}", found.total, now.elapsed());
    }
    let mut packed = tempfile::tempfile()?;
    let now = Instant::now();
    c.write(&mut packed)?;
    use std::io::Seek;
    eprintln!(
        "save {:?} {} bytes",
        now.elapsed(),
        packed.rewind().and_then(|_| packed.metadata())?.len()
    );
    sharing::sample(c)?;
    let now = Instant::now();
    let restored = Catalog::read(packed, Path::new("/fixture"))?;
    eprintln!("load {:?}", now.elapsed());
    assert_eq!(restored.display(&q(""), || true).len(), count);
    Ok(())
}

#[test]
#[ignore = "first scan benchmark on private SSD fixture"]
fn scan_cost() -> Result<()> {
    let dir = xdg("XDG_CACHE_HOME", ".cache");
    ensure!(crate::prefetch::local_destination(&dir));
    fs::create_dir_all(&dir)?;
    let temp = tempfile::tempdir_in(dir)?;
    let mut paths = vec![];
    for i in 0..2500 {
        let d = temp.path().join(format!("dir-{i}"));
        fs::create_dir(&d)?;
        for j in 0..40 {
            let path = d.join(format!("file-{j:05}-name.cpp"));
            fs::File::create(&path)?;
        }
        paths.push(d);
    }
    let progress = AtomicUsize::default();
    for n in [0, 1, 2, 3, 4, 6] {
        let mut times = vec![];
        for _ in 0..5 {
            let start = Instant::now();
            let c = Catalog::scan_with(temp.path(), &progress, || true, n)?;
            times.push(start.elapsed());
            assert_eq!(c.len(), 102501);
        }
        times.sort();
        eprintln!("{n} workers, 102500 rows, median {:.2?}", times[2]);
    }
    let c = std::sync::Arc::new(Catalog::scan_with(temp.path(), &progress, || true, 3)?);
    fs::write(paths[100].join("new"), b"test")?;
    let mut dirty = changes::Changes::default();
    dirty.mark(Path::new("dir-100/new"), false);
    for overlay in [false, true] {
        let mut times = vec![];
        let mut stored = 0;
        for _ in 0..12 {
            let start = Instant::now();
            let updated = if overlay {
                c.edit(&dirty, &|| true)?
            } else {
                c.patch(&dirty, &|| true)?
            };
            times.push(start.elapsed());
            stored = updated.rows.len();
            assert_eq!(updated.len(), 102502);
        }
        times.sort();
        eprintln!("Edit · {stored} local records, median {:.2?}", times[6]);
    }
    Ok(())
}
