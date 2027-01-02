//! Keep what a window is using, not what it took to open one.
//!
//! Starting a renderer runs hundreds of megabytes of driver and compiler
//! code exactly once. Those pages come from files, so the kernel can hand
//! them back at any time, but they stay charged to this process until
//! something asks. Released pages come back from the page cache on use.
use super::{App, Context, Duration, Window};

/// Call before the first worker starts.
pub fn configure() {
    // By default each thread gets its own heap and keeps its high-water mark.
    // A large freed listing also raises the limit for returning the next one.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 4);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 512 << 10);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 1 << 20);
    }
}

unsafe extern "C" fn release_module(
    info: *mut libc::dl_phdr_info,
    _: libc::size_t,
    released: *mut libc::c_void,
) -> libc::c_int {
    let info = unsafe { &*info };
    if info.dlpi_phdr.is_null() {
        return 0;
    }
    let headers =
        unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
    let base = info.dlpi_addr as usize;
    // Relocated code is private data, even in a segment marked read-only.
    let relocated_text = headers
        .iter()
        .find(|h| h.p_type == libc::PT_DYNAMIC)
        .is_some_and(|h| {
            let mut entry = (base + h.p_vaddr as usize) as *const [usize; 2];
            loop {
                match unsafe { *entry } {
                    [0, _] => break false,
                    // DT_TEXTREL, and DF_TEXTREL in DT_FLAGS.
                    [22, _] => break true,
                    [30, flags] if flags & 4 != 0 => break true,
                    _ => entry = unsafe { entry.add(1) },
                }
            }
        });
    // The vDSO has no file behind it.
    if relocated_text || unsafe { libc::getauxval(libc::AT_SYSINFO_EHDR) } as usize == base {
        return 0;
    }
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    for h in headers
        .iter()
        .filter(|h| h.p_type == libc::PT_LOAD && h.p_flags & libc::PF_W == 0)
    {
        let start = (base + h.p_vaddr as usize).next_multiple_of(page);
        let end = (base + (h.p_vaddr + h.p_filesz) as usize) / page * page;
        if end > start
            && unsafe { libc::madvise(start as *mut _, end - start, libc::MADV_DONTNEED) } == 0
        {
            unsafe { *released.cast::<usize>() += end - start };
        }
    }
    0
}

/// Return freed heap pages and unmodified program pages. A segment the linker
/// never writes to holds nothing that isn't in its file.
pub fn release() {
    let started = std::time::Instant::now();
    let mut mapped = 0usize;
    unsafe {
        libc::malloc_trim(0);
        libc::dl_iterate_phdr(Some(release_module), (&raw mut mapped).cast());
    }
    if std::env::var_os("NEWFM_TIMING").is_some() {
        eprintln!(
            "NewFM released memory: {} MiB mapped, {:?}",
            mapped >> 20,
            started.elapsed()
        );
    }
}

/// Settle once a startup burst is over, off the UI thread.
pub fn settle(after: Duration, cx: &App) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            executor.timer(after).await;
            release();
        })
        .detach();
}

/// Settle again each time a window has been left in the background.
#[derive(Default)]
pub struct Background(Option<gpui::Task<()>>);
impl Background {
    pub fn changed<T: 'static>(&mut self, w: &Window, cx: &Context<T>) {
        self.0 = (!w.is_window_active()).then(|| {
            let executor = cx.background_executor().clone();
            cx.background_executor().spawn(async move {
                executor.timer(Duration::from_secs(20)).await;
                release();
            })
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn released_code_and_constants_are_still_there() {
        static TABLE: [u64; 4096] = {
            let mut table = [0; 4096];
            let mut i = 0;
            while i < table.len() {
                table[i] = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                i += 1;
            }
            table
        };
        let names: Vec<&str> = vec!["relocated", "pointers", "survive"];
        let before = blake3::hash(bytemuck::cast_slice(&TABLE));
        for _ in 0..3 {
            super::release();
            assert_eq!(blake3::hash(bytemuck::cast_slice(&TABLE)), before);
            assert_eq!(names.concat(), "relocatedpointerssurvive");
            assert_eq!(std::thread::spawn(|| 2 + 2).join().unwrap(), 4);
        }
    }
}
