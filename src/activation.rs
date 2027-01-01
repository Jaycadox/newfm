//! Shared by the tiny launch client and the full graphics process.
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            fs::MetadataExt,
            net::{SocketAddr, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::Duration,
};

// Never forward this capability to a standby renderer or store it in preferences.
pub fn allow_fixed_disks() -> bool {
    env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--allow-fixed-disks")
}

/// The only non-path requests accepted by standby are inert tool tabs.
/// This list deliberately excludes worker commands and --allow-fixed-disks.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum Tool {
    Search,
    Usage,
    Windows,
    Convert,
    Tasks,
    Services,
    Software,
    Media,
    // Only created by an explicit saved-connection action. Absent from
    // the launch protocol and the public list of applications.
    Remote,
}
impl Tool {
    pub const ALL: &'static [Self] = &[
        Self::Search,
        Self::Usage,
        Self::Windows,
        Self::Convert,
        Self::Tasks,
        Self::Services,
        Self::Software,
        Self::Media,
    ];
    pub fn application(self) -> bool {
        !matches!(self, Self::Media | Self::Convert | Self::Remote)
    }
    pub fn flag(self) -> &'static str {
        match self {
            Self::Search => "--search",
            Self::Usage => "--disk-usage",
            Self::Windows => "--wine",
            Self::Convert => "--convert",
            Self::Tasks => "--tasks",
            Self::Services => "--services",
            Self::Software => "--packages",
            Self::Media => "--boot-media",
            Self::Remote => "--remote-host",
        }
    }
    pub fn parse(arg: &std::ffi::OsStr) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| arg == t.flag())
    }
}

/// A normal launch always gets a new window. Explicit application and
/// workspace links may activate an existing, compatible window first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    New,
    Standalone,
    Workspace,
    Reveal,
}
impl Mode {
    pub fn parse(arg: &std::ffi::OsStr) -> Self {
        match arg.as_bytes() {
            b"--standalone" => Self::Standalone,
            b"--in-newfm" => Self::Workspace,
            b"--reveal" => Self::Reveal,
            _ => Self::New,
        }
    }
    fn flag(self) -> &'static str {
        match self {
            Self::New => "",
            Self::Standalone => "--standalone",
            Self::Workspace => "--in-newfm",
            Self::Reveal => "--reveal",
        }
    }
}

#[derive(Debug)]
pub struct Request {
    pub mode: Mode,
    pub tool: Option<Tool>,
    pub paths: Vec<PathBuf>,
}
impl Request {
    pub fn current() -> Self {
        let args = env::args_os().skip(1 + usize::from(allow_fixed_disks()));
        Self::arguments(args)
    }
    fn arguments(args: impl Iterator<Item = std::ffi::OsString>) -> Self {
        let mut args = args.peekable();
        let mode = args.peek().map_or(Mode::New, |s| Mode::parse(s));
        if mode != Mode::New {
            args.next();
        }
        let tool = args.peek().and_then(|s| Tool::parse(s));
        if tool.is_some() || args.peek().is_some_and(|s| s == "--") {
            args.next();
        }
        let mut paths: Vec<_> = args
            .take(if tool.is_some() { 1 } else { 2 })
            .filter_map(|p| std::path::absolute(p).ok())
            .collect();
        if paths.is_empty() && tool.is_none() {
            paths.push(env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from));
        }
        let mut request = Self { mode, tool, paths };
        if !request.valid() {
            request.mode = Mode::New;
        }
        request
    }
    pub fn valid(&self) -> bool {
        match self.mode {
            Mode::New => true,
            Mode::Standalone => self.tool.is_some_and(Tool::application) && self.paths.is_empty(),
            Mode::Workspace if self.tool.is_some() => {
                self.tool.is_some_and(Tool::application) && self.paths.is_empty()
            }
            Mode::Workspace | Mode::Reveal => self.tool.is_none() && self.paths.len() == 1,
        }
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.mode != Mode::New {
            bytes.extend_from_slice(self.mode.flag().as_bytes());
            bytes.push(0);
        }
        if let Some(t) = self.tool {
            bytes.extend_from_slice(t.flag().as_bytes());
            bytes.push(0);
        }
        for p in &self.paths {
            bytes.extend_from_slice(p.as_os_str().as_bytes());
            bytes.push(0);
        }
        bytes
    }
}

#[test]
fn tools_and_literal_flag_paths() {
    for &t in Tool::ALL {
        let request =
            Request::arguments([t.flag().into(), "/folder with spaces".into()].into_iter());
        assert_eq!(request.tool, Some(t));
        assert_eq!(request.paths, [Path::new("/folder with spaces")]);
    }
    let app = Request::arguments(["--standalone".into(), "--tasks".into()].into_iter());
    assert_eq!(app.mode, Mode::Standalone);
    assert_eq!(app.tool, Some(Tool::Tasks));
    for target in ["--boot-media", "--convert", "--allow-fixed-disks"] {
        let req = Request::arguments(["--standalone".into(), target.into()].into_iter());
        assert_eq!(req.mode, Mode::New);
    }
    let literal = Request::arguments(["--".into(), "--search".into()].into_iter());
    assert_eq!(literal.tool, None);
    assert!(literal.paths[0].ends_with("--search"));
    assert_eq!(Tool::parse("--allow-fixed-disks".as_ref()), None);
}

pub const SESSION_KEYS: &[&str] = &[
    "HOME",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "SSH_AUTH_SOCK",
    "FONTCONFIG_FILE",
    "GPUI_X11_SCALE_FACTOR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "PATH",
    "SHELL",
    "LANG",
    "LC_ALL",
    "TZ",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "DRI_PRIME",
    "__NV_PRIME_RENDER_OFFLOAD",
    "__GLX_VENDOR_LIBRARY_NAME",
    "NEWFM_SYSTEM_GPU",
    "GPUI_DEVICE_ID",
    "DBUS_SESSION_BUS_ADDRESS",
];

// A new AppImage mount has a different inode and path on every launch.
// Use the outer file only when this process actually runs inside that image.
// A native NewFM started from another AppImage can inherit both variables.
pub fn image_file() -> Option<PathBuf> {
    let root = PathBuf::from(env::var_os("APPDIR")?);
    let image = PathBuf::from(env::var_os("APPIMAGE")?);
    (image.is_absolute() && env::current_exe().ok()?.parent()? == root.join("usr/bin"))
        .then_some(image)
}

pub fn session_value(key: &str) -> Option<std::ffi::OsString> {
    match key {
        "PATH" if image_file().is_some() => {
            env::var_os("NEWFM_HOST_PATH").or_else(|| env::var_os(key))
        }
        "FONTCONFIG_FILE" if image_file().is_some() => env::var_os("NEWFM_HOST_FONTS"),
        _ => env::var_os(key),
    }
}

const HANDSHAKE: Duration = Duration::from_millis(300);

pub fn endpoint(exe: &Path) -> Option<SocketAddr> {
    endpoint_for(image_file().as_deref().unwrap_or(exe))
}

/// A retained window can keep resources from its original AppImage
/// mount after the active installation moved to another path.
pub fn endpoint_for(program: &Path) -> Option<SocketAddr> {
    if allow_fixed_disks()
        || ["NEWFM_NO_STANDBY", "WAYLAND_SOCKET", "GPUI_HEADLESS"]
            .iter()
            .any(|k| env::var_os(k).is_some())
    {
        return None;
    }
    let display = if let Some(name) = env::var_os("WAYLAND_DISPLAY").filter(|n| !n.is_empty()) {
        PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join(name)
    } else {
        let display = env::var("DISPLAY").ok()?;
        let number: u32 = display.strip_prefix(':')?.split('.').next()?.parse().ok()?;
        PathBuf::from(format!("/tmp/.X11-unix/X{number}"))
    };
    let mut digest = blake3::Hasher::new();
    let binary = fs::metadata(program).ok()?;
    let display = fs::metadata(display).ok()?;
    // The compositor may adjust X socket permissions while clients connect.
    // A chmod changes ctime but does not replace the display.
    digest
        .update(&binary.dev().to_le_bytes())
        .update(&binary.ino().to_le_bytes())
        .update(&binary.ctime().to_le_bytes())
        .update(&binary.ctime_nsec().to_le_bytes())
        .update(&display.dev().to_le_bytes())
        .update(&display.ino().to_le_bytes());
    // Isolate sessions, GPU overrides, shells and configuration roots.
    for &key in SESSION_KEYS {
        digest
            .update(session_value(key).unwrap_or_default().as_bytes())
            .update(&[0]);
    }
    SocketAddr::from_abstract_name(
        format!(
            "newfm-{}-{}",
            rustix::process::getuid().as_raw(),
            digest.finalize().to_hex()
        )
        .as_bytes(),
    )
    .ok()
}

pub fn check(stream: &UnixStream) -> io::Result<()> {
    if rustix::net::sockopt::socket_peercred(stream)?.uid != rustix::process::geteuid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    stream.set_read_timeout(Some(HANDSHAKE))?;
    stream.set_write_timeout(Some(HANDSHAKE))
}

pub fn peer(addr: &SocketAddr, app: Option<Tool>) -> Option<SocketAddr> {
    let mut name = addr.as_abstract_name()?.to_vec();
    name.extend_from_slice(app.map_or("-workspace", Tool::flag).as_bytes());
    SocketAddr::from_abstract_name(name).ok()
}

pub fn activate(exe: &Path, request: &Request) -> bool {
    let Some(addr) = endpoint(exe) else {
        return false;
    };
    let send = |addr: &SocketAddr| -> io::Result<bool> {
        let mut stream = UnixStream::connect_addr(addr)?;
        check(&stream)?;
        stream.write_all(&request.encode())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut ack = [0];
        stream.read_exact(&mut ack)?;
        Ok(ack == [1])
    };
    if request.mode != Mode::New {
        let app = (request.mode == Mode::Standalone)
            .then_some(request.tool)
            .flatten();
        if let Some(other) = peer(&addr, app)
            && send(&other).unwrap_or(false)
        {
            return true;
        }
    }
    send(&addr).unwrap_or_else(|err| {
        if env::var_os("NEWFM_TIMING").is_some() {
            eprintln!("NewFM direct launch: {err}");
        }
        false
    })
}
