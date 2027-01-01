//! Only the default, offline catalogue travels between views. Selection,
//! commands, online searches and pending reviews never go into the cache.
use super::*;
use std::path::Path;

pub(in crate::ui::tools) struct Prepared {
    sources: Vec<Source>,
    applications: Arc<crate::apps::Database>,
    pub(super) list: Arc<Inventory>,
    pub(super) order: Arc<Vec<usize>>,
    at: Instant,
}
impl Prepared {
    fn can_prepare(source: Source, local: &crate::prefetch::Metadata) -> bool {
        use Source::*;
        if !warm::host_program(source.command_name()) {
            return false;
        }
        #[cfg(feature = "ui-test")]
        if std::env::var_os("NEWFM_TEST_WARM").is_some() {
            return true;
        }
        // These are read-only local queries. A remote search or update
        // check always requires a request from the package browser.
        let roots: &[&str] = match source {
            Pacman | Aur => &["/var/lib/pacman"],
            Apt if warm::host_program("dpkg-query") => &["/var/lib/dpkg", "/var/lib/apt"],
            Ostree if warm::host_program("rpm") => &["/usr/share/rpm"],
            Dnf | Zypper => &["/var/lib", "/var/cache"],
            Xbps => &["/var/db/xbps"],
            Portage => &["/var/db/pkg"],
            Flatpak => &["/var/lib"],
            FlatpakUser => return local.directory(&home()),
            Snap => &["/var/lib/snapd"],
            _ => return false,
        };
        roots.iter().all(|p| local.directory(Path::new(p)))
    }
    pub(in crate::ui::tools) fn load() -> Option<Self> {
        let sources = Source::detect();
        let local = crate::prefetch::Metadata::snapshot();
        if sources.is_empty() || !sources.iter().all(|&s| Self::can_prepare(s, &local)) {
            return None;
        }
        // Probe one provider at a time to keep idle launches inexpensive.
        let replies = sources
            .iter()
            .map(|&s| (s, Inventory::browse(s, "", false, None)))
            .collect();
        let list = Arc::new(Inventory::collect(replies, false));
        if list.rows.is_empty() {
            return None;
        }
        let applications = crate::apps::catalogue(false);
        Some(Self::new(sources, applications, list))
    }
    pub(super) fn new(
        sources: Vec<Source>,
        applications: Arc<crate::apps::Database>,
        list: Arc<Inventory>,
    ) -> Self {
        let order = Arc::new(dist::filter_apps(
            &list,
            Section::All,
            "",
            true,
            &applications,
        ));
        Self {
            sources,
            applications,
            list,
            order,
            at: Instant::now(),
        }
    }
}
impl Store {
    pub(in crate::ui::tools) fn visible_rows(&self) -> usize {
        self.visible.len()
    }
    pub(in crate::ui::tools) fn park(&mut self) -> Option<Prepared> {
        self.base.take()
    }
    fn show_base(&mut self, data: Prepared) {
        self.sources = data.sources.clone();
        self.source = self.sources[0];
        self.all_sources = self.sources.len() > 1;
        self.mode = Mode::Discover;
        self.section = Section::All;
        self.applications = data.applications.clone();
        self.catalogue = Some(data.list.clone());
        self.list = data.list.clone();
        self.visible = data.order.clone();
        self.base = Some(data);
        self.loading = false;
        self.checking = None;
    }
}
impl Browser {
    pub(super) fn open_prepared_packages(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(work) = self.tools.warm.packages.join() else {
            return false;
        };
        let v = &mut self.tools.software;
        v.begin(true);
        v.mode = Mode::Discover;
        let ticket = Arc::downgrade(&v.read);
        if let Ok(snapshot) = work.try_recv() {
            let stale = snapshot.at.elapsed() > Duration::from_secs(15);
            v.show_base(snapshot);
            if stale {
                // A sleeping renderer may have an old inventory. Refresh
                // quietly and never interrupt an interaction or drop rows
                // from a provider that failed to respond.
                cx.spawn(async move |view, cx| {
                    let data = cx
                        .background_executor()
                        .spawn(async { Prepared::load() })
                        .await;
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    let Some(data) = data else { return };
                    let _ = view.update(cx, |s, cx| {
                        let v = &mut s.tools.software;
                        if v.selected.is_none()
                            && !v.filtering
                            && v.review.is_none()
                            && !v.busy
                            && v.section == Section::All
                            && (v.all_sources || v.sources.len() == 1)
                            && s.tools.pages[&Software].text.is_empty()
                            && !data.list.groups.iter().any(|g| g.failed)
                        {
                            v.show_base(data);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            cx.notify();
            return true;
        }
        cx.spawn(async move |view, cx| {
            let result = work.recv().await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let Ok(data) = result else {
                    return s.read_package_sources(None, cx);
                };
                let v = &mut s.tools.software;
                v.filter = Arc::new(());
                v.filtering = false;
                let section = v.section;
                v.show_base(data);
                if section != Section::All || !s.tools.pages[&Software].text.is_empty() {
                    v.section = section;
                    v.visible = Arc::default();
                    s.filter_packages(cx);
                }
                cx.notify();
            });
        })
        .detach();
        true
    }
}
