use super::*;
use crate::{activation, files::bytes};
pub type Info = Vec<(&'static str, Vec<(String, String)>)>;
fn release(input: &str, key: &str) -> String {
    input
        .lines()
        .filter_map(|s| s.split_once('='))
        .find_map(|(k, v)| (k == key).then(|| v.trim_matches(['\'', '"']).to_string()))
        .unwrap_or_default()
}
fn property(input: &str, key: &str) -> String {
    input
        .lines()
        .filter_map(|s| s.split_once(':'))
        .find_map(|(k, v)| (k.trim() == key).then(|| v.trim().to_string()))
        .unwrap_or_default()
}
pub fn hardware() -> Info {
    let mut info = Info::new();
    let release_text = value("/etc/os-release");
    let session = |key: &str| {
        activation::session_value(key)
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut group = |label, items: Vec<(&str, String)>| {
        let entries: Vec<_> = items
            .into_iter()
            .filter(|(_, s)| !s.is_empty() && s != "None" && s != "Not Specified")
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        if !entries.is_empty() {
            info.push((label, entries))
        }
    };
    group(
        "Operating system",
        vec![
            ("Distribution", release(&release_text, "PRETTY_NAME")),
            ("Kernel", value("/proc/sys/kernel/osrelease")),
            ("Architecture", std::env::consts::ARCH.to_string()),
            ("Computer", value("/proc/sys/kernel/hostname")),
            ("Desktop", session("XDG_CURRENT_DESKTOP")),
            ("Session", session("XDG_SESSION_TYPE")),
            ("Shell", session("SHELL")),
            ("Language", session("LANG")),
            ("Time zone", value("/etc/timezone")),
        ],
    );
    let cpu = string("/proc/cpuinfo", 8 << 20).unwrap_or_default();
    let cpu_field = |k| property(&cpu, k);
    let model = cpu_field("model name");
    group(
        "Processor",
        vec![
            (
                "Model",
                if model.is_empty() {
                    cpu_field("Hardware")
                } else {
                    model
                },
            ),
            ("Vendor", cpu_field("vendor_id")),
            ("Cores per socket", cpu_field("cpu cores")),
            ("Logical CPUs", value("/sys/devices/system/cpu/online")),
            ("Cache", cpu_field("cache size")),
            (
                "Scaling driver",
                value("/sys/devices/system/cpu/cpu0/cpufreq/scaling_driver"),
            ),
            (
                "Governor",
                value("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
            ),
            (
                "Power preference",
                value("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
            ),
            (
                "Boost",
                match value("/sys/devices/system/cpu/cpufreq/boost").as_str() {
                    "1" => "Enabled",
                    "0" => "Disabled",
                    _ => "",
                }
                .into(),
            ),
            ("Microcode", cpu_field("microcode")),
            (
                "Virtualization",
                if cpu_field("flags")
                    .split_whitespace()
                    .any(|s| s == "svm" || s == "vmx")
                {
                    "Supported"
                } else {
                    ""
                }
                .into(),
            ),
        ],
    );
    let dmi = |file: &str| value(Path::new("/sys/class/dmi/id").join(file));
    group(
        "System",
        vec![
            ("Manufacturer", dmi("sys_vendor")),
            ("Product", dmi("product_name")),
            ("Board", dmi("board_name")),
            ("Firmware", dmi("bios_vendor")),
            ("Version", dmi("bios_version")),
            ("Date", dmi("bios_date")),
            (
                "Boot mode",
                if Path::new("/sys/firmware/efi").is_dir() {
                    "UEFI"
                } else {
                    "Legacy or virtual"
                }
                .into(),
            ),
            (
                "Physical memory",
                bytes(Memory::read(&value("/proc/meminfo")).total),
            ),
            ("Swap tendency", value("/proc/sys/vm/swappiness")),
        ],
    );
    let sorted = |p: &str| {
        let mut ids = names(p).collect::<Vec<_>>();
        ids.sort_unstable();
        ids.into_iter()
    };
    for card in sorted("/sys/class/drm").filter(|n| {
        n.strip_prefix("card")
            .is_some_and(|n| n.parse::<u32>().is_ok())
    }) {
        let p = Path::new("/sys/class/drm").join(&card).join("device");
        let vendor = match value(p.join("vendor")).as_str() {
            "0x1002" => "AMD",
            "0x10de" => "NVIDIA",
            "0x8086" => "Intel",
            _ => "",
        };
        // Identification only. Never attach a driver to a sleeping GPU.
        let driver = fs::read_link(p.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()))
            .unwrap_or_default();
        group(
            "Graphics",
            vec![
                ("Device", card),
                ("Vendor", vendor.into()),
                ("Driver", driver),
                ("PCI ID", value(p.join("device"))),
            ],
        );
    }
    for device in sorted("/sys/class/power_supply") {
        let p = Path::new("/sys/class/power_supply").join(&device);
        if value(p.join("type")) != "Battery" {
            continue;
        }
        let energy = |v: &str| {
            number(p.join(v))
                .map(|n| format!("{:.1} Wh", n as f64 / 1e6))
                .unwrap_or_default()
        };
        group(
            "Battery",
            vec![
                ("Device", device),
                ("Status", value(p.join("status"))),
                ("Cycles", value(p.join("cycle_count"))),
                ("Technology", value(p.join("technology"))),
                ("Rated", energy("energy_full_design")),
                ("Full", energy("energy_full")),
                ("Current", energy("energy_now")),
            ],
        )
    }
    for d in sorted("/sys/block").filter(|n| {
        n.starts_with("sd")
            || n.starts_with("nvme")
            || n.starts_with("mmcblk")
            || n.starts_with("vd")
    }) {
        let p = Path::new("/sys/block").join(&d);
        group(
            "Storage",
            vec![
                ("Device", format!("/dev/{d}")),
                ("Model", value(p.join("device/model"))),
                (
                    "Size",
                    bytes(
                        number(p.join("size"))
                            .unwrap_or_default()
                            .saturating_mul(512),
                    ),
                ),
                (
                    "Media",
                    match number(p.join("queue/rotational")) {
                        Some(0) => "Solid state",
                        Some(_) => "Rotational",
                        _ => "",
                    }
                    .into(),
                ),
                ("I/O scheduler", value(p.join("queue/scheduler"))),
                ("Sector size", value(p.join("queue/logical_block_size"))),
            ],
        )
    }
    info
}
pub(super) fn sleeping(path: &Path) -> bool {
    matches!(
        value(path.join("power/runtime_status")).as_str(),
        "suspended" | "suspending"
    )
}
pub(super) fn devices(mut tasks: Option<&mut super::gpu::Report>) -> Vec<Gpu> {
    let drm = Path::new("/sys/class/drm");
    let mut devices: Vec<_> = names(drm)
        .filter(|n| {
            n.strip_prefix("card")
                .and_then(|s| s.parse::<u32>().ok())
                .is_some()
        })
        .collect();
    devices.sort();
    let mut gpus = vec![];
    for card in devices {
        let path = drm.join(&card).join("device");
        let n = |k: &str| number(path.join(k));
        let vendor = value(path.join("vendor"));
        let vendor = match vendor.as_str() {
            "0x1002" => "AMD",
            "0x10de" => "NVIDIA",
            "0x8086" => "Intel",
            _ => "",
        };
        let mut gpu = Gpu {
            card: card[4..].parse().unwrap_or_default(),
            vendor,
            name: format!("GPU {}  {vendor}", &card[4..]).trim_end().into(),
            ..Default::default()
        };
        if sleeping(&path) {
            gpu.name.push_str(" (suspended)");
            gpus.push(gpu);
            continue;
        }
        if vendor == "NVIDIA"
            && let Ok(p) = path.canonicalize()
            && let Some(id) = p.file_name().and_then(|i| i.to_str())
        {
            nvidia::fill(id, &mut gpu, tasks.as_deref_mut());
        } else {
            if let Some(report) = tasks.as_deref_mut() {
                report.register(&path);
            }
            gpu.percent = n("gpu_busy_percent").map(|n| n.min(100) as f32);
            gpu.vram = n("mem_info_vram_total").unwrap_or(0);
            gpu.used = n("mem_info_vram_used").unwrap_or(0);
            if let Some(dir) = names(path.join("hwmon")).next() {
                let p = path.join("hwmon").join(dir);
                gpu.temp = number(p.join("temp1_input")).map(|n| n as f32 / 1000.);
                gpu.ppt = value(p.join("power1_label")).eq_ignore_ascii_case("ppt");
                gpu.power = number(p.join("power1_average"))
                    .or_else(|| number(p.join("power1_input")))
                    .map(|n| n as f32 / 1e6)
                    .filter(|w| *w <= 4096.)
            }
        }
        gpus.push(gpu)
    }
    gpus
}
pub fn sensors(s: &mut Snapshot, last: Option<&Snapshot>, refresh: bool) {
    s.gpus = devices(None);
    s.speeds = s
        .cpus
        .iter()
        .filter_map(|c| c.number)
        .take(512)
        .map(|id| {
            number(format!(
                "/sys/devices/system/cpu/cpu{id}/cpufreq/scaling_cur_freq"
            ))
            .unwrap_or_default()
                / 1000
        })
        .collect();
    // Some hwmon drivers perform a slow bus transaction per sensor. Don't
    // serialize every graph sample behind DIMM, Wi-Fi and NVMe temperatures.
    if let Some(old) =
        last.filter(|v| !refresh && v.sensors_at.is_some_and(|at| at.elapsed().as_secs() < 10))
    {
        s.sensors_at = old.sensors_at;
        s.sensors.clone_from(&old.sensors);
        return;
    }
    s.sensors_at = s.at;
    for device in names("/sys/class/hwmon").take(128) {
        let p = Path::new("/sys/class/hwmon").join(&device);
        let name = value(p.join("name"));
        // Avoid polling a sleeping drive or a runtime-suspended discrete GPU.
        if name.contains("drivetemp") || sleeping(&p.join("device")) {
            continue;
        }
        for file in names(&p)
            .filter(|v| v.ends_with("_input") && (v.starts_with("temp") || v.starts_with("fan")))
            .take(64)
        {
            if name == "nvme" && file != "temp1_input" {
                continue;
            }
            let Some(n) = number(p.join(&file)) else {
                continue;
            };
            let label = file.trim_end_matches("_input");
            let desc = value(p.join(format!("{label}_label")));
            let name = format!("{name} {}", if desc.is_empty() { label } else { &desc });
            let val = if file.starts_with("fan") {
                format!("{n} rpm")
            } else {
                if n > 160000 || n == 0 {
                    continue;
                }
                format!("{:.1} °C", n as f32 / 1000.)
            };
            s.sensors.push((name, val))
        }
    }
    s.sensors.sort_unstable();
}

// Optional NVIDIA telemetry without starting a helper each tick. Use the
// stable NVML C ABI and select only a DRM card that's currently awake.
mod nvidia {
    use super::Gpu;
    use libloading::Library;
    use std::{
        ffi::{CString, c_char, c_void},
        sync::OnceLock,
    };
    type Device = *mut c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Usage {
        gpu: u32,
        mem: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }
    static NVML: OnceLock<Option<Library>> = OnceLock::new();
    pub fn fill(id: &str, gpu: &mut Gpu, tasks: Option<&mut crate::monitor::gpu::Report>) {
        let Ok(pci) = CString::new(id) else { return };
        // All symbols are called while their Library lives, and no device
        // handle escapes this call. Every driver response is optional.
        unsafe {
            let Some(lib) = NVML.get_or_init(|| Library::new("libnvidia-ml.so.1").ok()) else {
                return;
            };
            let (Ok(init), Ok(shutdown)) = (
                lib.get::<unsafe extern "C" fn() -> i32>(b"nvmlInit_v2\0"),
                lib.get::<unsafe extern "C" fn() -> i32>(b"nvmlShutdown\0"),
            ) else {
                return;
            };
            // v2 initializes devices lazily, on handle lookup. NO_ATTACH
            // hides even an awake card from PCI lookup on current drivers.
            // The caller checks runtime power before looking up this card.
            if init() != 0 {
                return;
            }
            struct Shutdown(unsafe extern "C" fn() -> i32);
            impl Drop for Shutdown {
                fn drop(&mut self) {
                    unsafe {
                        (self.0)();
                    }
                }
            }
            let _guard = Shutdown(*shutdown);
            let Ok(get) = lib.get::<unsafe extern "C" fn(*const c_char, *mut Device) -> i32>(
                b"nvmlDeviceGetHandleByPciBusId_v2\0",
            ) else {
                return;
            };
            let mut dev = std::ptr::null_mut();
            if get(pci.as_ptr(), &mut dev) != 0 || dev.is_null() {
                return;
            }
            if let Some(report) = tasks {
                clients(lib, dev, gpu.card, report);
            }
            if let Ok(f) = lib.get::<unsafe extern "C" fn(Device, *mut c_char, u32) -> i32>(
                b"nvmlDeviceGetName\0",
            ) {
                let mut buf = [0u8; 128];
                if f(dev, buf.as_mut_ptr().cast(), 128) == 0 {
                    let len = buf.iter().position(|n| *n == 0).unwrap_or(buf.len());
                    gpu.name = String::from_utf8_lossy(&buf[..len]).into_owned()
                }
            }
            if let Ok(f) = lib.get::<unsafe extern "C" fn(Device, *mut Usage) -> i32>(
                b"nvmlDeviceGetUtilizationRates\0",
            ) {
                let mut usage = Usage::default();
                if f(dev, &mut usage) == 0 {
                    gpu.percent = Some(usage.gpu.min(100) as f32)
                }
            }
            if let Ok(f) = lib.get::<unsafe extern "C" fn(Device, *mut Memory) -> i32>(
                b"nvmlDeviceGetMemoryInfo\0",
            ) {
                let mut m = Memory::default();
                if f(dev, &mut m) == 0 {
                    gpu.vram = m.total;
                    gpu.used = m.used
                }
            }
            let mut n = 0;
            if let Ok(f) = lib.get::<unsafe extern "C" fn(Device, u32, *mut u32) -> i32>(
                b"nvmlDeviceGetTemperature\0",
            ) && f(dev, 0, &mut n) == 0
            {
                gpu.temp = Some(n as f32)
            }
            if let Ok(f) = lib
                .get::<unsafe extern "C" fn(Device, *mut u32) -> i32>(b"nvmlDeviceGetPowerUsage\0")
                && f(dev, &mut n) == 0
            {
                gpu.power = Some(n as f32 / 1000.)
            }
        }
    }

    // NVML's _v3 process entry points use nvmlProcessInfo_v2_t on Linux.
    // Do not use the unversioned entry points with their smaller stride.
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Client {
        pid: u32,
        memory: u64,
        instance: u32,
        compute_instance: u32,
    }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Sample {
        pid: u32,
        at: u64,
        sm: u32,
        memory: u32,
        encode: u32,
        decode: u32,
    }
    unsafe fn clients(
        lib: &Library,
        dev: Device,
        card: u32,
        report: &mut crate::monitor::gpu::Report,
    ) {
        use std::{
            collections::HashMap,
            time::{SystemTime, UNIX_EPOCH},
        };
        type List = unsafe extern "C" fn(Device, *mut u32, *mut Client) -> i32;
        type Read = unsafe extern "C" fn(Device, *mut Sample, *mut u32, u64) -> i32;
        let mut owners = HashMap::new();
        // A process using both graphics and compute is reported twice.
        for name in [
            c"nvmlDeviceGetGraphicsRunningProcesses_v3",
            c"nvmlDeviceGetComputeRunningProcesses_v3",
        ] {
            let Ok(list) = (unsafe { lib.get::<List>(name.to_bytes_with_nul()) }) else {
                continue;
            };
            let mut entries = vec![Client::default(); 64];
            for _ in 0..2 {
                let mut count = entries.len() as u32;
                let ret = unsafe { list(dev, &mut count, entries.as_mut_ptr()) };
                if ret == 7 && count <= 4096 && count as usize > entries.len() {
                    entries.resize(count as usize, Client::default());
                    continue;
                }
                if ret == 0 {
                    for p in entries.iter().take(count as usize) {
                        if p.pid != 0 {
                            let memory = (p.memory != u64::MAX).then_some(p.memory);
                            let current = owners.entry(p.pid).or_insert(None);
                            *current = (*current).max(memory);
                        }
                    }
                }
                break;
            }
        }
        if owners.is_empty() {
            return;
        }
        let mut busy = HashMap::new();
        if let Ok(samples) = unsafe { lib.get::<Read>(b"nvmlDeviceGetProcessUtilization\0") } {
            let since = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros()
                .saturating_sub(1_500_000) as u64;
            let mut data = vec![Sample::default(); (owners.len() * 8).clamp(64, 8192)];
            for _ in 0..2 {
                let mut count = data.len() as u32;
                let ret = unsafe { samples(dev, data.as_mut_ptr(), &mut count, since) };
                if ret == 7 && count <= 8192 && count as usize > data.len() {
                    data.resize(count as usize, Sample::default());
                    continue;
                }
                if ret == 0 {
                    for s in data.iter().take(count as usize) {
                        let Some(usage) = [s.sm, s.encode, s.decode]
                            .into_iter()
                            .filter(|&v| v <= 100)
                            .max()
                        else {
                            continue;
                        };
                        let latest = busy.entry(s.pid).or_insert((0u64, 0u32));
                        *latest = (*latest).max((s.at, usage));
                    }
                }
                break;
            }
        }
        for (pid, mem) in owners {
            report.add(Some(card), pid, mem, busy.get(&pid).map(|&(_, n)| n as f32));
        }
    }
}
