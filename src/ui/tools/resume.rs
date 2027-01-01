//! Restore filters and views, never pending actions, installer prompts or
//! requests to search online. PIDs are paired with their kernel start time.
use super::*;
use crate::ui::updates::{offset, scroll};
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
enum State {
    Index(search::Bookmark),
    Processes(tasks::Resume),
    Services(services::Bookmark),
    Packages(crate::distribution::Section),
    Games,
    Remote(String, crate::storage::stores::remote::View),
}
#[derive(Serialize, Deserialize)]
pub(in crate::ui) struct SavedTool {
    pub(in crate::ui) kind: Kind,
    text: String,
    y: f32,
    body: f32,
    selected: usize,
    state: State,
}
impl Tools {
    pub(in crate::ui) fn save_pages(&self) -> Vec<SavedTool> {
        Kind::tabs()
            .into_iter()
            .chain([Remote])
            .filter_map(|kind| {
                let page = self.pages.get(&kind)?;
                let state = match kind {
                    Search | Usage => State::Index(page.report.saved()),
                    Tasks => State::Processes(self.tasks.saved()),
                    Services => State::Services(self.services.saved()),
                    Software => State::Packages(self.software.saved_section()),
                    Windows => State::Games,
                    Remote => State::Remote(self.remote.key.clone(), self.remote.view),
                    _ => return None,
                };
                Some(SavedTool {
                    kind,
                    text: page.text.clone(),
                    y: offset(&page.scroll),
                    body: page.body.offset().y.into(),
                    selected: page.selected,
                    state,
                })
            })
            .collect()
    }
}
impl Browser {
    pub(in crate::ui) fn restore_pages(
        &mut self,
        tools: Vec<SavedTool>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for item in tools {
            let k = item.kind;
            match (k, item.state) {
                (Remote, State::Remote(key, view)) => {
                    self.prepare_tool(k, Side::Tab, false, Link::Tab, w, cx);
                    self.remote_restore(key, view, item.text, w, cx)
                }
                (Search | Usage, State::Index(data)) => {
                    self.prepare_tool(k, Side::Tab, false, Link::Tab, w, cx);
                    self.restore_scope(k, data, item.text, w, cx);
                }
                (kind, view) => {
                    self.open_tool(kind, Side::Tab, None, w, cx);
                    match (kind, view) {
                        (Tasks, State::Processes(v)) => self.resume_tasks(v, item.text, w, cx),
                        (Services, State::Services(v)) => {
                            self.restore_services(v, item.text, w, cx)
                        }
                        (Software, State::Packages(v)) => self.resume_packages(v, item.text, w, cx),
                        (Windows, State::Games) => {
                            self.set_tool_input(k, item.text, w, cx);
                            self.filter_library(cx);
                        }
                        _ => continue,
                    }
                }
            }
            if let Some(p) = self.tools.pages.get_mut(&k) {
                p.selected = item.selected;
                scroll(&p.scroll, item.y);
                p.body.set_offset(point(px(0.), px(item.body)));
            }
        }
    }
}
