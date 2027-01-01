//! Service activation times for the current boot / user manager. These are
//! concurrent intervals and must never be added together as boot delay.
use super::*;
#[derive(Clone, Debug)]
pub struct Activation {
    pub manager: Manager,
    pub name: String,
    pub micros: u64,
}
pub fn duration(us: u64) -> String {
    match us {
        0..=999 => "<1 ms".into(),
        1000..=999999 => format!("{} ms", us / 1000),
        1000000..=59999999 => format!("{:.2} s", us as f64 / 1e6),
        _ => format!("{}m {}s", us / 60_000_000, us / 1_000_000 % 60),
    }
}

fn interval(s: &str) -> Option<u64> {
    let units = [
        ("min", 60e6),
        ("ms", 1e3),
        ("us", 1.),
        ("µs", 1.),
        ("s", 1e6),
        ("h", 3600e6),
    ];
    let mut total = 0.;
    for part in s.split_whitespace() {
        let (number, scale) = units
            .iter()
            .find_map(|(k, scale)| Some((part.strip_suffix(k)?, *scale)))?;
        total += number.parse::<f64>().ok()? * scale;
    }
    (total > 0. && total.is_finite() && total < u64::MAX as f64).then_some(total.round() as u64)
}
fn parse(m: Manager, text: &str) -> Vec<Activation> {
    #[derive(serde::Deserialize)]
    struct Entry {
        unit: String,
        time: u64,
    }
    let data: Vec<Entry> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).unwrap_or_default()
    } else {
        text.lines()
            .filter_map(|line| {
                let (s, name) = line.trim().rsplit_once(char::is_whitespace)?;
                Some(Entry {
                    unit: name.to_string(),
                    time: interval(s)?,
                })
            })
            .collect()
    };
    data.into_iter()
        .filter(|e| service_name(&e.unit) && e.time > 0 && e.time < u64::MAX)
        .map(|e| Activation {
            manager: m,
            name: e.unit,
            micros: e.time,
        })
        .collect()
}
fn read_scope(manager: Manager) -> Vec<Activation> {
    let result = system::query(
        "systemd-analyze",
        &[manager.flag(), "--no-pager", "--json=short", "blame"],
        4,
        4 << 20,
        &[0],
    )
    .or_else(|_| {
        system::query(
            "systemd-analyze",
            &[manager.flag(), "--no-pager", "blame"],
            3,
            4 << 20,
            &[0],
        )
    });
    result.map(|text| parse(manager, &text)).unwrap_or_default()
}
pub fn read() -> Vec<Activation> {
    if runner::executable("systemd-analyze").is_none() || !systemd_running() {
        return Vec::new();
    }
    let mut services = std::thread::scope(|s| {
        let user = s.spawn(|| read_scope(Manager::User));
        let mut list = read_scope(Manager::System);
        list.extend(user.join().unwrap_or_default());
        list
    });
    services.sort_unstable_by(|a, b| b.micros.cmp(&a.micros).then(a.name.cmp(&b.name)));
    services
}
/// systemd-xdg-autostart-generator uses the desktop file ID, with
/// systemd-style escaping. Never match a same-named system unit.
pub fn desktop_service(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.as_encoded_bytes();
    let mut name = String::from("app-");
    for &b in stem {
        if b.is_ascii_alphanumeric() || b"._:".contains(&b) {
            name.push(b as char)
        } else {
            use std::fmt::Write;
            write!(&mut name, "\\x{b:02x}").ok()?;
        }
    }
    name.push_str("@autostart.service");
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boot_time_is_not_uptime() {
        let v = parse(
            Manager::User,
            r#"[{"unit":"box.service","time":440050},{"unit":"a.device","time":300000},{"unit":"timer.service","time":0}]"#,
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].micros, 440050);
        assert_eq!(duration(v[0].micros), "440 ms");
        let v = parse(
            Manager::System,
            "   1min 2.400s box.service\n   5ms   queue.service\n   50µs sync.service\n  40s *.service\n   0.4s dev.mount\n",
        );
        assert_eq!(
            v.iter().map(|e| e.micros).collect::<Vec<_>>(),
            [62400000, 5000, 50]
        );
        assert_eq!(duration(v[0].micros), "1m 2s");
        assert_eq!(
            desktop_service(Path::new("/etc/xdg/autostart/notify-me.desktop")).as_deref(),
            Some(r"app-notify\x2dme@autostart.service")
        );
    }
}
