//! Device discovery uses kernel mount and udev metadata. Capacity probes are
//! isolated per mount so a stalled share cannot hold up local devices.
pub(crate) mod appimage;
mod events;
mod installed;
pub(crate) mod stores;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Application {
    AppImage,
    Snap,
    Flatpak,
}
impl Application {
    pub fn kind(self) -> &'static str {
        match self {
            Self::AppImage => "AppImage",
            Self::Snap => "Snap",
            Self::Flatpak => "Flatpak",
        }
    }
    pub fn section(self) -> &'static str {
        match self {
            Self::AppImage => "AppImages",
            Self::Snap => "Snaps",
            Self::Flatpak => "Flatpaks",
        }
    }
}
use super::*;
use anyhow::{Context as _, Result, ensure};
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::mpsc, thread};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub name: String,
    pub device: String,
    pub fs: String,
    pub model: String,
    pub path: Option<PathBuf>,
    pub total: u64,
    pub free: Option<u64>,
    pub removable: bool,
    pub network: bool,
    pub gvfs: bool,
    pub store: Option<Arc<stores::Store>>,
    pub index_target: Option<Arc<catalog::manual::Target>>,
    pub application: Option<Application>,
    pub app_icon: Option<Arc<RenderImage>>,
    hidden_instance: bool,
    id: String,
}
// Index the same snapshot as Storage. Never stat a visible path on the UI thread.
pub type Mounts = Arc<HashMap<PathBuf, Volume>>;

fn mount_index(volumes: &[Volume]) -> Mounts {
    Arc::new(
        volumes
            .iter()
            .filter_map(|v| Some((v.path.clone()?, v.clone())))
            .collect(),
    )
}

impl Volume {
    pub fn kind(&self) -> &'static str {
        if let Some(app) = self.application {
            return app.kind();
        }
        ["Local disk", "Removable", "Network"][self.group()]
    }
    pub fn icon_color(&self) -> u32 {
        [0xb0b6bc, 0x79caaa, 0x77c8e9, 0x75aef4][self.group()]
    }
    pub fn available(&self) -> Option<String> {
        self.free
            .filter(|_| self.total > 0)
            .map(|n| format!("{} free", bytes(n).replace(".0 ", " ")))
    }

    fn rank(&self) -> u8 {
        if self.application.is_some() {
            return 8;
        }
        if self.path.as_deref() == Some(Path::new("/")) {
            return 0;
        }
        if self.path.as_deref() == Some(Path::new("/boot")) {
            return 1;
        }
        if self.removable {
            return 2;
        }
        if self.network {
            return 3;
        }
        if self.path.is_some() {
            return 4;
        }
        if self.total < 4 * 1024 * 1024 * 1024
            || matches!(
                self.name.to_ascii_lowercase().as_str(),
                "restore" | "recovery" | "system" | "efi" | "myasus"
            )
        {
            7
        } else if self.mountable() {
            5
        } else {
            6
        }
    }
    pub fn secondary(&self) -> bool {
        self.application.is_none() && self.rank() >= 5
    }
    pub fn group(&self) -> usize {
        if self.application.is_some() {
            3
        } else if self.network {
            2
        } else if self.removable {
            1
        } else {
            0
        }
    }
    pub fn glyph(&self) -> &'static str {
        [
            "hard-drive",
            "usb-flash-drive",
            "folder-network",
            "application",
        ][self.group()]
    }
    pub fn fraction(&self) -> Option<f32> {
        self.free
            .filter(|_| self.total > 0)
            .map(|n| 1. - (n.min(self.total) as f64 / self.total as f64) as f32)
    }
    pub fn color(&self) -> u32 {
        match self.fraction().unwrap_or(0.) {
            x if x >= 0.95 => 0xff646a,
            x if x >= 0.90 => 0xff9459,
            x if x >= 0.80 => 0xeab959,
            _ => 0x54b9d6,
        }
    }
    pub fn capacity(&self) -> String {
        if self.application.is_some() {
            return format!("Read-only {}", self.kind());
        }
        match (self.total, self.free) {
            (0, _) => "Capacity unavailable".into(),
            (t, None) => bytes(t),
            (t, Some(n)) => format!("{} free of {}", bytes(n), bytes(t)),
        }
    }
    pub fn mountable(&self) -> bool {
        !self.device.is_empty()
            && self.path.is_none()
            && !matches!(
                self.fs.as_str(),
                "" | "crypto_LUKS" | "LVM2_member" | "linux_raid_member" | "BitLocker"
            )
    }
    pub fn detachable(&self) -> bool {
        if self.application.is_some() {
            return false;
        }
        self.path.as_ref().is_some_and(|p| {
            !matches!(
                p.to_str(),
                Some("/" | "/boot" | "/boot/efi" | "/efi" | "/home" | "/usr" | "/var")
            ) && !home().starts_with(p)
        }) && (self.network
            || self.removable
            || self.path.as_ref().is_some_and(|p| {
                p.starts_with("/media") || p.starts_with("/run/media") || p.starts_with("/mnt")
            }))
    }
    pub fn state(&self) -> String {
        if let Some(p) = &self.path {
            if let Some(profile) = &self.store {
                return if profile.read_only {
                    "Read only"
                } else {
                    "Connected"
                }
                .into();
            }
            return p.display().to_string();
        }
        if self.store.is_some() {
            "Disconnected"
        } else if self.mountable() {
            "Not mounted"
        } else if self.fs.is_empty() {
            "No filesystem"
        } else {
            "Unavailable"
        }
        .into()
    }
}
pub(crate) fn decoded(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}
fn volumes(info: &str, blocks: &Value) -> Vec<Volume> {
    fn block(v: &Value, parent_usb: bool, model: &str, items: &mut Vec<Volume>) {
        let get = |k: &str| v[k].as_str().unwrap_or("").trim();
        let model = v["model"].as_str().unwrap_or(model).trim();
        let removable =
            parent_usb || get("tran") == "usb" || v["rm"] == true || v["hotplug"] == true;
        let device = get("name");
        let fs = get("fstype");
        if matches!(get("type"),"loop"|"rom" if v["size"]==0)
            || device.starts_with("/dev/zram")
            || fs == "swap"
            || get("type") == "loop"
        {
            return;
        }
        if let Some(children) = v["children"].as_array() {
            for c in children {
                block(c, removable, model, items)
            }
            if !children.is_empty() {
                return;
            }
        }
        if fs.is_empty() && !removable && get("type") == "part" {
            return;
        }
        let name = if !get("label").is_empty() {
            get("label").to_owned()
        } else if removable && !model.is_empty() {
            model.to_owned()
        } else {
            label(Path::new(device))
        };
        items.push(Volume {
            name,
            device: device.into(),
            fs: fs.into(),
            model: model.into(),
            removable,
            id: format!("{}:{}:{}", get("maj:min"), device, get("uuid")),
            total: v["size"].as_u64().unwrap_or(0),
            ..Default::default()
        });
    }
    let mut devices = vec![];
    if let Some(list) = blocks["blockdevices"].as_array() {
        for dev in list {
            block(dev, false, "", &mut devices)
        }
    }
    let mut out = vec![];
    for line in info.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = left.split_whitespace();
        let mount_id = fields.next().unwrap_or("");
        let Some(number) = fields.nth(1) else {
            continue;
        };
        let Some(path) = fields.nth(1).map(decoded).map(PathBuf::from) else {
            continue;
        };
        let mut fields = right.split_whitespace();
        let Some(fs) = fields.next() else { continue };
        let source = decoded(fields.next().unwrap_or(""));
        let network = catalog::manual::network(fs, &source);
        if !network && let Some(name) = appimage::fallback(&path, fs, &source) {
            out.push(Volume {
                name,
                id: format!("app:{mount_id}:{}:{source}", path.display()),
                application: Some(Application::AppImage),
                path: Some(path),
                device: source,
                fs: fs.into(),
                ..Default::default()
            });
            continue;
        }
        if let Some(name) = installed::snap(&path, fs) {
            if installed::current_snap(&path) {
                out.push(Volume {
                    name,
                    id: format!("snap:{mount_id}:{}", path.display()),
                    application: Some(Application::Snap),
                    path: Some(path),
                    device: source,
                    fs: fs.into(),
                    ..Default::default()
                });
            }
            continue;
        }
        if path != Path::new("/")
            && !network
            && (matches!(
                fs,
                "tmpfs"
                    | "rpc_pipefs"
                    | "cgroup"
                    | "cgroup2"
                    | "securityfs"
                    | "debugfs"
                    | "tracefs"
                    | "bpf"
                    | "mqueue"
                    | "configfs"
                    | "hugetlbfs"
                    | "devtmpfs"
                    | "autofs"
                    | "proc"
                    | "overlay"
                    | "squashfs"
                    | "fuse.portal"
                    | "fuse.gvfsd-fuse"
                    | "ramfs"
                    | "nsfs"
            ) || path.starts_with("/sys")
                || path.starts_with("/dev")
                || path.starts_with("/proc")
                || path.starts_with("/run/credentials")
                || path.starts_with("/run/docker"))
        {
            continue;
        }
        let found = devices
            .iter()
            .find(|d| d.device == source || d.id.starts_with(&format!("{number}:")));
        let mut v = found.cloned().unwrap_or_default();
        v.name = if path == Path::new("/") {
            "File system".into()
        } else {
            label(&path)
        };
        v.network = network;
        v.fs = fs.into();
        v.path = Some(path);
        v.id = format!("mount:{mount_id}:{source}");
        if v.device.is_empty() {
            v.device = source
        }
        out.push(v);
    }
    devices.retain(|d| !out.iter().any(|m| m.device == d.device));
    out.extend(devices);
    out.sort_by_key(Volume::rank);
    out
}
fn block_info() -> Value {
    let mut cmd = Command::new("lsblk");
    cmd.args([
        "--properties-by",
        "udev",
        "-Jbp",
        "-o",
        "NAME,TYPE,SIZE,FSTYPE,LABEL,TRAN,RM,HOTPLUG,MODEL,MAJ:MIN,UUID",
    ]);
    crate::helper::output(&mut cmd, 4, 8 << 20)
        .and_then(|out| serde_json::from_slice(&out).ok())
        .unwrap_or(Value::Null)
}
fn discover() -> Vec<Volume> {
    from_mounts(
        &fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
        &block_info(),
    )
}
fn from_mounts(mounts: &str, blocks: &Value) -> Vec<Volume> {
    #[cfg(feature = "ui-test")]
    if std::env::var_os("NEWFM_TEST_DRIVES").is_some() {
        return vec![Volume {
            name: "Photos".into(),
            device: "/dev/test-usb1".into(),
            fs: "vfat".into(),
            id: "test-usb1".into(),
            removable: true,
            total: 32_000_000_000,
            free: Some(25_000_000_000),
            ..Default::default()
        }];
    }
    let mut list = volumes(mounts, blocks);
    if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR")
        && let Ok(entries) = fs::read_dir(PathBuf::from(run).join("gvfs"))
    {
        for entry in entries.flatten() {
            let id = label(&entry.path());
            let name = id
                .split(',')
                .find_map(|s| s.strip_prefix("share="))
                .unwrap_or(&id)
                .to_owned();
            list.push(Volume {
                name,
                network: true,
                gvfs: true,
                path: Some(entry.path()),
                fs: "GVfs".into(),
                id,
                ..Default::default()
            });
        }
    }
    #[cfg(feature = "ui-test")]
    if let Some(t) = catalog::manual::Target::fixture() {
        list.push(Volume {
            name: "Fixture network".into(),
            fs: "cifs".into(),
            id: t.key.clone(),
            network: true,
            path: Some(t.root),
            ..Default::default()
        });
    }
    for item in &mut list {
        if item.application.is_none()
            && (item.network || item.device.starts_with("/dev/"))
            && let Some(path) = &item.path
        {
            item.index_target = catalog::manual::Target::detect(path, mounts).map(Arc::new);
        }
    }
    stores::merge(&mut list, mounts);
    list.sort_by_key(Volume::rank);
    list
}
type Place = (String, &'static str, PathBuf);
type Space = (u64, u64);

enum Update {
    Places(Vec<Place>),
    Steam(Vec<(String, PathBuf)>),
    Volumes(Vec<Volume>),
    Indexes(Arc<Vec<catalog::manual::Job>>),
}

pub enum Request {
    Refresh,
    Indexes,
    Changed(bool),
    Probed(String, Option<Space>),
    Application(String, appimage::Metadata),
}

// Start before GPUI initializes the renderer. Never wait for the cache,
// directory metadata, device helpers or network filesystems on the UI thread.
pub struct Sidebar {
    events: async_channel::Receiver<Update>,
    pub refresh: mpsc::Sender<Request>,
}
impl Sidebar {
    pub fn start(ready: mpsc::Sender<()>) -> Self {
        let (tx, events) = async_channel::unbounded();
        let (refresh, rx) = mpsc::channel();
        let places = tx.clone();
        let places_ready = ready.clone();
        thread::spawn(move || load_places(places, places_ready));
        let reply = refresh.clone();
        thread::spawn(move || monitor(rx, reply, tx, ready));
        Self { events, refresh }
    }

    pub fn attach(self, browser: &mut Browser, cx: &mut Context<Browser>) {
        while let Ok(update) = self.events.try_recv() {
            browser.apply_sidebar(update);
        }
        if std::env::var_os("NEWFM_TIMING").is_some() {
            eprintln!(
                "Initial sidebar: {} places, {} volumes, {} capacities, {} Steam libraries",
                browser.places.len(),
                browser.volumes.len(),
                browser.volumes.iter().filter(|v| v.free.is_some()).count(),
                browser.steam_places.as_ref().map_or(0, Vec::len)
            );
        }
        cx.spawn(async move |view, cx| {
            while let Ok(update) = self.events.recv().await {
                if view
                    .update(cx, |s, cx| {
                        let previous = s.mounts.clone();
                        let before = s.mount_jobs.clone();
                        s.apply_sidebar(update);
                        while let Ok(next) = self.events.try_recv() {
                            s.apply_sidebar(next);
                        }
                        if !Arc::ptr_eq(&before, &s.mount_jobs)
                            && !catalog::manual::publications(&before)
                                .eq(catalog::manual::publications(&s.mount_jobs))
                        {
                            s.refresh_mount_indexes(cx);
                        }
                        for (path, old) in previous.iter() {
                            if (old.application.is_some_and(|a| a != Application::Flatpak)
                                || old.store.is_some() && !s.volumes.iter().any(|v| v.id == old.id))
                                && !s.mounts.get(path).is_some_and(|v| v.id == old.id)
                            {
                                s.forget_mount(path, true, cx);
                            }
                        }
                        if s.settings.mounts_first
                            && !Arc::ptr_eq(&previous, &s.mounts)
                            && (previous.len() != s.mounts.len()
                                || previous.keys().any(|p| !s.mounts.contains_key(p)))
                        {
                            s.refresh_folder_order(cx);
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

pub(crate) fn read_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file()
        || m.len() > 256 * 1024
        || m.uid() != rustix::process::geteuid().as_raw()
        || m.mode() & 0o022 != 0
    {
        return None;
    }
    let mut buf = Vec::new();
    f.take(256 * 1024).read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}
pub(crate) fn write_cache(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(file.as_file_mut(), value)?;
    file.persist(path)?;
    Ok(())
}

fn load_places(tx: async_channel::Sender<Update>, ready: mpsc::Sender<()>) {
    let home = home();
    let path = xdg("XDG_CACHE_HOME", ".cache").join("places-v1.json");
    let list = standard_places(&home);
    let select = |present: &[bool]| {
        list.iter()
            .zip(present)
            .filter_map(|(p, show)| show.then_some(p.clone()))
            .collect()
    };
    let saved =
        read_cache::<Vec<bool>>(&path).filter(|flags| flags.len() == list.len() && flags[0]);
    if let Some(flags) = &saved {
        let _ = tx.send_blocking(Update::Places(select(flags)));
    }
    if let Some(hints) = crate::steam::cached_places() {
        let _ = tx.send_blocking(Update::Steam(hints));
    }
    // A warm cache can paint while slow home-directory probes continue.
    let ready = saved.is_none().then_some(ready);
    let present: Vec<_> = list
        .iter()
        .map(|(_, _, p)| p == &home || p.is_dir())
        .collect();
    if saved.as_ref() != Some(&present) {
        let _ = tx.send_blocking(Update::Places(select(&present)));
        drop(ready);
        let _ = write_cache(&path, &present);
    }
}

// Only cache presentation data. A cached record can never create a device,
// mountpoint, drop target or command. Don't persist share URLs or usernames.
type Hints = HashMap<String, (u64, u64, bool)>;
fn key(v: &Volume) -> String {
    let mut hash = blake3::Hasher::new();
    for value in [
        v.id.as_bytes(),
        v.fs.as_bytes(),
        v.path
            .as_deref()
            .unwrap_or(Path::new(""))
            .as_os_str()
            .as_encoded_bytes(),
    ] {
        hash.update(value).update(&[0]);
    }
    hash.finalize().to_hex().to_string()
}
fn hints(items: &[Volume]) -> Hints {
    items
        .iter()
        .filter_map(|v| Some((key(v), (v.total, v.free?, v.removable))))
        .collect()
}
fn restore(items: &mut [Volume], saved: &Hints) {
    for v in items.iter_mut().filter(|v| v.path.is_some()) {
        if let Some(&(total, free, removable)) = saved.get(&key(v))
            && total > 0
            && free <= total
        {
            v.total = total;
            v.free = Some(free);
            v.removable = removable;
        }
    }
    items.sort_by_key(Volume::rank);
}

// The last lsblk result. It is only a picture for the first frame, and only
// while the same boot still has the same devices. Every action looks again.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Inventory {
    boot: String,
    devices: Vec<String>,
    blocks: Value,
}
fn boot() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default()
}
fn block_names() -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir("/sys/class/block")
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

fn monitor(
    rx: mpsc::Receiver<Request>,
    reply: mpsc::Sender<Request>,
    tx: async_channel::Sender<Update>,
    ready: mpsc::Sender<()>,
) {
    let path = xdg("XDG_CACHE_HOME", ".cache").join("volumes-v1.json");
    let mut saved = read_cache::<Hints>(&path).unwrap_or_default();
    let table = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let inventory = xdg("XDG_CACHE_HOME", ".cache").join("devices-v1.json");
    let apps = inventory.with_file_name("apps-v1.json");
    let mut inventory_saved = read_cache::<Inventory>(&inventory);
    // Unmounted drives and running apps belong in the first frame too.
    let blocks_hint = inventory_saved
        .as_ref()
        .filter(|saved| saved.boot == boot() && saved.devices == block_names())
        .map_or(Value::Null, |saved| saved.blocks.clone());
    let mut previous = volumes(&table, &blocks_hint);
    stores::merge(&mut previous, &table);
    restore(&mut previous, &saved);
    if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR") {
        previous.extend(installed::flatpaks(Path::new(&run)));
    }
    let mut applications = HashMap::<String, appimage::Metadata>::new();
    let mut rows = appimage::Rows::new();
    if let Some(saved) = read_cache(&apps) {
        rows.restore(saved);
    }
    let now = Instant::now();
    rows.observe(&previous, &mut applications, now, true);
    rows.present(&mut previous, &applications, now);
    if tx.send_blocking(Update::Volumes(previous.clone())).is_err() {
        return;
    }
    drop(ready);
    // The live mount table and cached capacities are already queued.
    // Let the first paint finish before launching lsblk and share probes.
    thread::sleep(Duration::from_millis(32));
    let mut pending = HashSet::new();
    let mut jobs = Arc::new(Vec::new());
    let mut check_jobs = Instant::now();
    let mut cached: HashMap<_, _> = previous
        .iter()
        .filter_map(|v| Some((v.id.clone(), (v.total, v.free?))))
        .collect();
    let _events = events::listen(reply.clone(), tx.clone());
    let mut devices = Vec::new();
    let mut blocks = Value::Null;
    let mut probe_blocks = true;
    let mut refresh = Instant::now();
    let mut capacities_at = refresh;
    let mut network_at = refresh;
    let mut save_at = None;
    let mut next_write = refresh;
    let mut items = vec![];
    while !tx.is_closed() {
        let now = Instant::now();
        if now >= check_jobs || now >= refresh {
            let next = catalog::manual::restore();
            check_jobs = now
                + if next.iter().any(|job| {
                    (job.phase.running() && job.phase != catalog::manual::Phase::Waiting)
                        || job.phase == catalog::manual::Phase::Stopping
                }) {
                    Duration::from_millis(350)
                } else {
                    Duration::from_secs(12)
                };
            if next != *jobs {
                jobs = Arc::new(next);
                if tx.send_blocking(Update::Indexes(jobs.clone())).is_err() {
                    return;
                }
            }
        }
        if now >= refresh {
            // The capacity timer doubles as recovery for missed hotplug events.
            // It never launches lsblk on an unchanged device inventory.
            let current = block_names();
            if probe_blocks || devices != current {
                let next = block_info();
                if !next.is_null() || devices != current {
                    blocks = next;
                }
                devices = current;
                probe_blocks = false;
                let next = Inventory {
                    boot: boot(),
                    devices: devices.clone(),
                    blocks: blocks.clone(),
                };
                if !blocks.is_null() && inventory_saved.as_ref() != Some(&next) {
                    let _ = write_cache(&inventory, &next);
                    inventory_saved = Some(next);
                }
            }
            let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") else {
                // A transient read failure is not an unmount notification.
                refresh = Instant::now() + Duration::from_secs(1);
                continue;
            };
            let prior = std::mem::take(&mut items);
            items = from_mounts(&mounts, &blocks);
            if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR") {
                items.extend(installed::flatpaks(Path::new(&run)));
            }
            applications.retain(|id, _| items.iter().any(|v| &v.id == id));
            cached.retain(|id, _| items.iter().any(|v| &v.id == id));
            let probe_all = now >= capacities_at;
            for v in &items {
                let Some(path) = v.path.clone() else { continue };
                // AppImage launchers can mount and unmount several times.
                // Avoid waking every unrelated disk or share with statvfs.
                if (!probe_all || v.network && now < network_at)
                    && v.application.is_none()
                    && prior.iter().any(|p| p.id == v.id)
                {
                    continue;
                }
                if applications.contains_key(&v.id) || !pending.insert(v.id.clone()) {
                    continue;
                }
                let id = v.id.clone();
                let reply = reply.clone();
                if let Some(app) = v.application {
                    let device = v.device.clone();
                    thread::spawn(move || {
                        let meta = match app {
                            Application::AppImage => appimage::inspect(&path, "", None),
                            Application::Snap => appimage::inspect(&path, "meta/gui", None),
                            Application::Flatpak => {
                                appimage::inspect(&path, "share/applications", Some(&device))
                            }
                        };
                        let _ = reply.send(Request::Application(id, meta));
                    });
                    continue;
                }
                thread::spawn(move || {
                    let space = rustix::fs::statvfs(path).ok().map(|s| {
                        (
                            s.f_blocks.saturating_mul(s.f_frsize),
                            s.f_bavail.saturating_mul(s.f_frsize),
                        )
                    });
                    let _ = reply.send(Request::Probed(id, space));
                });
            }
            if probe_all && now >= network_at {
                network_at = Instant::now() + Duration::from_secs(120);
            }
            if probe_all {
                capacities_at = Instant::now() + Duration::from_secs(12);
            }
            refresh = capacities_at;
        }
        let mut list = items.clone();
        for v in &mut list {
            if let Some(&(total, avail)) = cached.get(&v.id) {
                v.total = total;
                v.free = Some(avail);
            }
        }
        rows.observe(&list, &mut applications, Instant::now(), false);
        if let Some(next) = rows.save() {
            let _ = write_cache(&apps, &next);
        }
        let reveal = rows.present(&mut list, &applications, Instant::now());
        if list != previous {
            if tx.send_blocking(Update::Volumes(list.clone())).is_err() {
                break;
            }
            previous = list;
            // Coalesce a burst of local probes. A late network result gets
            // its own write, without holding up any other drive.
            let soon = Instant::now() + Duration::from_millis(40);
            let new_mount = previous
                .iter()
                .any(|v| v.free.is_some() && !saved.contains_key(&key(v)));
            save_at = Some(if new_mount {
                soon
            } else {
                soon.max(next_write)
            });
        }
        if save_at.is_some_and(|at| Instant::now() >= at) {
            let next = hints(&previous);
            if next != saved && write_cache(&path, &next).is_ok() {
                saved = next;
                next_write = Instant::now() + Duration::from_secs(60);
            }
            save_at = None;
        }
        let deadline = refresh.min(check_jobs);
        let deadline = reveal.unwrap_or(deadline).min(deadline);
        let wait = save_at
            .unwrap_or(deadline)
            .min(deadline)
            .saturating_duration_since(Instant::now());
        if let Ok(event) = rx.recv_timeout(wait) {
            for event in std::iter::once(event).chain(rx.try_iter()) {
                match event {
                    Request::Indexes => check_jobs = Instant::now(),
                    Request::Changed(block) => {
                        probe_blocks |= block;
                        refresh = refresh.min(Instant::now() + Duration::from_millis(150));
                        next_write = refresh;
                    }
                    Request::Refresh => {
                        probe_blocks = true;
                        refresh = Instant::now();
                        capacities_at = refresh;
                        next_write = refresh;
                    }
                    Request::Application(id, meta) => {
                        pending.remove(&id);
                        if items.iter().any(|v| v.id == id) {
                            applications.insert(id, meta);
                        }
                    }
                    Request::Probed(id, space) => {
                        pending.remove(&id);
                        if let Some(value) = space {
                            cached.insert(id, value);
                        } else {
                            cached.remove(&id);
                        }
                    }
                }
            }
        }
    }
}
fn change(v: &Volume) -> Result<String> {
    ensure!(
        v.mountable() || v.detachable(),
        "This volume cannot be changed"
    );
    ensure!(
        discover()
            .iter()
            .any(|d| d.id == v.id && d.path == v.path && d.device == v.device),
        "Device changed. Refresh storage."
    );
    let mut cmd = if v.network {
        let p = v.path.as_ref().unwrap();
        if v.gvfs {
            let mut c = Command::new("gio");
            c.args(["mount", "-u"]).arg(p);
            c
        } else if v.store.is_some() {
            let mut c = crate::system::command("fusermount3")
                .or_else(|_| crate::system::command("fusermount"))?;
            c.args(["-u", "--"]).arg(p);
            c
        } else {
            let mut c = Command::new("umount");
            c.arg("--").arg(p);
            c
        }
    } else {
        ensure!(v.device.starts_with("/dev/"), "No block device");
        let mut c = Command::new("udisksctl");
        c.args([
            if v.path.is_none() { "mount" } else { "unmount" },
            "-b",
            &v.device,
        ]);
        c
    };
    let mut out = cmd
        .output()
        .context("Install UDisks2 or the required mount helper")?;
    if v.store.is_some() && !v.gvfs {
        // A capacity probe can briefly hold a FUSE mount open. Retry a
        // normal unmount only while the original mount is still there.
        for delay in [120, 320, 700] {
            if out.status.success() || !String::from_utf8_lossy(&out.stderr).contains("busy") {
                break;
            }
            thread::sleep(Duration::from_millis(delay));
            let table = fs::read_to_string("/proc/self/mountinfo")?;
            ensure!(
                volumes(&table, &Value::Null)
                    .iter()
                    .any(|d| d.id == v.id && d.device == v.device && d.path == v.path),
                "This connection changed"
            );
            out = cmd.output()?;
        }
        ensure!(
            out.status.success(),
            "This folder is still in use. Close open files and try again."
        );
        if let Some(path) = &v.path {
            let _ = fs::remove_dir(path);
        }
    }
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(format!(
        "{} {}",
        if v.path.is_some() {
            "Unmounted"
        } else {
            "Mounted"
        },
        v.name
    ))
}
impl Browser {
    // A vanished mount can expose an unrelated, writable directory underneath it.
    fn forget_mount(&mut self, root: &Path, temporary: bool, cx: &mut Context<Self>) {
        for pane in &mut self.panes {
            for t in &mut pane.tabs {
                t.back.retain(|v| !v.path.starts_with(root));
                t.forward.retain(|v| !v.path.starts_with(root));
                if t.path.starts_with(root) {
                    let prior = if temporary { t.back.pop() } else { None };
                    let path = prior.as_ref().map_or_else(home, |v| v.path.clone());
                    let mut next = Tab::new(path.clone(), self.settings.grid_for(&path));
                    next.id = t.id;
                    if let Some(v) = prior {
                        next.scroll = v.scroll;
                        next.file_scroll = v.file_scroll;
                        next.pin_scroll = v.pin_scroll;
                        next.back = std::mem::take(&mut t.back);
                    }
                    *t = next;
                }
            }
        }
        if self.code.is_none()
            && self
                .pinned
                .as_ref()
                .is_some_and(|e| e.path.starts_with(root))
        {
            self.pinned = None;
            self.inspector_dir = None;
        }
        self.cache.retain(|c| !c.path.starts_with(root));
        self.warm.folders.retain(|c| !c.path.starts_with(root));
        for i in 0..self.panes.len() {
            if self.panes[i].tab().request == 0 {
                self.load(i, true, cx)
            }
        }
    }
    pub fn refresh_folder_order(&mut self, cx: &mut Context<Self>) {
        for target in (0..self.panes.len())
            .map(Some)
            .chain(self.folder_preview.is_some().then_some(None))
        {
            let t = self.view_tab(target.unwrap_or(PREVIEW));
            if *t.pins != DirectoryPins::for_view(&t.path, &t.filter, &self.settings, &self.mounts)
            {
                self.load_target(target, false, cx);
            }
        }
    }
    fn apply_sidebar(&mut self, update: Update) {
        match update {
            Update::Places(list) => self.places = list,
            Update::Steam(places) => {
                if self.steam_places.is_some() {
                    self.steam_places = Some(places);
                }
            }
            Update::Indexes(jobs) => self.mount_jobs = jobs,
            Update::Volumes(mut list) => {
                self.mounts = mount_index(&list);
                list.retain(|v| !v.hidden_instance);
                self.volumes = list;
            }
        }
    }
    pub fn storage_matches(&self) -> Vec<Volume> {
        let q = self.query.to_lowercase();
        self.volumes
            .iter()
            .filter(|v| {
                let detail = format!(
                    "{} {} {} {} {} {}",
                    v.name,
                    v.model,
                    v.device,
                    v.state(),
                    v.fs,
                    match v.application {
                        Some(Application::AppImage) => "appimage running application",
                        Some(Application::Snap) => "snap installed application",
                        Some(Application::Flatpak) => "flatpak running application",
                        None => ["local", "usb removable", "network"][v.group()],
                    }
                )
                .to_lowercase();
                q.split_whitespace().all(|word| detail.contains(word))
            })
            .cloned()
            .collect()
    }
    pub fn open_volume(&mut self, v: &Volume, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &v.path {
            self.dismiss(w, cx);
            self.go(p.clone(), true, cx)
        } else if let Some(profile) = &v.store {
            self.dismiss(w, cx);
            self.store_editor(Some(profile.clone()), false, true, w, cx)
        } else if v.mountable() {
            self.volume_action(v, w, cx)
        } else {
            self.run(Cmd::Storage, w, cx)
        }
    }
    pub fn volume_action(&mut self, v: &Volume, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog != Some(Cmd::Storage) {
            self.run(Cmd::Storage, w, cx)
        }
        if self.code.is_some()
            && v.path.as_ref().is_some_and(|root| {
                self.pinned
                    .as_ref()
                    .is_some_and(|e| e.path.starts_with(root))
            })
        {
            self.storage_note =
                "Finish editing the open document before unmounting this drive.".into();
            cx.notify();
            return;
        }
        if self.busy {
            self.storage_note =
                "File operation in progress. Wait for it to finish before changing drives.".into();
            self.dialog = Some(Cmd::Storage);
            cx.notify();
            return;
        }
        self.busy = true;
        self.storage_note = format!(
            "{} {}…",
            if v.path.is_some() {
                "Unmounting"
            } else {
                "Mounting"
            },
            v.name
        );
        self.message = self.storage_note.clone();
        self.dialog = Some(Cmd::Storage);

        cx.notify();
        let detached = v.path.clone();
        let v = v.clone();
        let task = cx.background_executor().spawn(async move {
            let _guard = v
                .index_target
                .as_deref()
                .map(catalog::manual::before_unmount)
                .transpose()?;
            change(&v)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                s.busy = false;
                if result.is_ok()
                    && let Some(root) = detached
                {
                    s.forget_mount(&root, false, cx);
                }
                s.storage_note = result.unwrap_or_else(|e| format!("{e:#}"));
                s.message = s.storage_note.clone();
                let _ = s.storage_refresh.send(storage::Request::Refresh);
                cx.notify()
            });
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::{mount_index, volumes};
    use std::path::Path;

    #[test]
    fn sidebar_cache_cannot_invent_or_retarget_mounts() {
        let info =
            "1 0 0:1 / / rw - ext4 /dev/root rw\n2 0 0:2 / /mnt/team rw - nfs4 private:/team rw";
        let mut list = volumes(info, &serde_json::Value::Null);
        for v in &mut list {
            v.total = 1024;
            v.free = Some(512);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("volumes.json");
        super::write_cache(&path, &super::hints(&list)).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("private"));
        let saved = super::read_cache::<super::Hints>(&path).unwrap();
        let mut current = volumes(info, &serde_json::Value::Null);
        super::restore(&mut current, &saved);
        assert_eq!(current, list);
        for changed in [
            info.replace("private", "new"),
            info.replace("/mnt/team", "/mnt/other"),
            info.replace("2 0", "3 0"),
        ] {
            let mut current = volumes(&changed, &serde_json::Value::Null);
            super::restore(&mut current, &saved);
            assert_eq!(current[0].free, Some(512));
            assert_eq!(current[1].free, None);
        }
        let mut empty = vec![];
        super::restore(&mut empty, &saved);
        assert!(empty.is_empty());
        std::fs::write(&path, b"{truncated").unwrap();
        assert!(super::read_cache::<super::Hints>(&path).is_none());
    }

    #[test]
    fn mount_icons_follow_exact_paths_and_live_capacity() {
        let info = "1 0 0:1 / /home/me/Team\\040share rw - nfs4 host:/data rw\n2 0 8:1 / /work/photos rw - exfat /dev/sdb1 rw\n3 0 8:2 / /boot rw - vfat /dev/root rw";
        let json = serde_json::json!({"blockdevices":[{"name":"/dev/sdb1","tran":"usb","fstype":"exfat","size":4096},{"name":"/dev/sdc1","fstype":"ext4"}]});
        let mut all = volumes(info, &json);
        let index = mount_index(&all);
        assert_eq!(index.len(), 3);
        let share = Path::new("/home/me/Team share");
        assert_eq!(index[share].glyph(), "folder-network");
        assert!(!index.contains_key(&share.join("child")));
        assert!(!index.contains_key(Path::new("/mnt/Team share")));
        assert_eq!(index[Path::new("/boot")].glyph(), "hard-drive");
        let usb = Path::new("/work/photos");
        assert_eq!(index[usb].glyph(), "usb-flash-drive");
        assert_eq!(index[usb].fraction(), None);
        assert_eq!(index[usb].available(), None);
        all.iter_mut().find(|v| v.network).unwrap().total = 102400;
        all.iter_mut().find(|v| v.network).unwrap().free = Some(1024);
        let updated = mount_index(&all);
        assert_eq!(updated[share].available().as_deref(), Some("1 KB free"));
        assert_eq!(updated[share].color(), 0xff646a);
        all.retain(|v| !v.network);
        assert!(!mount_index(&all).contains_key(share));
    }

    #[test]
    fn promote_mounted_boot_and_keep_offline_partitions_collapsed() {
        let json = serde_json::json!({"blockdevices":[{"name":"/dev/nvme0n1p5","label":"ISO_USB","fstype":"vfat"},{"name":"/dev/sdb","tran":"usb","fstype":"exfat"}]});
        let v = volumes(
            "1 0 1:2 / / rw - ext4 /dev/root rw\n2 0 0:1 / /mnt/store rw - nfs4 server:/dir rw\n3 0 8:1 / /boot rw - vfat /dev/boot rw",
            &json,
        );
        assert!(!v[1].detachable());
        assert_eq!(
            v.iter()
                .filter(|v| !v.secondary())
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            ["File system", "boot", "sdb", "store"]
        );
    }
    #[test]
    fn devices_and_mounts() {
        let json = serde_json::json!({"blockdevices":[{"name":"/dev/sdb","tran":"usb","children":[{"name":"/dev/sdb1","fstype":"exfat","size":8000,"label":"Camera"},{"name":"/dev/sdb2","fstype":"ext4","size":2000}]}]});
        let v = volumes(
            "1 0 1:2 / / rw - ext4 /dev/root rw\n2 0 0:1 / /mnt/Shared\\040data rw - nfs4 server:/dir rw\n3 0 8:1 / /media/Camera rw - exfat /dev/sdb1 rw\n4 0 0:2 / /tmp rw - tmpfs tmpfs rw",
            &json,
        );
        assert_eq!(v.len(), 4);
        assert!(!v[0].detachable());
        assert!(v[1].detachable() && v[1].removable);
        assert!(v[2].mountable());
        assert_eq!(v[3].name, "Shared data");
        assert!(v[3].network);
    }
}
