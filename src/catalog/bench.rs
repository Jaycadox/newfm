//! Repeatable release timing sample with no access to real user files.
use super::*;

fn fixture() -> Catalog {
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
                    rows: Vec::with_capacity(before.rows.len()),
                    names: Vec::with_capacity(before.names.len()),
                    ..Default::default()
                },
                hardlinks: HashSet::new(),
                link_change: false,
                progress: &AtomicUsize::default(),
                live: &|| true,
            };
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
