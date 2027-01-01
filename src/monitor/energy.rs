//! Attribute a bounded share of *measured* package and discrete GPU power.
//! Linux exposes no general per-PID joule counter. A process without useful
//! meter data gets an activity rating only. Display power, radios, background
//! drain and idle package power are deliberately left unassigned.
use super::*;
use std::time::Duration;

#[derive(Default, Debug, Clone, Copy)]
pub struct Energy {
    pub watts: Option<f32>,
    pub mwh: f64,
    pub seconds: f32,
    pub activity: f32,
    pub cpu: bool,
    pub gpu: bool,
}
impl Energy {
    pub fn merge(&mut self, child: Self) {
        if let Some(n) = child.watts {
            self.watts = Some(self.watts.unwrap_or_default() + n);
        }
        self.cpu |= child.cpu;
        self.gpu |= child.gpu;
        self.activity += child.activity;
        self.mwh += child.mwh;
        self.seconds = self.seconds.max(child.seconds);
    }
    pub fn rating(self) -> &'static str {
        match self.activity {
            v if v < 0.1 => "Idle",
            v if v < 8. => "Low",
            v if v < 45. => "Moderate",
            _ => "High",
        }
    }
    pub fn display(self) -> String {
        match self.watts {
            Some(w) if w < 0.001 => "<1 mW".into(),
            Some(w) if w < 1. => format!("{:.0} mW", w * 1000.),
            Some(w) => format!("{w:.1} W"),
            None => self.rating().into(),
        }
    }
    pub fn source(self) -> &'static str {
        match (self.cpu, self.gpu) {
            (true, true) => "CPU package and discrete GPU",
            (true, false) => "CPU package",
            (false, true) => "Discrete GPU",
            _ => "CPU and available GPU activity",
        }
    }
    fn accumulate(&mut self, previous: Self, seconds: f64) {
        self.mwh = previous.mwh;
        self.seconds = previous.seconds;
        // Gaps, suspended sampling and the first sample after a page change
        // must never be extrapolated as if the application ran continuously.
        if let Some(w) = self.watts
            && previous.watts.is_some()
            && (0.001..=8.).contains(&seconds)
        {
            self.mwh += w as f64 * seconds / 3.6;
            self.seconds += seconds as f32;
        }
    }
}

#[derive(Default, Clone, Copy)]
pub struct Battery {
    at: Option<Instant>,
    pub discharge: Option<f32>,
}
fn discharge(root: &Path) -> Option<f32> {
    let mut watts = 0.;
    for name in names(root).take(64) {
        let dir = root.join(name);
        if value(dir.join("type")) != "Battery"
            || value(dir.join("status")) != "Discharging"
            || value(dir.join("scope")) == "Device"
        {
            continue;
        }
        let power = number(dir.join("power_now"))
            .filter(|n| *n > 0)
            .map(|n| n as f64 / 1e6)
            .or_else(|| {
                Some(
                    number(dir.join("current_now"))? as f64
                        * number(dir.join("voltage_now"))? as f64
                        / 1e12,
                )
            })?;
        watts += power;
    }
    (0.1..=2048.).contains(&watts).then_some(watts as f32)
}
impl Battery {
    pub(super) fn read(last: Option<&Snapshot>, now: Instant) -> Self {
        if let Some(b) = last.map(|s| s.battery)
            && b.at
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(5))
        {
            return b;
        }
        Self {
            at: Some(now),
            discharge: discharge(Path::new("/sys/class/power_supply")),
        }
    }
}

impl Snapshot {
    pub(super) fn estimate_energy(&mut self, last: Option<&Self>, gpu: &HashMap<(u32, u32), f32>) {
        let now = self.at.unwrap_or_else(Instant::now);
        self.battery = Battery::read(last, now);
        let dt = last
            .and_then(|s| s.at)
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or_default();
        let cpu = self
            .cpus
            .first()
            .zip(self.power.watts)
            .filter(|(_, watts)| watts.is_finite() && *watts > 0. && self.cpus.len() > 1)
            .map(|(cpu, watts)| {
                let used = cpu.busy.clamp(0., 100.) * (self.cpus.len() - 1) as f32;
                let observed = self.processes.values().map(|p| p.cpu).sum::<f32>();
                watts * (cpu.busy / 100.).clamp(0., 1.) / used.max(observed).max(0.001)
            });
        for p in self.processes.values_mut() {
            let comparable = last
                .and_then(|s| s.processes.get(&p.id.pid))
                .is_some_and(|old| old.id == p.id);
            p.energy = Energy {
                activity: p.cpu + p.graphics.busy.unwrap_or_default(),
                watts: cpu.filter(|_| comparable).map(|scale| p.cpu * scale),
                cpu: cpu.is_some() && comparable,
                ..Default::default()
            };
        }
        for card in &self.gpus {
            // An APU may publish PPT for the same die as the CPU. Only use
            // board counters that can safely be attributed independently.
            let Some(watts) = card
                .power
                .filter(|w| !card.ppt && (0.01..=4096.).contains(w))
            else {
                continue;
            };
            let owners = gpu.iter().filter(|((n, _), _)| *n == card.card);
            let observed = owners.clone().map(|(_, n)| *n).sum::<f32>();
            let used = card.percent.unwrap_or(observed).clamp(0., 100.);
            let scale = watts * (used / 100.) / used.max(observed).max(0.001);
            for ((_, pid), busy) in owners {
                if let Some(p) = self.processes.get_mut(pid) {
                    p.energy.gpu = true;
                    p.energy.watts = Some(p.energy.watts.unwrap_or_default() + busy * scale);
                }
            }
        }
        for p in self.processes.values_mut() {
            if let Some(old) = last
                .and_then(|s| s.processes.get(&p.id.pid))
                .filter(|q| p.id == q.id)
            {
                p.energy.accumulate(old.energy, dt);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_domains_idle_and_reused_pids() {
        let mut old = Snapshot {
            at: Some(Instant::now()),
            ..Default::default()
        };
        let mut next = Snapshot {
            at: old.at.map(|t| t + Duration::from_secs(2)),
            cpus: vec![
                Cpu {
                    busy: 50.,
                    ..Default::default()
                },
                Cpu::default(),
                Cpu::default(),
            ],
            gpus: vec![
                Gpu {
                    card: 1,
                    power: Some(20.),
                    percent: Some(50.),
                    ..Default::default()
                },
                Gpu {
                    card: 2,
                    power: Some(30.),
                    ppt: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        next.power.watts = Some(30.);
        for pid in 10..=12 {
            let id = Identity { pid, start: 100 };
            let prev = old.processes.entry(pid).or_default();
            prev.id = id;
            prev.energy.watts = Some(3.);
            let curr = next.processes.entry(pid).or_default();
            curr.id = id;
            curr.cpu = if pid == 10 { 75. } else { 25. };
        }
        next.processes.get_mut(&12).unwrap().id.start += 1;
        next.estimate_energy(
            Some(&old),
            &HashMap::from([((1, 10), 55.), ((1, 11), 55.), ((2, 10), 100.)]),
        );
        assert_eq!(next.processes[&12].energy.watts, None);
        let e = next.processes[&10].energy;
        assert!((e.watts.unwrap() - 14.).abs() < 0.001);
        assert!((e.mwh - 14. / 1.8).abs() < 0.001);
        assert_eq!(e.seconds, 2.);
        assert_eq!(next.processes[&12].energy.seconds, 0.);
        let mut stale = e;
        stale.accumulate(e, 30.);
        assert_eq!(e.mwh, stale.mwh);
    }

    #[test]
    fn only_count_discharging_system_batteries() {
        let temp = tempfile::tempdir().unwrap();
        let b = temp.path().join("BAT0");
        fs::create_dir(&b).unwrap();
        for (file, val) in [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("current_now", "1500000"),
            ("voltage_now", "12000000"),
        ] {
            fs::write(b.join(file), val).unwrap();
        }
        assert_eq!(discharge(temp.path()), Some(18.));
        fs::write(b.join("power_now"), "10000000").unwrap();
        assert_eq!(discharge(temp.path()), Some(10.));
        fs::write(b.join("status"), "Charging").unwrap();
        assert_eq!(discharge(temp.path()), None);
    }
}
