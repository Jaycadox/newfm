//! Contextual actions stay attached to the initiating window. They share
//! the palette's surface and keyboard conventions, never a workspace tile.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Sheet {
    pub kind: Kind,
    pub window: WindowId,
    previous: Option<Kind>,
}
impl Browser {
    pub(super) fn start_sheet(&mut self, k: Kind, w: &mut Window, cx: &mut Context<Self>) {
        self.motion.stop();
        self.tools.picker = None;
        self.tools.sheet = Some(Sheet {
            kind: k,
            window: w.window_handle().window_id(),
            previous: self
                .tools
                .focused(w, cx)
                .filter(|&v| v != k || k == Windows),
        });
        if self.tools.minimized == Some(k) {
            self.tools.minimized = None;
        }
        self.focus.focus(w, cx);
        cx.notify();
    }
    pub(in crate::ui) fn leave_actions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let id = w.window_handle().window_id();
        if self.tools.downloads.window == Some(id) {
            self.close_downloads(w, cx);
        }
        if self.tools.sheet.is_some_and(|s| s.window == id) {
            self.end_sheet(w, cx)
        } else if self.tools.picker.as_ref().is_some_and(|p| p.window == id) {
            self.close_pick(w, cx)
        }
    }
    pub(super) fn end_sheet(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.tools.sheet.take() else {
            return;
        };
        self.motion.stop();
        self.tools.picker = None;
        if sheet.kind == Windows {
            self.close_windows_options()
        }
        if self.tools.running(sheet.kind) {
            self.tools.minimized = Some(sheet.kind);
        } else if self.workspace.owner(Item::Tool(sheet.kind)).is_none() {
            self.tools.close(sheet.kind, cx);
        }
        if let Some(k) = sheet
            .previous
            .filter(|k| self.workspace.active_here(w, Item::Tool(*k)))
        {
            self.tools.focus(k, w, cx)
        } else {
            self.focus.focus(w, cx)
        }
        cx.notify()
    }
    pub(crate) fn sheet_keys(
        &mut self,
        e: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let owner = w.window_handle().window_id();
        let handled = if self.tools.downloads.window == Some(owner) {
            if key == "escape" || (key == "w" && m.control) {
                self.close_downloads(w, cx);
            }
            true
        } else if self
            .tools
            .picker
            .as_ref()
            .is_some_and(|p| p.window == owner)
        {
            self.pick_key(key, m, w, cx)
        } else if let Some(s) = self.tools.sheet.filter(|s| s.window == owner) {
            match key {
                _ if s.kind == Windows && self.launch_key(key, m.control, w, cx) => true,
                _ if s.kind == Convert && self.export_key(key, m.control, w, cx) => true,
                "escape" if s.kind == Media && self.media_escape(w, cx) => true,
                "escape" => {
                    self.end_sheet(w, cx);
                    true
                }
                "w" if m.control => {
                    self.end_sheet(w, cx);
                    true
                }
                "o" if m.control && !self.tools.running(s.kind) => {
                    self.choose_input(s.kind, w, cx);
                    true
                }
                "enter" if s.kind == Media => self.media_key(key, m, w, cx),
                _ => false,
            }
        } else {
            return false;
        };
        if handled {
            cx.stop_propagation();
            w.prevent_default();
        }
        true
    }
    pub(in crate::ui) fn action_sheet(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        let id = w.window_handle().window_id();
        if self.tools.downloads.window == Some(id) {
            return Some(self.downloads_panel(w, cx));
        }
        if let Some(p) = self.tools.picker.as_ref().filter(|p| p.window == id) {
            return Some(self.pick_panel(p, w, cx));
        }
        let s = self.tools.sheet.filter(|s| s.window == id)?;
        let room = f32::from(content_bounds(w).size.width) / units(1.) - 24.;
        let (width, height) = match s.kind {
            Convert => self.export_dimensions(room),
            Media => (room.min(652.), self.boot_height()),
            Windows => (room.min(624.), self.launch_height(room)),
            _ => return None,
        };
        let body = match s.kind {
            Convert => self.export_panel(width, cx),
            Media => self.boot_panel(width, cx),
            Windows => self.launch_panel(width, cx),
            _ => return None,
        };
        Some(self.sheet_frame(w, cx, width, height, body))
    }
    pub(super) fn sheet_frame(
        &self,
        w: &Window,
        cx: &Context<Self>,
        width: f32,
        height: f32,
        body: Div,
    ) -> Div {
        let bounds = content_bounds(w);
        let height = height
            .min(f32::from(bounds.size.height) / units(1.) - 24.)
            .max(100.);
        let width = width
            .min(f32::from(bounds.size.width) / units(1.) - 24.)
            .max(120.);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .map(|d| effects::overlay(d, 0x05080c53))
            .child(
                col()
                    .w(dp(width))
                    .h(dp(height))
                    .bg(effects::menu(palette().side))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down_out(cx.listener(|s, _, w, cx| {
                        if s.tools.downloads.window.is_some() {
                            s.close_downloads(w, cx)
                        } else if s.tools.picker.is_some() {
                            s.close_pick(w, cx);
                        } else if !s.tools.sheet.is_some_and(|st| s.tools.running(st.kind)) {
                            s.end_sheet(w, cx);
                        }
                    }))
                    .child(body.size_full().min_h_0().overflow_hidden()),
            )
    }
    pub(super) fn sheet_close(&self, k: Kind, cx: &Context<Self>) -> Stateful<Div> {
        let running = self.tools.running(k);
        glyph(
            "close-action",
            if running { "minus" } else { "x" },
            if running { "Minimize" } else { "Close    Esc" },
        )
        .on_activate(cx.listener(|s, _, w, cx| s.end_sheet(w, cx)))
    }
    pub(in crate::ui) fn minimized_job(&self, cx: &Context<Self>) -> Option<Div> {
        let k = self.tools.minimized?;
        let job = match k {
            Convert => self.tools.export.running.as_ref(),
            Media => self.tools.media.running.as_ref(),
            _ => None,
        };
        let title = if k == Convert {
            "Conversion"
        } else {
            "Boot media"
        };
        let (label, percent) = job.map_or(("View result".into(), 1.), job::Progress::status);
        Some(
            col()
                .p_2()
                .gap_1()
                .border_t_1()
                .border_color(rgb(palette().line))
                .child(
                    row()
                        .gap_1()
                        .id("minimized-job")
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .child(icon(k.icon(), 14., palette().soft))
                        .child(div().flex_1().truncate().child(title))
                        .child(small(format!("{:.0}%", percent * 100.)))
                        .on_activate(cx.listener(move |s, _, w, cx| s.start_sheet(k, w, cx))),
                )
                .child(meter(percent, self.accent(), 3.))
                .child(small(label)),
        )
    }
}

pub(super) fn primary_button(
    id: &'static str,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(dp(27.))
        .px_3()
        .gap_1()
        .rounded(dp(4.))
        .justify_center()
        .text_size(text_dp(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(enabled, |d| {
            d.bg(rgb(palette().accent))
                .text_color(rgb(0xffffff))
                .cursor_pointer()
                .hover(|d| d.opacity(0.86))
        })
        .when(!enabled, |d| {
            d.bg(rgb(palette().hover))
                .text_color(rgb(palette().soft))
                .opacity(0.65)
        })
        .child(label.into())
}
