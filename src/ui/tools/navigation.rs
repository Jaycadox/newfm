//! Back across workspace items. File tab identity survives docking, pane
//! renumbering and folder changes. Only a link that created a tab may close it.
//! Keep view state here, never a second live sampler, index or pending approval.
use super::*;
use std::collections::VecDeque;

const LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    File(u64),
    Tool(Kind),
}
pub(super) enum Link {
    Tab,
    Revisit(u64),
    Service(crate::units::Manager, String),
    Process(u32),
    FileUsers,
    Package { manifest: bool },
    Scope(PathBuf),
}
enum Restore {
    Tasks(tasks::Bookmark),
    Services(services::Bookmark),
    Software(software::Bookmark),
    Scope(search::Bookmark),
}
struct Previous {
    view: Restore,
    text: String,
    scroll: UniformListScrollHandle,
    body: ScrollHandle,
    selected: usize,
}
struct Step {
    from: Target,
    to: Target,
    created: bool,
    depth: usize,
    link: Link,
    previous: Option<Box<Previous>>,
}
#[derive(Default)]
pub(super) struct History(VecDeque<Step>);
impl History {
    fn record(&mut self, step: Step) {
        if step.from == step.to && step.previous.is_none() {
            return;
        }
        if self.0.len() == LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(step);
    }
    fn forget(&mut self, target: Target) {
        self.0.retain(|s| s.from != target && s.to != target)
    }
    pub(super) fn close(&mut self, k: Kind) {
        self.forget(Target::Tool(k))
    }
    fn last(&self, to: Target) -> Option<usize> {
        self.0.iter().rposition(|step| step.to == to)
    }
    fn tab(&mut self, from: Target, to: Target, depth: usize, created: bool) {
        self.record(Step {
            from,
            to,
            depth,
            created,
            link: Link::Tab,
            previous: None,
        })
    }
}
impl Browser {
    fn origin(&self, w: &Window, cx: &App) -> Target {
        self.tools
            .focused(w, cx)
            .filter(|&k| self.workspace.active_here(w, Item::Tool(k)))
            .map(Target::Tool)
            .unwrap_or_else(|| Target::File(self.panes[self.local_pane(w)].tab().id))
    }
    fn find_file_tab(&self, id: u64) -> Option<(usize, usize)> {
        self.panes
            .iter()
            .enumerate()
            .find_map(|(i, p)| p.tabs.iter().position(|tab| tab.id == id).map(|j| (i, j)))
    }
    pub(crate) fn forget_tab(&mut self, id: u64) {
        self.tools.history.forget(Target::File(id))
    }
    pub(crate) fn remember_file_tab(&mut self, old: u64, new: bool) {
        let to = self.tab();
        self.tools
            .history
            .tab(Target::File(old), Target::File(to.id), to.back.len(), new)
    }
    pub(in crate::ui) fn visit_tab(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>) {
        let from = self.origin(w, cx);
        match item {
            Item::Tool(k) => self.record_tool(k, Link::Tab, false, w, cx),
            Item::Files(i) => {
                let t = self.panes[i].tab();
                self.tools
                    .history
                    .tab(from, Target::File(t.id), t.back.len(), false)
            }
            _ => {}
        }
        self.layout_select(item, w, cx)
    }
    pub(super) fn record_tool(&mut self, k: Kind, link: Link, new: bool, w: &Window, cx: &App) {
        let from = self.origin(w, cx);
        let previous = if new || matches!(link, Link::Tab) {
            None
        } else {
            let view = match k {
                Tasks => Restore::Tasks(self.tools.tasks.bookmark()),
                Services => Restore::Services(self.tools.services.bookmark()),
                Software => Restore::Software(self.tools.software.bookmark()),
                Search | Usage => {
                    Restore::Scope(self.tools.pages.get_mut(&k).unwrap().report.bookmark())
                }
                _ => return,
            };
            let p = self.tools.pages.get_mut(&k).unwrap();
            Some(Box::new(Previous {
                view,
                text: p.text.clone(),
                selected: p.selected,
                scroll: std::mem::replace(&mut p.scroll, UniformListScrollHandle::new()),
                body: std::mem::take(&mut p.body),
            }))
        };
        let link = if !new && matches!(link, Link::Tab) {
            Link::Revisit(self.tools.pages[&k].interaction)
        } else {
            link
        };
        self.tools.history.record(Step {
            from,
            to: Target::Tool(k),
            link,
            previous,
            depth: 0,
            created: new,
        });
    }
    fn restore_tool(&mut self, k: Kind, saved: Previous, w: &mut Window, cx: &mut Context<Self>) {
        let Previous {
            view,
            text,
            selected,
            scroll,
            body,
        } = saved;
        match view {
            Restore::Tasks(v) => self.restore_tasks(v, text, w, cx),
            Restore::Services(v) => self.restore_services(v, text, w, cx),
            Restore::Software(v) => self.restore_packages(v, text, w, cx),
            Restore::Scope(v) => self.restore_scope(k, v, text, w, cx),
        }
        let p = self.tools.pages.get_mut(&k).unwrap();
        p.selected = selected;
        p.scroll = scroll;
        p.body = body;
    }
    // A link's generated filter and inspector are one step. User-opened
    // subviews (e.g. threads, dependencies or a confirmation) go first.
    pub(super) fn linked_back(&mut self, k: Kind, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.tools.history.last(Target::Tool(k)) else {
            return false;
        };
        let p = &self.tools.pages[&k];
        let landing = match &self.tools.history.0[i].link {
            Link::Tab => false,
            Link::Revisit(interaction) => *interaction == p.interaction,
            Link::Process(pid) => self.tools.tasks.at_process(*pid, &p.text),
            Link::FileUsers => self.tools.tasks.at_file_users(&p.text),
            Link::Service(m, name) => self.tools.services.at_service(*m, name, &p.text),
            Link::Package { manifest } => self.tools.software.at_owner(*manifest, &p.text),
            Link::Scope(path) => p.text.is_empty() && p.report.at_scope(path),
        };
        landing && self.return_from(i, w, cx)
    }
    pub(in crate::ui) fn tool_back(&mut self, k: Kind, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.tools.history.last(Target::Tool(k))
            && self.return_from(i, w, cx)
        {
            return;
        }
        if let Some(home) = self.app_window(w) {
            if home != k {
                self.layout_close(Item::Tool(k), w, cx);
                self.layout_select(Item::Tool(home), w, cx);
            }
            return;
        }
        self.layout_close(Item::Tool(k), w, cx);
    }
    pub(crate) fn file_back(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let t = self.tab();
        let to = Target::File(t.id);
        let depth = t.back.len();
        while let Some(i) = self.tools.history.last(to) {
            let boundary = self.tools.history.0[i].depth;
            if depth > boundary {
                return false;
            }
            if depth == boundary && self.return_from(i, w, cx) {
                return true;
            }
            if depth < boundary {
                self.tools.history.0.remove(i);
            }
        }
        false
    }
    fn return_from(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(step) = self.tools.history.0.remove(i) else {
            return false;
        };
        if match step.from {
            Target::Tool(k) => self.workspace.owner(Item::Tool(k)).is_none(),
            Target::File(id) => self.find_file_tab(id).is_none(),
        } {
            return false;
        }
        self.motion.stop();
        match step.to {
            Target::Tool(k) if step.created => self.layout_close(Item::Tool(k), w, cx),
            Target::Tool(k) => {
                if let Some(saved) = step.previous {
                    self.restore_tool(k, *saved, w, cx);
                }
            }
            Target::File(_) if step.created => {
                if self.workspace.custom() {
                    // Closing the last file pane would close the whole app.
                    if self.panes.len() > 1 {
                        self.layout_close(Item::Files(self.active), w, cx);
                    }
                } else if self.panes[self.active].tabs.len() > 1 {
                    self.run(Close, w, cx)
                }
            }
            Target::File(_) => {}
        }
        let item = match step.from {
            Target::Tool(k) => Item::Tool(k),
            Target::File(id) => {
                // Closing the destination may have renumbered every pane.
                let Some((i, j)) = self.find_file_tab(id) else {
                    return false;
                };
                if self.panes[i].current != j {
                    self.panes[i].current = j;
                    self.load(i, true, cx)
                }
                Item::Files(i)
            }
        };
        if let Some(id) = self.workspace.owner(item)
            && id != w.window_handle().window_id()
        {
            self.workspace.select(item);
            self.focus_in_window(id, item, cx);
        } else {
            self.layout_select(item, w, cx);
        }
        true
    }
    pub(super) fn remember_result(&mut self, k: Kind) {
        self.tools.history.tab(
            Target::Tool(k),
            Target::File(self.tab().id),
            self.tab().back.len(),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn closing_tabs_drops_their_edges_without_breaking_other_panes() {
        let mut h = History::default();
        let p = Target::Tool(Tasks);
        let s = Target::Tool(Services);
        h.tab(Target::File(1), p, 0, true);
        h.tab(p, s, 0, true);
        h.tab(s, Target::File(2), 0, true);
        h.tab(s, s, 0, false);
        assert_eq!(h.0.len(), 3);
        h.close(Services);
        assert_eq!(h.0.len(), 1);
        assert_eq!(h.0[0].to, p);
        for i in 2..80 {
            h.tab(Target::File(i), p, 0, false);
        }
        assert_eq!(h.0.len(), LIMIT);
        assert_eq!(h.0[h.last(p).unwrap()].from, Target::File(79));
    }
}
