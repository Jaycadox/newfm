//! Native distributions are still two ordinary executables. The same
//! components live as files inside the AppImage, where the kernel can map
//! their pages straight from the mount. See packaging/modules.
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::FileExt,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Host {
    pub compatibility: [u8; 32],
    // The resident bootstrap owns all descriptors for the process lifetime.
    pub publish: extern "C" fn(i32, i32),
}

pub struct Bundle {
    pub compatibility: [u8; 32],
    pub lengths: [u64; 3],
    pub offset: u64,
}

const FOOTER: u64 = 64;
impl Bundle {
    pub fn read(program: &File) -> Result<Self> {
        let len = program.metadata()?.len();
        let end = len.checked_sub(FOOTER).context("Incomplete executable")?;
        let mut buf = [0; FOOTER as usize];
        program.read_exact_at(&mut buf, end)?;
        Self::decode(buf, end)
    }
    pub fn decode(buf: [u8; 64], end: u64) -> Result<Self> {
        ensure!(&buf[..8] == b"NFMwin1\0", "Missing runtime components");
        let lengths = [8, 16, 24].map(|i| u64::from_le_bytes(buf[i..i + 8].try_into().unwrap()));
        ensure!(
            lengths.iter().all(|n| (1..=160 << 20).contains(n)) || lengths == [0; 3],
            "Invalid runtime sizes"
        );
        let offset = end
            .checked_sub(lengths.iter().sum())
            .context("Truncated runtime")?;
        ensure!(offset > 0, "Missing runtime host");
        Ok(Self {
            compatibility: buf[32..].try_into().unwrap(),
            lengths,
            offset,
        })
    }
    pub fn embedded(&self) -> bool {
        self.lengths != [0; 3]
    }
    pub fn open(&self, program: &File, index: usize) -> Result<File> {
        let count = self.lengths[index];
        if !self.embedded() {
            let path = std::env::current_exe()?;
            let dir = path
                .parent()
                .and_then(|p| p.parent())
                .context("Missing runtime")?;
            return Ok(File::open(
                dir.join("lib/newfm")
                    .join(["std.so", "display.so", "app.so"][index]),
            )?);
        }
        let mut source = program.try_clone()?;
        source.seek(SeekFrom::Start(
            self.offset + self.lengths[..index].iter().sum::<u64>(),
        ))?;
        sealed(&mut source.take(count), count)
    }
}

/// Resolve imports while failure is still recoverable, before handing the
/// window to code from a new generation.
pub fn load(file: &File) -> Result<libloading::Library> {
    use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
    use std::os::fd::AsRawFd;
    let path = format!("/proc/self/fd/{}", file.as_raw_fd());
    // SAFETY: callers supply a verified module of this release or a
    // compatible update. Hold both the file and library while in use.
    Ok(unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL)? }.into())
}

pub fn immutable(file: &File) -> bool {
    use rustix::fs::{SealFlags, fcntl_get_seals};
    fcntl_get_seals(file).is_ok_and(|flags| {
        flags.contains(SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)
    })
}

pub fn sealed(input: &mut impl Read, count: u64) -> Result<File> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let mut out = File::from(memfd_create(
        c"newfm",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    ensure!(io::copy(input, &mut out)? == count, "Truncated component");
    fcntl_add_seals(
        &out,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    Ok(out)
}
