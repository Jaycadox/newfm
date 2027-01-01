use super::*;
mod services;
mod threads;
use rustix::process::{self, Pid, PidfdFlags, Signal};
pub use services::Service;
use std::{cmp::Ordering, collections::HashSet, os::unix::fs::MetadataExt};
pub use threads::Threads;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Identity {
    pub pid: u32,
    pub start: u64,
}
impl Identity {
    // procfs never enumerates PID 0. This selection cannot be mistaken for
    // the first real thread in the group, even if that thread exits.
    pub const KERNEL: Self = Self { pid: 0, start: 0 };
}
#[derive(Debug, Default)]
pub struct Process {
    pub id: Identity,
    pub name: String,
    pub app: Option<usize>,
    pub state: char,
    pub kernel: bool,
    pub parent: u32,
    pub uid: u32,
    pub threads: u64,
    pub nice: i32,
    pub cpu: f32,
    pub graphics: GpuUse,
    pub service: Option<Service>,
    service_due: Option<Instant>,
    pub mem: u64,
    pub io: Option<Traffic>,
    ticks: u64,
}
impl Process {
    pub fn state_name(&self) -> &'static str {
        match self.state {
            'S' => "Sleeping",
            'R' => "Running",
            'D' => "Waiting for I/O",
            'Z' => "Zombie",
            'T' | 't' => "Paused",
            'I' => "Idle",
            'X' => "Exited",
            _ => "Unknown",
        }
    }
    pub fn ours(&self) -> bool {
        !self.kernel
            && self.uid == process::geteuid().as_raw()
            && self.id.pid > 1
            && self.id.pid != std::process::id()
    }
}
pub fn users() -> HashMap<u32, String> {
    // Never trigger NSS network lookups while refreshing the task list.
    string("/etc/passwd", 1 << 20)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            let user = parts.next()?;
            Some((parts.nth(1)?.parse().ok()?, user.to_string()))
        })
        .collect()
}
fn stat(text: &str, page_size: u64) -> Option<Process> {
    let (prefix, rest) = text.split_once(" (")?;
    let pid = prefix.parse().ok()?;
    let (comm, stat) = rest.rsplit_once(") ")?;
    let mut f = stat.split_ascii_whitespace();
    let state = f.next()?.chars().next()?;
    let parent = f.next()?.parse().ok()?;
    // /proc/pid/stat field 9 is task_struct::flags. Names, parent PID,
    // RSS and access to /proc/pid/exe are all ambiguous for this purpose.
    const PF_KTHREAD: u64 = 0x0020_0000;
    let kernel = num(f.nth(4)) & PF_KTHREAD != 0;
    let ticks = num(f.nth(4)).saturating_add(num(f.next()));
    let nice = f.nth(3)?.parse().ok()?;
    let threads = num(f.next());
    let start = f.nth(1)?.parse().ok()?;
    let mem = num(f.nth(1)).saturating_mul(page_size);
    Some(Process {
        id: Identity { pid, start },
        name: comm.replace(['\r', '\n', '\t'], " "),
        state,
        kernel,
        parent,
        ticks,
        nice,
        threads,
        mem,
        ..Default::default()
    })
}
fn sysconf(key: i32, default: u64) -> u64 {
    u64::try_from(unsafe { libc::sysconf(key) })
        .ok()
        .filter(|v| *v > 0)
        .unwrap_or(default)
}
fn read(pid: u32, page: u64) -> Option<Process> {
    let mut stat = fs::File::open(format!("/proc/{pid}/stat")).ok()?;
    let uid = stat.metadata().ok()?.uid();
    // Both stat and io are small procfs single-record files. One bounded
    // read avoids allocating and issuing a second read for EOF per task.
    let mut text = [0u8; 4096];
    let count = stat.read(&mut text).ok()?;
    let mut p = stat_line(&text[..count], page)?;
    p.uid = uid;
    Some(p)
}
/// Main-process sample for supervisors that do not expose cgroup totals.
pub fn service_process(pid: u32) -> Option<Process> {
    if pid <= 1 {
        return None;
    }
    read(pid, sysconf(libc::_SC_PAGESIZE, 4096))
}
fn stat_line(text: &[u8], page: u64) -> Option<Process> {
    stat(&String::from_utf8_lossy(text), page)
}
fn io(pid: u32) -> Option<Traffic> {
    let mut buf = [0u8; 1024];
    let count = fs::File::open(format!("/proc/{pid}/io"))
        .ok()?
        .read(&mut buf)
        .ok()?;
    let data = std::str::from_utf8(&buf[..count]).ok()?;
    let mut io = Traffic::default();
    for line in data.lines() {
        if let Some(v) = line.strip_prefix("read_bytes: ") {
            io.input = v.parse().ok()?
        } else if let Some(v) = line.strip_prefix("write_bytes: ") {
            io.output = v.parse().ok()?
        }
    }
    Some(io)
}
pub fn scan(
    last: Option<&Snapshot>,
    seconds: f64,
    with_io: bool,
    refresh: bool,
    apps: &std::sync::Arc<crate::apps::Database>,
) -> HashMap<u32, Process> {
    let hz = sysconf(libc::_SC_CLK_TCK, 100) as f64;
    let page = sysconf(libc::_SC_PAGESIZE, 4096);
    let mut result = HashMap::with_capacity(last.map(|s| s.processes.len()).unwrap_or(512));
    let uid = process::geteuid().as_raw();
    let now = Instant::now();
    for pid in names("/proc")
        .filter_map(|n| n.parse::<u32>().ok())
        .take(262144)
    {
        let Some(mut p) = read(pid, page) else {
            continue;
        };
        let old = last
            .and_then(|s| s.processes.get(&pid))
            .filter(|v| v.id == p.id);
        if let Some(old) = old {
            p.cpu = (100. * p.ticks.saturating_sub(old.ticks) as f64 / hz / seconds) as f32;
        }
        if with_io && p.mem > 0 {
            services::sample(&mut p, old.filter(|_| !refresh), uid, now);
            p.app = if let Some(old) = old.filter(|o| {
                o.name == p.name
                    && last.is_some_and(|s| std::sync::Arc::ptr_eq(apps, &s.applications))
            }) {
                old.app
            } else {
                apps.id(&p.name).or_else(|| {
                    if p.uid != uid {
                        return None;
                    }
                    let bin = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
                    apps.id(bin.file_name()?.to_str()?)
                })
            };
        }
        if with_io
            && p.mem > 0
            && p.uid == uid
            && let Some(mut traffic) = io(pid)
        {
            traffic.delta(old.and_then(|v| v.io.as_ref()), seconds);
            p.io = Some(traffic)
        }
        result.insert(pid, p);
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ProcessOrder {
    Name,
    Pid,
    Unit,
    User,
    #[default]
    Cpu,
    Memory,
    Gpu,
    Vram,
    Read,
    Write,
    Threads,
    Nice,
    State,
}
impl ProcessOrder {
    pub fn name(self) -> &'static str {
        use ProcessOrder::*;
        match self {
            Name => "Name",
            Pid => "PID",
            Unit => "Service",
            User => "User",
            Cpu => "CPU",
            Memory => "Memory",
            Gpu => "GPU",
            Vram => "VRAM",
            Read => "Read/s",
            Write => "Write/s",
            Threads => "Threads",
            Nice => "Nice",
            State => "State",
        }
    }
}
#[derive(Default, Debug, Clone)]
pub struct Row {
    pub pid: u32,
    pub indent: usize,
    pub count: usize,
    pub branch: bool,
    pub kernel_group: bool,
    pub cpu: f32,
    pub graphics: GpuUse,
    pub memory: u64,
    pub read: u64,
    pub write: u64,
    pub threads: u64,
}
impl Row {
    pub fn grouped(&self) -> bool {
        self.kernel_group || self.count > 1
    }
    pub fn identity(&self, s: &Snapshot) -> Identity {
        if self.kernel_group {
            Identity::KERNEL
        } else {
            s.processes[&self.pid].id
        }
    }
    fn add(&mut self, child: &Self) {
        self.pid = self.pid.min(child.pid);
        self.count += child.count;
        self.cpu += child.cpu;
        self.graphics.merge(child.graphics);
        self.read = self.read.saturating_add(child.read);
        self.write = self.write.saturating_add(child.write);
        self.memory = self.memory.saturating_add(child.memory);
        self.threads = self.threads.saturating_add(child.threads);
        self.branch = true;
    }
    fn from(p: &Process, indent: usize) -> Self {
        let io = p.io.unwrap_or_default();
        Self {
            pid: p.id.pid,
            indent,
            count: 1,
            branch: false,
            kernel_group: false,
            cpu: p.cpu,
            graphics: p.graphics,
            memory: p.mem,
            read: io.rx,
            write: io.tx,
            threads: p.threads,
        }
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Grouping {
    #[default]
    Flat,
    Apps,
    Tree,
}
pub fn arrange(
    s: &Snapshot,
    query: &str,
    mode: Grouping,
    order: ProcessOrder,
    desc: bool,
    toggled: &HashSet<Identity>,
    kernel_open: Option<bool>,
) -> Vec<Row> {
    let q = query.to_lowercase();
    let mut pid = None;
    let mut parent = None;
    let mut service = None;
    let terms = q
        .split_whitespace()
        .filter(|term| {
            if let Some(name) = term.strip_prefix("service:") {
                service = Some(name);
                return false;
            }
            for (prefix, slot) in [("pid:", &mut pid), ("parent:", &mut parent)] {
                if let Some(n) = term
                    .strip_prefix(prefix)
                    .and_then(|n| n.parse::<u32>().ok())
                {
                    *slot = Some(n);
                    return false;
                }
            }
            true
        })
        .collect::<Vec<_>>();
    let mut kernel: Option<Row> = None;
    let mut threads = Vec::new();
    // A specific search such as "kworker" or "pid:2" should take the
    // user straight to matching threads. "Kernel" finds the group itself.
    let group_kernel = kernel_open.is_some() && matches!(q.trim(), "" | "kernel");
    let mut rows = s
        .processes
        .values()
        .filter(|p| {
            if pid.is_some_and(|n| p.id.pid != n) || parent.is_some_and(|n| p.parent != n) {
                return false;
            }
            if service.is_some_and(|q| {
                !p.service
                    .as_ref()
                    .is_some_and(|s| s.name.to_lowercase().contains(q))
            }) {
                return false;
            }
            terms.is_empty() || {
                let text = format!(
                    "{} {} {} {} {} {}",
                    p.name,
                    p.id.pid,
                    s.user(p.uid),
                    p.state_name(),
                    p.service.as_ref().map_or("", |s| s.name.as_ref()),
                    p.app
                        .and_then(|i| s.applications.get(i))
                        .map_or("", |a| a.name.as_ref())
                )
                .to_lowercase();
                terms
                    .iter()
                    .all(|q| text.contains(q) || (p.kernel && "kernel".contains(q)))
            }
        })
        .filter_map(|p| {
            if !p.kernel || !group_kernel {
                return Some(Row::from(p, 0));
            }
            let thread = Row::from(p, 1);
            if let Some(total) = &mut kernel {
                total.add(&thread)
            } else {
                kernel = Some(Row {
                    kernel_group: true,
                    branch: true,
                    indent: 0,
                    ..thread.clone()
                });
            }
            if kernel_open == Some(true) {
                threads.push(thread)
            }
            None
        })
        .collect::<Vec<_>>();
    let compare = |a: &Row, b: &Row| -> Ordering {
        let p = &s.processes[&a.pid];
        let q = &s.processes[&b.pid];
        use ProcessOrder::*;
        let v = match order {
            Name => {
                let x = if a.kernel_group {
                    "Kernel"
                } else {
                    p.name.as_str()
                };
                let y = if b.kernel_group {
                    "Kernel"
                } else {
                    q.name.as_str()
                };
                x.cmp(y)
            }
            User => s.users.get(&p.uid).cmp(&s.users.get(&q.uid)),
            Pid => a.pid.cmp(&b.pid),
            Unit => p.service.cmp(&q.service),
            Cpu => a.cpu.total_cmp(&b.cpu),
            Memory => a.memory.cmp(&b.memory),
            Gpu => a
                .graphics
                .busy
                .partial_cmp(&b.graphics.busy)
                .unwrap_or(Ordering::Equal),
            Vram => a.graphics.vram.cmp(&b.graphics.vram),
            Read => a.read.cmp(&b.read),
            Write => a.write.cmp(&b.write),
            Threads => a.threads.cmp(&b.threads),
            Nice => p.nice.cmp(&q.nice),
            State => p.state.cmp(&q.state),
        };
        (if desc { v.reverse() } else { v }).then_with(|| a.pid.cmp(&b.pid))
    };
    let mut result: Vec<Row> = match mode {
        Grouping::Flat => {
            rows.sort_unstable_by(compare);
            rows
        }
        Grouping::Apps => {
            let mut groups = HashMap::<(u32, Option<usize>, &str), Vec<Row>>::new();
            for row in rows {
                let p = &s.processes[&row.pid];
                groups
                    .entry((p.uid, p.app, if p.app.is_none() { &p.name } else { "" }))
                    .or_default()
                    .push(row)
            }
            let mut combined = Vec::with_capacity(groups.len());
            for mut children in groups.into_values() {
                let mut total = children[0].clone();
                for child in &children[1..] {
                    total.add(child);
                }
                let expanded = toggled.contains(&s.processes[&total.pid].id);
                if !expanded || children.len() == 1 {
                    children.clear()
                } else {
                    children.sort_unstable_by(compare);
                    children.iter_mut().for_each(|v| v.indent = 1)
                }
                combined.push((total, children));
            }
            combined.sort_unstable_by(|a, b| compare(&a.0, &b.0));
            combined
                .into_iter()
                .flat_map(|(r, children)| std::iter::once(r).chain(children))
                .collect()
        }
        Grouping::Tree => {
            let visible: HashSet<u32> = rows.iter().map(|r| r.pid).collect();
            let mut children = HashMap::<u32, Vec<Row>>::new();
            rows.sort_unstable_by(compare);
            for row in rows {
                let parent = s.processes[&row.pid].parent;
                children
                    .entry(if visible.contains(&parent) && row.pid != parent {
                        parent
                    } else {
                        0
                    })
                    .or_default()
                    .push(row);
            }
            let mut stack = children.remove(&0).unwrap_or_default();
            stack.reverse();
            let mut result = vec![];
            while let Some(mut row) = stack.pop() {
                if let Some(mut group) = children.remove(&row.pid) {
                    row.branch = true;
                    if !toggled.contains(&s.processes[&row.pid].id) {
                        for r in &mut group {
                            r.indent = row.indent + 1;
                        }
                        stack.extend(group.into_iter().rev())
                    }
                }
                result.push(row)
            }
            result
        }
    };
    if let Some(total) = kernel {
        // Insert among roots only. A userspace child of a kernel thread
        // remains visible even with the kernel group collapsed in Tree.
        let at = result
            .iter()
            .position(|r| r.indent == 0 && compare(&total, r).is_lt())
            .unwrap_or(result.len());
        threads.sort_unstable_by(compare);
        result.splice(at..at, std::iter::once(total).chain(threads));
    }
    result
}
pub struct Detail {
    pub id: Identity,
    pub exe: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub started: u64,
    pub cpu_time: u64,
    pub peak: u64,
    pub swap: u64,
    pub fds: Option<usize>,
}
pub fn detail(id: Identity) -> Result<Detail> {
    let root = PathBuf::from(format!("/proc/{}", id.pid));
    let hz = sysconf(libc::_SC_CLK_TCK, 100);
    let status = value(root.join("status"));
    let kb = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| num(v.split_ascii_whitespace().next()) * 1024)
            .unwrap_or_default()
    };
    let exe = fs::read_link(root.join("exe")).ok();
    let cwd = fs::read_link(root.join("cwd")).ok();
    let fds = fs::read_dir(root.join("fd"))
        .ok()
        .map(|d| d.take(65536).count());
    let current = read(id.pid, 1).context("Process ended")?;
    ensure!(current.id == id, "Process has changed");
    Ok(Detail {
        id,
        exe,
        cwd,
        started: id.start / hz,
        cpu_time: current.ticks / hz,
        peak: kb("VmHWM:"),
        swap: kb("VmSwap:"),
        fds,
    })
}
#[derive(Clone, Copy, Debug)]
pub enum Control {
    Pause,
    Resume,
    End,
    Kill,
}
impl Control {
    pub fn title(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::End => "End task",
            Self::Kill => "Force quit",
        }
    }
}
pub fn control(id: Identity, action: Control) -> Result<()> {
    ensure!(
        id.pid > 1 && id.pid != std::process::id(),
        "Protected process"
    );
    let pid = Pid::from_raw(i32::try_from(id.pid)?).context("Invalid process")?;
    // Get a stable kernel reference first, then verify identity. Never send
    // an action to a new process that happened to reuse the old numeric PID.
    let fd =
        process::pidfd_open(pid, PidfdFlags::empty()).context("Cannot hold this process safely")?;
    let current = read(id.pid, 1).context("Process ended")?;
    ensure!(
        current.id == id && current.ours(),
        "Process changed or belongs to a different user"
    );
    let signal = match action {
        Control::Pause => Signal::STOP,
        Control::Resume => Signal::CONT,
        Control::End => Signal::TERM,
        Control::Kill => Signal::KILL,
    };
    process::pidfd_send_signal(fd, signal)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat_handles_parentheses_and_newlines() {
        let p = stat(
            "33 (a ) b\nc) S 9 5 6 7 8 9 10 11 12 13 14 15 16 17 18 -4 20 21 22 23 24",
            4096,
        )
        .unwrap();
        assert_eq!(
            (
                p.id.pid,
                p.parent,
                p.name.as_str(),
                p.ticks,
                p.nice,
                p.threads,
                p.id.start,
                p.mem
            ),
            (33, 9, "a ) b c", 29, -4, 20, 22, 24 * 4096)
        );
    }
    #[test]
    fn kernel_flag_identifies_workers_even_when_names_are_ambiguous() {
        let parse = |flags| {
            stat(
                &format!(
                    "38 (kworker) I 2 5 6 7 8 {flags} 10 11 12 13 14 15 16 17 18 -4 1 21 22 0 0"
                ),
                4096,
            )
            .unwrap()
        };
        let mut thread = parse(2129984);
        thread.uid = process::geteuid().as_raw();
        assert!(thread.kernel);
        assert!(!thread.ours());
        let user = parse(4194304);
        assert!(!user.kernel);
        assert_eq!((thread.ticks, user.ticks), (29, 29));
    }
    #[test]
    fn kernel_groups_sort_and_expand_without_hiding_user_processes() {
        let mut s = Snapshot::default();
        for (pid, parent, name, cpu, kernel) in [
            (1, 0, "init", 1., false),
            (2, 0, "kthreadd", 3., true),
            (3, 2, "kworker/0", 6., true),
            (4, 2, "kworker/0", 7., false),
            (5, 4, "client", 10., false),
        ] {
            s.processes.insert(
                pid,
                Process {
                    id: Identity { pid, start: 10 },
                    name: name.into(),
                    parent,
                    cpu,
                    kernel,
                    threads: 1,
                    ..Default::default()
                },
            );
        }
        for mode in [Grouping::Flat, Grouping::Apps, Grouping::Tree] {
            let rows = |q: &str, group| {
                arrange(&s, q, mode, ProcessOrder::Cpu, true, &HashSet::new(), group)
            };
            let folded = rows("", Some(false));
            assert_eq!(folded.len(), 4);
            let index = folded.iter().position(|r| r.kernel_group).unwrap();
            assert_eq!(index, usize::from(mode != Grouping::Tree));
            let group = &folded[index];
            assert_eq!(group.identity(&s), Identity::KERNEL);
            assert_eq!((group.cpu, group.threads, group.count), (9., 2, 2));
            assert!(group.grouped() && group.branch);
            assert!(folded.iter().any(|r| r.pid == 4 && r.indent == 0));
            let shown = rows("", Some(true));
            assert_eq!(shown.len(), 6);
            assert_eq!((shown[index + 1].pid, shown[index + 2].pid), (3, 2));
            assert!(
                shown[index + 1..=index + 2]
                    .iter()
                    .all(|r| r.indent == 1 && !r.grouped())
            );
            assert_eq!(rows("kernel", Some(false)).len(), 1);
            assert_eq!(rows("kernel", None).len(), 2);
            let worker = rows("pid:3", Some(false));
            assert_eq!(worker.len(), 1);
            assert_eq!(worker[0].identity(&s).pid, 3);
            assert!(!worker[0].grouped());
            assert!(!rows("", None).iter().any(|r| r.kernel_group));
        }
        s.processes.remove(&2);
        let single = arrange(
            &s,
            "Kernel",
            Grouping::Flat,
            ProcessOrder::Pid,
            false,
            &HashSet::new(),
            Some(false),
        );
        assert_eq!(single.len(), 1);
        assert!(single[0].grouped() && single[0].branch);
    }
    #[test]
    fn grouping_and_sorting() {
        let mut s = Snapshot::default();
        for (pid, parent, name, mem) in [(1, 0, "init", 50), (2, 1, "app", 31), (3, 2, "app", 30)] {
            s.processes.insert(
                pid,
                Process {
                    id: Identity { pid, start: 100 },
                    parent,
                    name: name.into(),
                    service: (pid == 2)
                        .then(|| Service::new(crate::units::Manager::User, "pipewire.service")),
                    mem,
                    ..Default::default()
                },
            );
        }
        for q in [
            "service:",
            "service:PipeWire",
            "pipewire",
            "app service:pipewire",
        ] {
            let found = arrange(
                &s,
                q,
                Grouping::Flat,
                ProcessOrder::Unit,
                false,
                &HashSet::new(),
                Some(false),
            );
            assert_eq!((found.len(), found[0].pid), (1, 2));
        }
        let rows = |g| {
            arrange(
                &s,
                "",
                g,
                ProcessOrder::Memory,
                true,
                &HashSet::new(),
                Some(false),
            )
        };
        let apps = rows(Grouping::Apps);
        assert!(apps[0].branch);
        let one = HashSet::from([s.processes[&2].id]);
        let test = |q, mode| arrange(&s, q, mode, ProcessOrder::Memory, true, &one, Some(false));
        let tree = test("", Grouping::Tree);
        assert_eq!(tree.len(), 2);
        assert!(tree[1].branch);
        assert_eq!(test("", Grouping::Apps).len(), 4);
        assert_eq!(test("pid:2", Grouping::Flat)[0].pid, 2);
        assert_eq!(test("parent:2 app", Grouping::Tree)[0].pid, 3);
        assert_eq!((apps.len(), apps[0].memory, apps[0].count), (2, 61, 2));
        assert_eq!(
            rows(Grouping::Tree)
                .iter()
                .map(|r| r.indent)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );
    }
}

#[test]
fn numeric_pid_reuse_is_never_a_fallback() {
    use std::process::Command;
    let mut child = Command::new("sleep").arg("8").spawn().unwrap();
    let p = read(child.id(), 4096).unwrap();
    let mut stale = p.id;
    stale.start += 1;
    assert!(control(stale, Control::End).is_err() && child.try_wait().unwrap().is_none());
    control(p.id, Control::Pause).unwrap();
    control(p.id, Control::Resume).unwrap();
    control(p.id, Control::End).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(control(p.id, Control::Resume).is_err())
}
