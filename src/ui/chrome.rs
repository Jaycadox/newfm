//! Native Linux window operations, sharing the existing 35px top strip.
use super::*;

const BUTTON: f32 = 33.;
const GAP: f32 = 8.;

fn client(w: &Window) -> bool {
    !w.is_fullscreen() && matches!(w.window_decorations(), Decorations::Client { .. })
}

fn layout(w: &Window, cx: &App) -> WindowButtonLayout {
    let mut layout = cx
        .button_layout()
        .filter(|l| {
            l.left
                .iter()
                .chain(&l.right)
                .any(|b| *b == Some(WindowButton::Close))
        })
        .unwrap_or_else(WindowButtonLayout::linux_default);
    let caps = w.window_controls();
    for b in layout.left.iter_mut().chain(&mut layout.right) {
        match b {
            Some(WindowButton::Minimize) if !caps.minimize || !w.is_minimizable() => *b = None,
            Some(WindowButton::Maximize) if !caps.maximize || !w.is_resizable() => *b = None,
            _ => {}
        }
    }
    layout
}

const GEAR: f32 = 33.;
pub(super) fn space(w: &Window, cx: &App, left: bool) -> f32 {
    controls_space(w, cx, left) + if left { 0. } else { units(GEAR) }
}
impl Browser {
    pub(super) fn settings_gear(&self, root: Div, w: &Window, cx: &Context<Self>) -> Div {
        let right = controls_space(w, cx, false);
        root.child(
            row()
                .absolute()
                .right(px(right))
                .top_0()
                .w(dp(GEAR))
                .h(dp(34.))
                .justify_center()
                .occlude()
                .child(self.tool(Settings, self.local_pane(w), cx)),
        )
    }
}
fn controls_space(w: &Window, cx: &App, left: bool) -> f32 {
    if !client(w) {
        return 0.;
    }
    let buttons = layout(w, cx);
    let count = if left { buttons.left } else { buttons.right }
        .iter()
        .flatten()
        .count();
    if count == 0 {
        0.
    } else {
        units(BUTTON * count as f32 + GAP)
    }
}

pub(super) fn drag_area(area: Div, w: &Window, cx: &Context<Browser>) -> Div {
    if !client(w) {
        return area;
    }
    area.h_full()
        .flex()
        .items_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|s, e: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                if e.click_count == 2 && w.window_controls().maximize && w.is_resizable() {
                    w.zoom_window()
                } else {
                    s.window_drag = Some(e.position)
                }
            }),
        )
        .on_mouse_down(MouseButton::Right, |e, w, cx| {
            cx.stop_propagation();
            if w.window_controls().window_menu {
                w.show_window_menu(e.position)
            }
        })
}

fn control(b: WindowButton, w: &Window, cx: &Context<Browser>) -> Stateful<Div> {
    let (name, glyph) = match b {
        WindowButton::Minimize => ("Minimize", "window-minimize"),
        WindowButton::Maximize if w.is_maximized() => ("Restore", "window-restore"),
        WindowButton::Maximize => ("Maximize", "window-maximize"),
        WindowButton::Close => ("Close window", "window-close"),
    };
    let close = b == WindowButton::Close;
    row()
        .id(b.id())
        .w(dp(BUTTON))
        .h(dp(34.))
        .flex_shrink_0()
        .justify_center()
        .cursor_pointer()
        .hover(move |d| d.bg(rgb(if close { 0xbb4149 } else { palette().hover })))
        .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(name).build(w, cx))
        .child(icon(glyph, if close { 14. } else { 13. }, palette().text))
        .on_activate(cx.listener(move |s, _, w, cx| match b {
            WindowButton::Minimize => w.minimize_window(),
            WindowButton::Maximize => w.zoom_window(),
            WindowButton::Close => {
                if s.window_close(w, cx) {
                    w.remove_window()
                }
            }
        }))
}

pub(super) fn decorate(mut root: Div, w: &Window, cx: &Context<Browser>) -> Div {
    if !client(w) {
        return root;
    }
    let buttons = layout(w, cx);
    for (left, group) in [(true, buttons.left), (false, buttons.right)] {
        if group.iter().all(Option::is_none) {
            continue;
        }
        let separator = || div().h(dp(15.)).w(px(1.)).bg(rgb(palette().line));
        root = root.child(
            row()
                .absolute()
                .top_0()
                .h(dp(34.))
                .occlude()
                .when(left, |d| d.left_0())
                .when(!left, |d| d.right_0().child(separator()))
                .children(group.into_iter().flatten().map(|b| control(b, w, cx)))
                .when(left, |d| d.child(separator())),
        );
    }
    root.capture_any_mouse_down(cx.listener(|s, _, _, _| s.window_drag = None))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|s, _, _, _| s.window_drag = None),
        )
        .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
            if e.pressed_button != Some(MouseButton::Left) {
                s.window_drag = None;
                return;
            }
            if let Some(start) = s.window_drag
                && ((e.position.x - start.x).abs() >= dp(3.)
                    || (e.position.y - start.y).abs() >= dp(3.))
            {
                s.window_drag = None;
                cx.stop_propagation();
                w.start_window_move()
            }
        }))
}
