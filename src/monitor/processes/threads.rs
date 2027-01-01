//! Per-thread counters only for the process the user is inspecting. Both
//! layers use kernel start ticks so a reused PID or TID starts a fresh sample.
use super::*;

const LIMIT: usize = 4096;

pub struct Thread {
    pub id: Identity,
    pub name: String,
    pub state: &'static str,
    pub core: Option<u32>,
    pub nice: i32,
    pub elapsed: f64,
    pub cpu: Option<f32>,
    ticks: u64,
}
pub struct Threads {
    pub owner: Identity,
    pub data: Vec<Thread>,
    pub truncated: bool,
    at: Instant,
}
impl Threads {
    pub fn read(owner: Identity, previous: Option<&Self>) -> Result<Self> {
        ensure!(
            read(owner.pid, 1).is_some_and(|p| p.id == owner),
            "Process ended"
        );
        let at = Instant::now();
        let previous = previous.filter(|s| s.owner == owner);
        let old = previous
            .into_iter()
            .flat_map(|v| &v.data)
            .map(|t| (t.id, t.ticks))
            .collect::<HashMap<_, _>>();
        let seconds = previous
            .map(|p| at.saturating_duration_since(p.at).as_secs_f64())
            .unwrap_or_default()
            .max(0.001);
        let hz = sysconf(libc::_SC_CLK_TCK, 100) as f64;
        let mut data = Vec::new();
        let mut truncated = false;
        for entry in fs::read_dir(format!("/proc/{}/task", owner.pid))?
            .flatten()
            .take(LIMIT + 1)
        {
            if data.len() == LIMIT {
                truncated = true;
                break;
            }
            let Ok(file) = fs::File::open(entry.path().join("stat")) else {
                continue;
            };
            let mut buf = Vec::with_capacity(512);
            if file.take(4096).read_to_end(&mut buf).is_err() {
                continue;
            }
            let Some(mut t) = parse(&String::from_utf8_lossy(&buf), hz) else {
                continue;
            };
            t.cpu = old.get(&t.id).map(|ticks| {
                (t.ticks.saturating_sub(*ticks) as f64 * 100. / hz / seconds).min(100.) as f32
            });
            data.push(t);
        }
        ensure!(
            read(owner.pid, 1).is_some_and(|p| p.id == owner),
            "Process ended"
        );
        Ok(Self {
            owner,
            data,
            truncated,
            at,
        })
    }
}
fn parse(line: &str, hz: f64) -> Option<Thread> {
    let p = stat(line, 1)?;
    let core = line
        .rsplit_once(") ")?
        .1
        .split_ascii_whitespace()
        .nth(36)
        .and_then(|s| s.parse().ok());
    Some(Thread {
        id: p.id,
        state: p.state_name(),
        name: p.name,
        core,
        nice: p.nice,
        elapsed: p.ticks as f64 / hz,
        cpu: None,
        ticks: p.ticks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thread_id_counters_and_cpu_position() {
        let mut fields = vec!["0"; 40];
        fields[0] = "S";
        fields[11] = "121";
        fields[12] = "9";
        fields[16] = "-7";
        fields[19] = "2020451";
        fields[36] = "19";
        let e = parse(&format!("301 (Thread) Render) {}", fields.join(" ")), 100.).unwrap();
        assert_eq!(e.name, "Thread) Render");
        assert_eq!(
            e.id,
            Identity {
                pid: 301,
                start: 2020451
            }
        );
        assert_eq!(e.core, Some(19));
        assert_eq!(e.nice, -7);
        assert_eq!(e.elapsed, 1.3);
    }
    #[test]
    fn own_threads_appear_and_reused_ids_are_rejected() -> Result<()> {
        let id = read(std::process::id(), 1).unwrap().id;
        let first = Threads::read(id, None)?;
        assert!(first.data.iter().any(|t| t.id == id));
        let after = Threads::read(id, Some(&first))?;
        assert!(after.data.iter().any(|t| t.id == id && t.cpu.is_some()));
        assert!(
            Threads::read(
                Identity {
                    start: id.start + 1,
                    ..id
                },
                Some(&first)
            )
            .is_err()
        );
        Ok(())
    }
}
