//! Correlate real Linux tasks with a desktop application. Cache expensive
//! per-process evidence until exec, a catalogue change, or explicit refresh.
//! Relationships are reconstructed per sample, so PID reuse and reparenting
//! cannot leave stale helpers attached to an old process.
use super::*;
use crate::apps::{Database, Icon};
use std::sync::Arc;
mod browser;
mod wine;

#[derive(Debug)]
pub(super) enum Source {
    Browser(&'static browser::Browser),
    Child,
    Wine(wine::Wine),
}
#[derive(Debug)]
pub struct Windows {
    pub prefix: Arc<Path>,
    pub program: Option<PathBuf>,
    pub proton: bool,
}
#[derive(Debug)]
pub struct Family {
    pub anchor: Identity,
    pub primary: Identity,
    pub windows: Option<Windows>,
    pub title: Arc<str>,
    pub icon: Option<Icon>,
}

pub(super) fn identify(p: &mut Process, old: Option<&Process>, uid: u32, apps: &Database) {
    if let Some(prev) =
        old.filter(|v| v.uid == p.uid && v.name == p.name && v.mem > 0 && v.service_due.is_some())
    {
        p.app = prev.app;
        p.source = prev.source.clone();
        return;
    }
    p.app = apps.id(&p.name);
    if p.uid != uid {
        return;
    }
    if let Ok(exe) = fs::read_link(format!("/proc/{}/exe", p.id.pid)) {
        if let Some(b) = browser::classify(&exe) {
            p.source = Some(Arc::new(Source::Browser(b)));
            return;
        }
        if let Some(bin) = exe.file_name().and_then(|s| s.to_str()) {
            if let Some(info) = wine::probe(p, bin) {
                p.source = Some(Arc::new(Source::Wine(info)));
                p.app = None;
                return;
            }
            p.app = apps.id(bin).or(p.app);
        }
    }
    if browser::helper(&p.name) {
        p.source = Some(Arc::new(Source::Child))
    }
}

pub(super) fn assign(
    tasks: &mut HashMap<u32, Process>,
    apps: &Database,
    steam: &crate::steam::Steam,
) {
    let mut prefixes = HashMap::<(u32, Arc<Path>), Vec<Identity>>::new();
    let mut browsers = HashMap::<(u32, &str), (&browser::Browser, Vec<Identity>)>::new();
    for p in tasks.values() {
        let mut parent = p;
        // Firefox's sandbox can hide /proc/<pid>/exe. Only follow known
        // browser helpers and stop at unrelated programs and UID boundaries.
        for _ in 0..12 {
            match parent.source.as_deref() {
                Some(Source::Browser(b)) => {
                    browsers
                        .entry((p.uid, b.title))
                        .or_insert_with(|| (*b, vec![]))
                        .1
                        .push(p.id);
                    break;
                }
                Some(Source::Child) => {
                    let Some(next) = tasks
                        .get(&parent.parent)
                        .filter(|next| next.uid == p.uid && next.id.start <= parent.id.start)
                    else {
                        break;
                    };
                    parent = next;
                }
                Some(Source::Wine(w)) if parent.id == p.id => {
                    prefixes
                        .entry((p.uid, w.prefix.clone()))
                        .or_default()
                        .push(p.id);
                    break;
                }
                _ => break,
            }
        }
    }
    if !prefixes.is_empty() {
        wine::assign(tasks, prefixes, steam);
    }
    for (browser, members) in browsers.into_values() {
        let anchor = *members
            .iter()
            .min_by_key(|id| {
                let p = &tasks[&id.pid];
                (
                    matches!(p.source.as_deref(), Some(Source::Child))
                        || p.name.contains("crashpad"),
                    id.start,
                    id.pid,
                )
            })
            .unwrap();
        let family = Arc::new(Family {
            anchor,
            primary: anchor,
            windows: None,
            title: browser.title.into(),
            icon: browser.artwork(apps),
        });
        for id in members {
            tasks.get_mut(&id.pid).unwrap().family = Some(family.clone());
        }
    }
}
impl Process {
    pub fn windows(&self) -> Option<&Windows> {
        self.family.as_ref()?.windows.as_ref()
    }
    pub fn title<'a>(&'a self, s: &'a Snapshot) -> &'a str {
        if let Some(f) = &self.family {
            return &f.title;
        }
        self.app
            .and_then(|i| s.applications.get(i))
            .map_or(&self.name, |a| &a.name)
    }
    pub fn icon<'a>(&'a self, s: &'a Snapshot) -> Option<&'a Icon> {
        if self.id.pid == std::process::id() {
            Some(&Icon::NewFM)
        } else if let Some(f) = &self.family {
            f.icon.as_ref()
        } else {
            self.app.and_then(|i| s.applications.get(i))?.icon.as_ref()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_browser_per_edition_uses_real_worker_names_and_ignores_unrelated_children() {
        let mut s = Snapshot::default();
        for (pid, uid, parent, name, bin) in [
            (
                50,
                1000,
                1,
                "firefox-bin",
                "/opt/firefox-nightly/firefox-bin",
            ),
            (
                51,
                1000,
                50,
                "Isolated Web Co",
                "/opt/firefox-nightly/firefox-bin",
            ),
            (52, 1000, 51, "Web Content", ""),
            (53, 1000, 50, "unrelated", ""),
            (54, 1001, 50, "Web Content", ""),
            (60, 1000, 1, "firefox-bin", "/usr/lib/firefox/firefox-bin"),
            (61, 1000, 60, "Utility Process", ""),
        ] {
            let src = browser::classify(Path::new(bin))
                .map(Source::Browser)
                .or_else(|| browser::helper(name).then_some(Source::Child));
            s.processes.insert(
                pid,
                Process {
                    id: Identity {
                        pid,
                        start: pid as u64,
                    },
                    uid,
                    parent,
                    name: name.into(),
                    source: src.map(Arc::new),
                    ..Default::default()
                },
            );
        }
        assign(&mut s.processes, &s.applications, &Default::default());
        let list = |q: &str, b: &Branches| {
            arrange(
                &s,
                q,
                Grouping::Apps,
                ProcessOrder::Name,
                false,
                b,
                Categories::default(),
            )
        };
        let mut b = Branches::default();
        let all = list("", &b);
        assert_eq!(all.len(), 4);
        assert_eq!(
            all.iter()
                .filter(|r| r.grouped())
                .map(|r| r.count)
                .sum::<usize>(),
            5
        );
        let nightly = list("firefox nightly", &b);
        assert_eq!(nightly.len(), 1);
        assert_eq!(nightly[0].count, 3);
        b.toggle(&nightly[0], &s);
        let nightly = list("nightly", &b);
        let names = nightly
            .iter()
            .map(|r| r.label(&s.processes[&r.pid]))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "Firefox Nightly",
                "Isolated Web Co",
                "Web Content",
                "firefox-bin"
            ]
        );
        assert_eq!(
            list("pid:52", &b)[0].label(&s.processes[&52]),
            "Web Content"
        );
    }
}
