//! Render one page at a time. A multi-page export publishes one complete
//! directory with a single no-replace rename. Cancellation drops the staging directory.
use super::*;
use std::os::unix::fs::MetadataExt;
#[derive(Debug)]
pub struct Pages {
    spans: Vec<(u32, u32)>,
    pub len: u32,
}
impl Pages {
    pub fn first(&self) -> u32 {
        self.spans[0].0
    }
    pub fn last(&self) -> u32 {
        self.spans.last().unwrap().1
    }
    fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.spans.iter().flat_map(|&(first, last)| first..=last)
    }
}

const MAX_PAGES: u32 = 10_000;

pub fn pages(text: &str, total: u32) -> Result<Pages> {
    ensure!(total > 0, "This document has no pages");
    let text = text.trim();
    ensure!(text.len() <= 4096, "Page selection is too long");
    let number = |s: &str| -> Result<u32> {
        let n = s
            .trim()
            .parse::<u32>()
            .context("Use pages like 1, 3–6, 9")?;
        ensure!((1..=total).contains(&n), "Choose a page from 1 to {total}");
        Ok(n)
    };
    let mut spans = Vec::new();
    for part in text.split(',').map(str::trim) {
        let (a, b) = if part == "*" || part.eq_ignore_ascii_case("all") {
            (1, total)
        } else if let Some((first, last)) = part.split_once(['-', '–']) {
            let first = number(first)?;
            (
                first,
                if last.trim().is_empty() {
                    total
                } else {
                    number(last)?
                },
            )
        } else {
            let page = number(part)?;
            (page, page)
        };
        ensure!(a <= b, "Page ranges must be in ascending order");
        spans.push((a, b));
    }
    // The live summary never expands "all" into thousands of integers.
    spans.sort_unstable();
    let mut merged = Vec::<(u32, u32)>::new();
    for (a, b) in spans {
        if let Some((_, end)) = merged.last_mut()
            && a <= end.saturating_add(1)
        {
            *end = (*end).max(b);
        } else {
            merged.push((a, b));
        }
    }
    let len = merged.iter().map(|&(a, b)| b - a + 1).sum::<u32>();
    ensure!(len <= MAX_PAGES, "Export up to {MAX_PAGES} pages at a time");
    Ok(Pages { spans: merged, len })
}

pub fn folder(input: &Path) -> PathBuf {
    let mut name = input.file_stem().unwrap_or_default().to_os_string();
    name.push(" (pages)");
    input.with_file_name(name)
}

pub(super) fn images(
    input: &Path,
    temp: &Path,
    opts: &Options,
    progress: &Progress,
) -> Result<u64> {
    let edge = opts.width.unwrap_or(2048);
    ensure!(
        (1..=4096).contains(&edge),
        "Use a long edge of 1 to 4096 pixels"
    );
    let identity = || -> Result<_> {
        let m = input.symlink_metadata()?;
        ensure!(m.is_file(), "Choose a regular PDF file");
        Ok((m.dev(), m.ino(), crate::files::stamp(&m)))
    };
    let original = identity()?;
    let mut document = media::pdf::Document::open(input).context("Cannot open this PDF")?;
    let ids = pages(&opts.pages, document.pages())?;
    let multiple = opts.page_folder;
    ensure!(
        multiple || ids.len as usize == 1,
        "Choose one page or switch to a range"
    );
    if multiple {
        fs::create_dir(temp)?;
    }
    let width = document.pages().to_string().len().max(3);
    let mut image_options = opts.clone();
    // PDF rendering already set the long edge. No second resample.
    image_options.width = None;
    let mut bytes = 0;
    for (i, page) in ids.iter().enumerate() {
        progress.check()?;
        let output = if multiple {
            temp.join(format!("{page:0width$}.{}", opts.format))
        } else {
            temp.to_owned()
        };
        let current = progress.step(
            if ids.len == document.pages() {
                format!("Page {page} of {}", ids.len)
            } else if ids.len == 1 {
                format!("Page {page}")
            } else {
                format!("Page {page}  ·  {} of {}", i + 1, ids.len)
            },
            i,
            ids.len as usize,
        );
        current.set("Rendering", 0.01);
        let image = document
            .render(page, edge)
            .with_context(|| format!("Cannot render PDF page {page}"))?;
        images::export(input, &output, &image_options, &current, Some(image))
            .with_context(|| format!("Cannot encode page {page}"))?;
        let file = fs::File::open(&output)?;
        let n = file.metadata()?.len();
        ensure!(n > 0, "No output for page {page}");
        ensure!(
            opts.limit.is_none_or(|limit| n <= limit),
            "Page {page} exceeds the size target"
        );
        bytes += n;
        if multiple {
            current.set("Flushing", 0.96);
            file.sync_all()?;
        }
    }
    ensure!(
        identity()? == original,
        "The PDF changed during export. Try again."
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_sets_are_sorted_unique_bounded_and_one_based() {
        let selected = |text, n| pages(text, n).unwrap().iter().collect::<Vec<_>>();
        assert_eq!(
            selected("3 - 5,1,3,7–8, 10-", 11),
            [1, 3, 4, 5, 7, 8, 10, 11]
        );
        assert_eq!(selected("all", 3), [1, 2, 3]);
        assert_eq!(selected("*", 2), [1, 2]);
        for s in ["0", "-2", "1-3,", "", "5-2", "12", "1--3", "3-A"] {
            assert!(pages(s, 11).is_err(), "{s}");
        }
        assert!(pages("all", 10_000_000).is_err());
        assert!(pages("1-9999999", 10_000_000).is_err());
        assert!(pages("1", 0).is_err());
        assert_eq!(
            folder(Path::new("/tmp/one.two.pdf")),
            Path::new("/tmp/one.two (pages)")
        );
    }
}
