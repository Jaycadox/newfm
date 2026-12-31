//! Small streaming libarchive binding. Only explicitly selected, in-process
//! filters are enabled. The library never chooses an output path or opens it.
use super::*;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::fd::AsRawFd,
    ptr,
    sync::OnceLock,
};
type A = *mut c_void;
type Str = *const c_char;
macro_rules! bindings {
    ($( $name:ident ($($arg:ty),*) -> $ret:ty; )*) => {
        struct Api {
            $( $name: unsafe extern "C" fn($($arg),*) -> $ret, )*
            _library:libloading::Library,
        }
        impl Api {
            fn get()->Result<&'static Self>{
                static LIB:OnceLock<Result<Api,String>>=OnceLock::new();
                LIB.get_or_init(||unsafe{
                    let l=libloading::Library::new("libarchive.so.13").map_err(|_|"Install libarchive for archive browsing".to_string())?;
                    Ok(Api{
                        $($name:*l.get(concat!("archive_",stringify!($name),"\0").as_bytes()).map_err(|e|e.to_string())?,)*
                        _library:l
                    })
                }).as_ref().map_err(|s|anyhow::anyhow!("{s}"))
            }
        }
    }
}
bindings! {
    error_string(A)->Str;
    read_new()->A;
    read_free(A)->c_int;
    read_support_format_all(A)->c_int;
    read_support_filter_gzip(A)->c_int;
    read_support_filter_bzip2(A)->c_int;
    read_support_filter_xz(A)->c_int;
    read_support_filter_lzma(A)->c_int;
    read_support_filter_zstd(A)->c_int;
    read_support_filter_lz4(A)->c_int;
    read_add_passphrase(A,Str)->c_int;
    read_open_fd(A,c_int,usize)->c_int;
    read_next_header(A,*mut A)->c_int;
    read_data(A,A,usize)->isize;
    entry_pathname(A)->Str;
    entry_filetype(A)->u32;
    entry_hardlink(A)->Str;
    entry_perm(A)->u32;
    entry_mtime(A)->i64;
    entry_size(A)->i64;
    entry_is_encrypted(A)->c_int;
    write_new()->A;
    write_free(A)->c_int;
    write_close(A)->c_int;
    write_set_format_zip(A)->c_int;

    write_set_format_pax_restricted(A)->c_int;
    write_add_filter_gzip(A)->c_int;
    write_add_filter_xz(A)->c_int;
    write_add_filter_bzip2(A)->c_int;
    write_add_filter_zstd(A)->c_int;
    write_set_options(A,Str)->c_int;
    write_set_passphrase(A,Str)->c_int;
    write_open_fd(A,c_int)->c_int;
    write_header(A,A)->c_int;
    write_data(A,*const c_void,usize)->isize;
    write_finish_entry(A)->c_int;
    entry_new()->A;
    entry_free(A)->();
    entry_set_pathname(A,Str)->();
    entry_set_filetype(A,u32)->();
    entry_set_perm(A,u32)->();
    entry_set_size(A,i64)->();
    entry_set_mtime(A,i64,i64)->();
}
// libarchive converts PAX and ZIP names using the calling thread's C
// locale. Rust processes can still be in the ASCII C locale on UTF-8 hosts.
// Scope the switch to synchronous codec work, never the process or UI.
struct Utf8Locale {
    previous: libc::locale_t,
    current: libc::locale_t,
}
impl Utf8Locale {
    fn enter() -> Result<Self> {
        unsafe {
            let current =
                libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), ptr::null_mut());
            ensure!(!current.is_null(), "UTF-8 locale unavailable");
            let previous = libc::uselocale(current);
            if previous.is_null() {
                libc::freelocale(current);
                anyhow::bail!("Cannot select UTF-8 locale");
            }
            Ok(Self { previous, current })
        }
    }
}
impl Drop for Utf8Locale {
    fn drop(&mut self) {
        unsafe {
            libc::uselocale(self.previous);
            libc::freelocale(self.current);
        }
    }
}
pub(super) struct Stream {
    api: &'static Api,
    raw: A,
    writing: bool,
    _file: File,
    _locale: Utf8Locale,
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            if self.writing {
                (self.api.write_free)(self.raw);
            } else {
                (self.api.read_free)(self.raw);
            }
        }
    }
}
impl Stream {
    fn new(file: File, writing: bool) -> Result<Self> {
        let api = Api::get()?;
        let locale = Utf8Locale::enter()?;
        let raw = unsafe {
            if writing {
                (api.write_new)()
            } else {
                (api.read_new)()
            }
        };
        ensure!(!raw.is_null(), "Cannot allocate archive stream");
        Ok(Self {
            api,
            raw,
            writing,
            _file: file,
            _locale: locale,
        })
    }
    fn error(&self) -> String {
        let s = unsafe { (self.api.error_string)(self.raw) };
        if s.is_null() {
            "Archive operation failed".into()
        } else {
            unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
        }
    }
    fn check(&self, r: c_int) -> Result<()> {
        ensure!(r == 0, "{}", self.error());
        Ok(())
    }
    fn password(&self, key: &str) -> Result<()> {
        if !key.is_empty() {
            let mut bytes = zeroize::Zeroizing::new(key.as_bytes().to_vec());
            bytes.push(0);
            let pass = CStr::from_bytes_with_nul(&bytes)?;
            let set = if self.writing {
                self.api.write_set_passphrase
            } else {
                self.api.read_add_passphrase
            };
            self.check(unsafe { set(self.raw, pass.as_ptr()) })?;
        }
        Ok(())
    }
}
pub(super) struct Reader(Stream);
impl Reader {
    pub fn open(path: &Path, key: &str) -> Result<Self> {
        let s = Stream::new(File::open(path)?, false)?;
        let a = s.api;
        unsafe {
            s.check((a.read_support_format_all)(s.raw))?;
            for enable in [
                a.read_support_filter_gzip,
                a.read_support_filter_bzip2,
                a.read_support_filter_xz,
                a.read_support_filter_lzma,
                a.read_support_filter_zstd,
                a.read_support_filter_lz4,
            ] {
                (enable)(s.raw);
            }
            s.password(key)?;
            s.check((a.read_open_fd)(s.raw, s._file.as_raw_fd(), 256 * 1024))?;
        }
        Ok(Self(s))
    }
    pub fn next(&mut self) -> Result<Option<Member>> {
        let s = &self.0;
        let a = s.api;
        loop {
            unsafe {
                let mut e = ptr::null_mut();
                let r = (a.read_next_header)(s.raw, &mut e);
                if r == 1 {
                    return Ok(None);
                }
                s.check(r)?;
                let name = (a.entry_pathname)(e);
                ensure!(!name.is_null(), "Missing archive path");
                let name = CStr::from_ptr(name)
                    .to_str()
                    .context("Unsupported archive filename encoding")?;
                let dir = (a.entry_filetype)(e) == 0o040000;
                if dir && matches!(name, "." | "./") {
                    continue;
                }
                let path = safe_path(name)?;
                let special =
                    !(a.entry_hardlink)(e).is_null() || (!dir && (a.entry_filetype)(e) != 0o100000);
                let size = (a.entry_size)(e);
                ensure!(size >= 0, "Invalid size");
                return Ok(Some(Member {
                    path,
                    dir,
                    special,
                    size: if dir { 0 } else { size as u64 },
                    mode: (a.entry_perm)(e) & 0o777,
                    mtime: (a.entry_mtime)(e),
                    encrypted: (a.entry_is_encrypted)(e) != 0,
                }));
            }
        }
    }
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = unsafe { (self.0.api.read_data)(self.0.raw, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            return Err(std::io::Error::other(self.0.error()));
        }
        Ok(n as usize)
    }
}
pub(super) enum Writer {
    Native(Stream),
    Seven(Box<sevenz_rust2::ArchiveWriter<File>>),
}
impl Writer {
    pub fn new(file: &File, format: Format, key: &str, opts: Options) -> Result<Self> {
        if format == Format::Seven {
            return Ok(Self::Seven(Box::new(seven::writer(file, key, opts)?)));
        }
        let s = Stream::new(file.try_clone()?, true)?;
        let a = s.api;
        unsafe {
            match format {
                Format::Zip => s.check((a.write_set_format_zip)(s.raw))?,

                _ => s.check((a.write_set_format_pax_restricted)(s.raw))?,
            }
            let filter = match format {
                Format::Gzip => Some(a.write_add_filter_gzip),
                Format::Xz => Some(a.write_add_filter_xz),
                Format::Zstd => Some(a.write_add_filter_zstd),
                Format::Bzip => Some(a.write_add_filter_bzip2),
                _ => None,
            };
            if let Some(filter) = filter {
                s.check(filter(s.raw))?
            }
            if format != Format::Tar {
                let module = match format {
                    Format::Zip => "zip",
                    Format::Gzip => "gzip",
                    Format::Xz => "xz",
                    Format::Zstd => "zstd",
                    Format::Bzip => "bzip2",
                    _ => unreachable!(),
                };
                let mut settings = format!("{module}:compression-level={}", opts.level(format));
                if matches!(format, Format::Zstd | Format::Xz) {
                    settings.push_str(&format!(",{module}:threads={}", opts.threads));
                }
                let options = CString::new(settings)?;
                s.check((a.write_set_options)(s.raw, options.as_ptr()))?;
            }
            if !key.is_empty() {
                ensure!(format == Format::Zip, "Choose ZIP for AES encryption");
                s.password(key)?;
                s.check((a.write_set_options)(
                    s.raw,
                    c"zip:encryption=aes256".as_ptr(),
                ))?;
            }
            s.check((a.write_open_fd)(s.raw, file.as_raw_fd()))?;
        }
        Ok(Self::Native(s))
    }
    pub fn member(
        &mut self,
        m: &Member,
        src: &mut dyn Read,
        p: &Progress,
        buf: &mut [u8],
    ) -> Result<()> {
        let s = match self {
            Self::Native(s) => s,
            Self::Seven(w) => return seven::write(w, m, src, p),
        };
        let a = s.api;
        let name = CString::new(m.path.as_os_str().as_encoded_bytes())?;
        unsafe {
            let e = (a.entry_new)();
            ensure!(!e.is_null(), "Cannot allocate archive entry");
            (a.entry_set_pathname)(e, name.as_ptr());
            (a.entry_set_filetype)(e, if m.dir { 0o040000 } else { 0o100000 });
            (a.entry_set_perm)(e, m.mode);
            (a.entry_set_size)(e, m.size as i64);
            (a.entry_set_mtime)(e, m.mtime, 0);
            let r = (a.write_header)(s.raw, e);
            (a.entry_free)(e);
            s.check(r)?;
            if !m.dir {
                stream(m, src, buf, p, |data| {
                    let n = (a.write_data)(s.raw, data.as_ptr().cast(), data.len());
                    ensure!(n == data.len() as isize, "{}", s.error());
                    Ok(())
                })?;
            }
            s.check((a.write_finish_entry)(s.raw))?;
        }
        p.item_done();
        Ok(())
    }
    pub fn finish(self) -> Result<()> {
        match self {
            Self::Native(s) => s.check(unsafe { (s.api.write_close)(s.raw) }),
            Self::Seven(w) => {
                w.finish()?;
                Ok(())
            }
        }
    }
}
