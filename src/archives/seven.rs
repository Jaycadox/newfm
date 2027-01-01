//! 7-Zip data and header encryption are not available through libarchive.
use super::*;
use sevenz_rust2::{
    ArchiveEntry, ArchiveReader, ArchiveWriter, EntryDecision, Password,
    encoder_options::{AesEncoderOptions, Lzma2Options},
};

fn meta(e: &ArchiveEntry) -> Result<Member> {
    let kind = (e.windows_attributes >> 16) & 0o170000;
    let time: std::time::SystemTime = e.last_modified_date.into();
    Ok(Member {
        path: safe_path(&e.name)?,
        dir: e.is_directory,
        mtime: time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64,
        special: e.is_anti_item || !matches!(kind, 0 | 0o100000 | 0o040000),
        mode: (e.windows_attributes >> 16) & 0o777,
        size: e.size,
        encrypted: false,
    })
}
pub(super) fn visit(
    path: &Path,
    key: &str,
    list: bool,
    mut visit: impl FnMut(Member, &mut dyn Read) -> Result<bool>,
) -> Result<()> {
    let mut reader =
        ArchiveReader::new_with_memory_limit(File::open(path)?, Password::from(key), 128 * 1024)
            .context(if key.is_empty() {
                "Could not read the 7z header. This archive may require a password."
            } else {
                "Check the archive password"
            })?;
    if list {
        for (i, e) in reader.archive().files.iter().enumerate() {
            ensure!(
                !key.is_empty() || !reader.archive().is_file_encrypted(i),
                "Password required"
            );
            visit(meta(e)?, &mut std::io::empty())?;
        }
    } else {
        reader.for_each_entries_with_decision(|e, src| {
            let next = meta(e)
                .and_then(|entry| visit(entry, src))
                .map_err(std::io::Error::other)?;
            Ok(if next {
                EntryDecision::Continue
            } else {
                EntryDecision::Stop
            })
        })?;
    }
    Ok(())
}
pub(super) fn writer(file: &File, key: &str, o: Options) -> Result<ArchiveWriter<File>> {
    let mut w = ArchiveWriter::new(file.try_clone()?)?;
    let mut lz = Lzma2Options::from_level(o.level(Format::Seven));
    lz.set_dictionary_size(o.dictionary << 20);
    let mut methods = vec![];
    if !key.is_empty() {
        methods.push(AesEncoderOptions::new(Password::from(key)).into());
    }
    methods.push(lz.into());
    w.set_content_methods(methods);
    w.set_encrypt_header(o.hide_names);
    Ok(w)
}
struct Meter<'a>(&'a mut dyn Read, &'a Progress);
impl Read for Meter<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.1.check().map_err(std::io::Error::other)?;
        let n = self.0.read(b)?;
        self.1.advance(n);
        Ok(n)
    }
}
pub(super) fn write(
    w: &mut ArchiveWriter<File>,
    m: &Member,
    src: &mut dyn Read,
    p: &Progress,
) -> Result<()> {
    let name = m.path.to_str().context("Invalid path")?;
    let mut e = if m.dir {
        ArchiveEntry::new_directory(name)
    } else {
        ArchiveEntry::new_file(name)
    };
    if m.mtime > 0
        && let Some(time) = UNIX_EPOCH.checked_add(Duration::from_secs(m.mtime as u64))
        && let Ok(time) = time.try_into()
    {
        e.has_last_modified_date = true;
        e.last_modified_date = time;
    }
    e.has_windows_attributes = true;
    e.windows_attributes = ((m.mode | if m.dir { 0o040000 } else { 0o100000 }) << 16)
        | if m.dir { 0x8010 } else { 0x8020 };
    let entry = w.push_archive_entry(e, (!m.dir).then_some(Meter(src, p)))?;
    ensure!(entry.size == m.size, "File size changed");
    p.item_done();
    Ok(())
}
