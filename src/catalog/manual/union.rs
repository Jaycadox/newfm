//! Join a few immutable trees by borrowing whole preorder ranges. The only
//! new rows are the mounted directories and their ancestors. Live SSD edits
//! never operate on, or write back, an explicitly indexed volume.
use super::*;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    sync::{Arc, Mutex, OnceLock, Weak},
};

type Trees = BTreeMap<(String, u64), Weak<Catalog>>;
fn snapshot(job: &Job, stamp: u64) -> Result<Arc<Catalog>> {
    static OPEN: OnceLock<Mutex<Trees>> = OnceLock::new();
    let mut open = OPEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = (job.target.key.clone(), stamp);
    if let Some(c) = open.get(&key).and_then(Weak::upgrade) {
        return Ok(c);
    }
    open.retain(|_, entry| entry.strong_count() > 0);
    let target = &job.target;
    ensure!(target.current().is_some(), "Volume disconnected");
    let file = cache::private(&name(&target.key, "zst"), OFlags::RDONLY)?;
    let tree = Arc::new(Catalog::read(file, &target.root)?);
    open.insert(key, Arc::downgrade(&tree));
    Ok(tree)
}
#[derive(Default)]
pub struct Library(Vec<(Target, Arc<Catalog>)>);
#[derive(Default)]
struct Point {
    source: Option<usize>,
    children: BTreeMap<OsString, Point>,
}
impl Library {
    pub fn open(jobs: &[Job]) -> Self {
        Self(
            jobs.iter()
                .filter_map(|j| Some((j.target.clone(), snapshot(j, j.published?).ok()?)))
                .collect(),
        )
    }
    pub fn combine(&self, base: Arc<Catalog>) -> Result<Arc<Catalog>> {
        if self.0.is_empty() || !base.volumes.is_empty() {
            return Ok(base);
        }
        let mut plan = Point::default();
        let mut overlay = Overlay::new(base.clone());
        let mut targets = Vec::new();
        let mut skipped = base.skipped;
        for (target, index) in &self.0 {
            let Ok(relative) = target.root.strip_prefix(&base.root) else {
                continue;
            };
            let mut at = &mut plan;
            for name in relative.iter() {
                at = at.children.entry(name.to_owned()).or_default();
            }
            if at.source.is_some() {
                continue;
            }
            skipped = skipped.saturating_add(index.skipped);
            overlay.sources.push(index.clone());
            targets.push(target);
            at.source = Some(overlay.sources.len());
        }
        if targets.is_empty() {
            return Ok(base);
        }
        let mut out = Catalog {
            root: base.root.clone(),
            mounts: base.mounts.clone(),
            overlay: Some(overlay),
            skipped,
            ..Default::default()
        };
        graft(&mut out, &targets, plan, Some((0, base, 0)), 0, b"")?;
        out.volumes
            .sort_by_key(|(t, _)| std::cmp::Reverse(t.root.as_os_str().len()));
        Ok(Arc::new(out))
    }
}
type Branch = (usize, Arc<Catalog>, usize);
fn graft(
    out: &mut Catalog,
    targets: &[&Target],
    mut plan: Point,
    mut src: Option<Branch>,
    parent: usize,
    name: &[u8],
) -> Result<usize> {
    if let Some(slot) = plan.source {
        let origin = &out.overlay.as_ref().unwrap().sources[slot - 1];
        src = Some((slot, origin.clone(), 0));
    }
    out.reserve(1, name.len())?;
    let id = out.push(parent, name, 0, 0, true);
    let mut size = 0u64;
    let mut disk = 0u64;
    if let Some((origin, source, old)) = src.filter(|(_, c, i)| c.record(*i).dir()) {
        (size, disk) = source.sizes(old);
        let mut first = old + 1;
        let end = source.record(old).end();
        if source.record(old).linked() {
            out.mark_linked(id);
        }
        let mut pos = first;
        while pos < end && !plan.children.is_empty() {
            let next = source.after(pos);
            if let Some(nested) = plan.children.remove(source.name(pos)) {
                let at = out.len();
                out.overlay
                    .as_mut()
                    .unwrap()
                    .from_tree(origin, at, first, pos - first, id)?;
                let (s, d) = source.sizes(pos);
                let new = graft(
                    out,
                    targets,
                    nested,
                    Some((origin, source.clone(), pos)),
                    id,
                    source.name(pos).as_bytes(),
                )?;
                let (a, b) = out.sizes(new);
                size = size.saturating_sub(s).saturating_add(a);
                disk = disk.saturating_sub(d).saturating_add(b);
                first = next;
            }
            pos = next;
        }
        let at = out.len();
        out.overlay
            .as_mut()
            .unwrap()
            .from_tree(origin, at, first, end - first, id)?;
    }
    for (part, point) in plan.children {
        let child = graft(out, targets, point, None, id, part.as_bytes())?;
        let (s, d) = out.sizes(child);
        size = size.saturating_add(s);
        disk = disk.saturating_add(d);
    }
    let local = out.local_row(id);
    out.rows[local].extent = out.len() as u32;
    out.rows[local].store_size(size, disk, &mut out.large);
    if let Some(slot) = plan.source {
        out.volumes.push((targets[slot - 1].clone(), id..out.len()));
    }
    Ok(id)
}

impl Catalog {
    pub fn system_tree(self: &Arc<Self>) -> Arc<Self> {
        if !self.volumes.is_empty()
            && let Some(o) = &self.overlay
        {
            o.base.clone()
        } else {
            self.clone()
        }
    }
    pub(in crate::catalog) fn on_manual_volume(&self, id: usize) -> bool {
        self.volumes.iter().any(|(_, range)| range.contains(&id))
    }
    pub fn resolve_item(&self, path: PathBuf) -> Result<crate::Entry> {
        self.resolve_under(&Self::open_root(&self.root)?, path)
    }
    pub(in crate::catalog) fn resolve_under(
        &self,
        dir: &rustix::fd::OwnedFd,
        path: PathBuf,
    ) -> Result<crate::Entry> {
        for (t, _) in &self.volumes {
            if path.starts_with(&t.root) {
                let pin = t.pin()?;
                if path == t.root {
                    let meta = fs::File::from(pin).metadata()?;
                    return Ok(crate::Entry::from_metadata(path, Some(meta), false));
                }
                return Self::resolve_in(&t.root, &pin, path, &Mounts::default());
            }
        }
        Self::resolve_in(&self.root, dir, path, &self.mounts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::changes::Changes;
    #[test]
    fn merge_live_local_rows_and_nested_snapshots_without_copy_or_content_reads() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir_all(root.join("media/older"))?;
        fs::write(root.join("local"), b"first")?;
        let base = Arc::new(Catalog::scan(root, &AtomicUsize::default(), || true)?);
        fs::write(root.join("new"), b"addition")?;
        let mut edits = Changes::default();
        edits.mark(Path::new("new"), false);
        let base = Arc::new(base.edit(&edits, &|| true)?);
        let mut lib = Library::default();
        for (path, contents) in [
            ("media/usb", "archive"),
            ("media/usb/nested", "inside"),
            ("elsewhere/missing/path", "backup"),
        ] {
            let p = root.join(path);
            fs::create_dir_all(p.join("stuff"))?;
            fs::write(p.join("stuff").join(contents), [4u8; 7000])?;
            lib.0.push((
                Target::for_test(p.clone()),
                Arc::new(Catalog::scan(&p, &AtomicUsize::default(), || true)?),
            ));
        }
        let joined = lib.combine(base.clone())?;
        let direct = Catalog::scan(root, &AtomicUsize::default(), || true)?;
        assert!(Arc::ptr_eq(&joined.system_tree(), &base));
        assert_eq!(joined.len(), direct.len());
        assert_eq!(joined.bytes(0, false), direct.bytes(0, false));
        assert!(joined.rows.len() < joined.len());
        for i in 0..direct.len() {
            let p = direct.path(i);
            let j = joined.locate(&p).unwrap();
            assert_eq!(joined.path(j), p);
            assert_eq!(joined.record(j).count(j), direct.record(i).count(i));
            assert_eq!(joined.bytes(j, false), direct.bytes(i, false));
        }
        let q = Query {
            recursive: true,
            ..Default::default()
        };
        let (content, _) = joined.content_plan(&q, true, || true);
        assert_eq!(content.len(), 2);
        assert_eq!(joined.candidates(&q, 1, || true)?.len(), 0);
        let q = Query {
            recursive: true,
            text: "inside".into(),
            ..Default::default()
        };
        assert_eq!(joined.display(&q, || true).len(), 1);
        Ok(())
    }
}
