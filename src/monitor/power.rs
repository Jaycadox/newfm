//! Package energy is cumulative in µJ. Use the actual measurement interval,
//! never a configured polling interval, and never add subdomains to packages.
//! No periodic task may request authentication. Optional access holds just
//! read streams for the discovered package counters while Performance is open.
//! An optional background grant is sampled only by an active monitor.
use super::*;
use gio::{Cancellable, prelude::*};
use std::{
    sync::{
        Arc,
        mpsc::{self, SyncSender},
    },
    time::Duration,
};

#[derive(Clone, Debug, PartialEq)]
struct Meter {
    path: PathBuf,
    range: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
enum Source {
    Energy(Vec<Meter>),
    Power(Vec<PathBuf>),
    Missing,
}
#[derive(Default)]
pub struct Power {
    source: Option<Arc<Source>>,
    last: Option<(Instant, Vec<u64>)>,
    pub watts: Option<f32>,
    pub restricted: bool,
}
fn package(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    lower == "package"
        || lower.starts_with("package-")
        || lower.starts_with("package ")
        || lower.starts_with("esocket")
        || lower == "cpu package"
        || lower == "socket"
}

fn energy_devices(root: &Path) -> Vec<Meter> {
    let mut by_package = BTreeMap::new();
    for id in names(root).take(512) {
        if id.matches(':').count() != 1 {
            continue;
        }
        let dir = root.join(&id);
        let name = value(dir.join("name"));
        if !package(&name) {
            continue;
        }
        let path = dir.join("energy_uj");
        if !path.is_file() {
            continue;
        }
        let range = number(dir.join("max_energy_range_uj")).filter(|v| *v > 0);
        // Firmware may expose the same domain via both MMIO and MSR.
        let rank = id.contains("mmio");
        let entry = by_package.entry(name).or_insert_with(|| {
            (
                rank,
                Meter {
                    path: path.clone(),
                    range,
                },
            )
        });
        if entry.0 && !rank {
            *entry = (rank, Meter { path, range });
        }
    }
    by_package.into_values().map(|(_, v)| v).collect()
}

fn ids(meters: &[Meter]) -> Option<Vec<&str>> {
    let root = Path::new("/sys/class/powercap");
    #[cfg(feature = "ui-test")]
    let injected = std::env::var_os("NEWFM_TEST_POWERCAP");
    #[cfg(feature = "ui-test")]
    let root = injected.as_deref().map(Path::new).unwrap_or(root);
    meters
        .iter()
        .map(|m| {
            let path = m.path.strip_prefix(root).ok()?;
            let id = path.parent()?.to_str()?;
            (path.file_name()? == "energy_uj" && crate::meter_reader::valid_id(id)).then_some(id)
        })
        .collect()
}

pub(crate) fn restricted_ids() -> Vec<String> {
    // Respect a readable hwmon alternative and never ask for permissions
    // when the account can already see all packages.
    if let Source::Energy(meters) = detect()
        && meters.iter().any(|m| number(&m.path).is_none())
        && let Some(keys) = ids(&meters)
    {
        return keys.into_iter().map(String::from).collect();
    }
    Vec::new()
}

fn hwmon(root: &Path) -> Option<Source> {
    let mut power = Vec::new();
    let mut energy = Vec::new();
    for name in names(root).take(128) {
        let path = root.join(name);
        // A battery, GPU board or wall meter isn't CPU power.
        let chip = value(path.join("name"));
        if !matches!(
            chip.as_str(),
            "amd_energy"
                | "k10temp"
                | "fam15h_power"
                | "zenpower"
                | "coretemp"
                | "peci_cpupower"
                | "amd_cpu"
                | "cpu_thermal"
                | "intel_powerclamp"
        ) || hardware::sleeping(&path.join("device"))
        {
            continue;
        }
        for i in 1..=64 {
            let key = format!("power{i}");
            let avg = path.join(format!("{key}_average"));
            let now = path.join(format!("{key}_input"));
            if !avg.is_file() && !now.is_file() {
                break;
            }
            let label = value(path.join(format!("{key}_label")));
            if package(&label)
                || label.eq_ignore_ascii_case("ppt")
                || chip == "fam15h_power" && i == 1
            {
                if number(&avg).is_some() {
                    power.push(avg)
                } else if number(&now).is_some() {
                    power.push(now)
                }
            }
        }
        for input in names(&path)
            .filter(|s| s.starts_with("energy") && s.ends_with("_input"))
            .take(512)
        {
            let prefix = input.trim_end_matches("_input");
            if package(&value(path.join(format!("{prefix}_label"))))
                && number(path.join(&input)).is_some()
            {
                energy.push(Meter {
                    path: path.join(input),
                    range: None,
                })
            }
        }
    }
    if !power.is_empty() {
        power.sort();
        Some(Source::Power(power))
    } else if !energy.is_empty() {
        energy.sort_by(|a, b| a.path.cmp(&b.path));
        Some(Source::Energy(energy))
    } else {
        None
    }
}

fn detect() -> Source {
    #[cfg(feature = "ui-test")]
    if let Some(path) = std::env::var_os("NEWFM_TEST_POWERCAP") {
        let meters = energy_devices(Path::new(&path));
        if !meters.is_empty() {
            return Source::Energy(meters);
        }
    }
    let meters = energy_devices(Path::new("/sys/class/powercap"));
    if (meters.is_empty() || meters.iter().any(|m| number(&m.path).is_none()))
        && let Some(direct) = hwmon(Path::new("/sys/class/hwmon"))
    {
        return direct;
    }
    if meters.is_empty() {
        Source::Missing
    } else {
        Source::Energy(meters)
    }
}

fn rate(devices: &[Meter], old: &[u64], current: &[u64], interval: Duration) -> Option<f32> {
    let seconds = interval.as_secs_f64();
    if !(0.05..=20.).contains(&seconds)
        || old.len() != devices.len()
        || current.len() != devices.len()
        || devices.is_empty()
    {
        return None;
    }
    let mut watts = 0.;
    for ((dev, &a), &b) in devices.iter().zip(old).zip(current) {
        let delta = match b.checked_sub(a) {
            Some(n) => n,
            None => {
                let range = dev.range?;
                // Counter reset or power state change away from rollover.
                if a < range - range / 5 || b > range / 5 {
                    return None;
                }
                range.checked_sub(a)?.checked_add(b)?
            }
        };
        let w = delta as f64 / (1e6 * seconds);
        if w > 4096. {
            return None;
        }
        watts += w;
    }
    Some(watts as f32)
}

impl Power {
    pub fn sample(previous: Option<&Self>, refresh: bool, access: Option<&Access>) -> Self {
        let source = previous
            .filter(|_| !refresh)
            .and_then(|p| p.source.clone())
            .unwrap_or_else(|| Arc::new(detect()));
        let mut out = Self {
            source: Some(source.clone()),
            ..Default::default()
        };
        match source.as_ref() {
            Source::Power(files) => {
                let total = files
                    .iter()
                    .try_fold(0u64, |sum, path| sum.checked_add(number(path)?));
                out.watts = total
                    .map(|v| v as f32 / 1e6)
                    .filter(|w| *w <= 4096. * files.len() as f32);
            }
            Source::Energy(meters) => {
                let old = previous.filter(|p| p.source.as_ref() == Some(&source));
                let reading = if let Some(access) = access.filter(|a| a.source == source) {
                    access.read()
                } else {
                    let direct = if !refresh && old.is_some_and(|p| p.restricted) {
                        None
                    } else {
                        meters
                            .iter()
                            .map(|m| number(&m.path))
                            .collect::<Option<Vec<_>>>()
                    };
                    // A one-off prepared process snapshot never activates
                    // the reader. Only live sampling can need a second value.
                    direct.or_else(|| {
                        previous?;
                        crate::service::meter::sample(&ids(meters)?)
                    })
                };
                let Some(current) = reading else {
                    out.restricted =
                        meters.iter().all(|m| m.path.is_file()) && ids(meters).is_some();
                    return out;
                };
                let now = Instant::now();
                if let Some((at, values)) = old.and_then(|p| p.last.as_ref()) {
                    out.watts = rate(meters, values, &current, now.saturating_duration_since(*at));
                }
                out.last = Some((now, current));
            }
            Source::Missing => {}
        }
        out
    }
    pub fn authorize(&self) -> Result<Access> {
        ensure!(self.restricted, "No restricted CPU energy meter");
        let source = self.source.clone().context("No package meter")?;
        let Source::Energy(meters) = source.as_ref() else {
            anyhow::bail!("No energy meter")
        };
        ensure!(meters.iter().all(|m|m.path.starts_with("/sys/class/powercap") && m.path.ends_with("energy_uj")), "Unexpected energy source");
        Access::start(source, crate::admin::authorize)
    }
}

type Reply = SyncSender<Option<Vec<u64>>>;
#[derive(Clone)]
pub struct Access {
    source: Arc<Source>,
    request: SyncSender<Reply>,
}
impl Access {
    // GIO streams are confined to the owning thread. After the one explicit
    // request, all the sampler can do is rewind and read the same streams.
    fn start(source: Arc<Source>, open: fn(&Path) -> Result<gio::File>) -> Result<Self> {
        let (ready, started) = mpsc::sync_channel(1);
        let (request, work) = mpsc::sync_channel::<Reply>(1);
        let set = source.clone();
        std::thread::Builder::new()
            .name("cpu-energy".into())
            .spawn(move || {
                let Source::Energy(meters) = set.as_ref() else {
                    return;
                };
                let streams = meters
                    .iter()
                    .map(|meter| {
                        let file = open(&meter.path)?;
                        let stream = file.read(Cancellable::NONE)?;
                        ensure!(
                            stream.can_seek(),
                            "The energy counter doesn't support repeated reads"
                        );
                        read_number(&stream)?;
                        Ok(stream)
                    })
                    .collect::<Result<Vec<_>>>();
                let streams = match streams {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                if ready.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(reply) = work.recv() {
                    let readings = streams.iter().map(read_number).collect::<Result<Vec<_>>>();
                    let failed = readings.is_err();
                    let _ = reply.send(readings.ok());
                    if failed {
                        break;
                    }
                }
            })?;
        started
            .recv_timeout(Duration::from_secs(110))
            .context("CPU power authorization timed out")??;
        Ok(Self { source, request })
    }
    fn read(&self) -> Option<Vec<u64>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.request.try_send(reply).ok()?;
        rx.recv_timeout(Duration::from_millis(200)).ok().flatten()
    }
}
fn read_number(s: &gio::FileInputStream) -> Result<u64> {
    s.seek(0, gio::glib::SeekType::Set, Cancellable::NONE)?;
    let mut bytes = [0u8; 64];
    let len = gio::prelude::InputStreamExtManual::read(s, &mut bytes, Cancellable::NONE)?;
    Ok(std::str::from_utf8(&bytes[..len])?.trim().parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watts_use_real_interval_rollover_and_all_packages() {
        let m = Meter {
            path: PathBuf::new(),
            range: Some(100_000_000),
        };
        let meters = [m.clone(), m];
        let sample = |a, b, ms| {
            rate(
                &meters,
                &[90_000_000, 33_000_000],
                &[a, b],
                Duration::from_millis(ms),
            )
        };
        assert_eq!(sample(5_000_000, 48_000_000, 500), Some(60.));
        assert_eq!(sample(5_000_000, 48_000_000, 1500), Some(20.));
        assert_eq!(sample(5_000_000, 2, 500), None);
        assert_eq!(sample(5_000_000, 48_000_000, 30000), None);
        assert_eq!(sample(5_000_000, 48_000_000, 1), None);
    }
    #[test]
    fn ignores_subdomains_and_duplicate_package_interfaces() {
        let dir = tempfile::tempdir().unwrap();
        for (name, label) in [
            ("intel-rapl:0", "package-0"),
            ("intel-rapl:0:0", "core"),
            ("intel-rapl-mmio:0", "package-0"),
            ("intel-rapl:1", "package-1"),
            ("intel-rapl:2", "psys"),
        ] {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            fs::write(root.join("name"), label).unwrap();
            fs::write(root.join("energy_uj"), "40500300\n").unwrap();
        }
        let devices = energy_devices(dir.path());
        assert_eq!(devices.len(), 2);
        assert!(devices[0].path.ends_with("intel-rapl:0/energy_uj"));
        assert!(devices[1].path.ends_with("intel-rapl:1/energy_uj"));
        let update = devices[0].path.clone();
        let source = Arc::new(Source::Energy(devices));
        let link = Access::start(source, |p| Ok(gio::File::for_path(p))).unwrap();
        assert_eq!(link.read(), Some(vec![40500300, 40500300]));
        fs::write(&update, "45500300\n").unwrap();
        assert_eq!(link.read(), Some(vec![45500300, 40500300]));
        fs::remove_file(&update).unwrap();
        fs::write(&update, "9999\n").unwrap();
        assert_eq!(link.read(), Some(vec![45500300, 40500300]));
    }
    #[test]
    fn power_meter_never_substitutes_wall_battery_or_gpu() {
        let dir = tempfile::tempdir().unwrap();
        for (name, label) in [
            ("amdgpu", "PPT"),
            ("BAT0", "Package"),
            ("zenpower", "SVI2_P_Core"),
        ] {
            let d = dir.path().join(name);
            fs::create_dir(&d).unwrap();
            fs::write(d.join("name"), name).unwrap();
            fs::write(d.join("power1_label"), label).unwrap();
            fs::write(d.join("power1_input"), "17000000").unwrap();
        }
        assert!(hwmon(dir.path()).is_none());
        fs::write(dir.path().join("zenpower/power1_label"), "PPT").unwrap();
        let p = Power {
            source: hwmon(dir.path()).map(Arc::new),
            ..Default::default()
        };
        assert_eq!(Power::sample(Some(&p), false, None).watts, Some(17.));
    }
}
