//! Primary button timing. GPUI still owns hit testing, drag cancellation,
//! keyboard activation and touch gestures.
use super::*;
use std::{cell::Cell, rc::Rc};

thread_local! {
    // Read when a control is built, just like the current palette and scale.
    static ON_DOWN: Cell<bool> = const { Cell::new(false) };
    // There is only one primary mouse button. A press can change the timing
    // setting itself or replace the entire view before its release arrives.
    static RELEASE: Cell<Option<WindowId>> = const { Cell::new(None) };
}

pub(super) fn configure(on_down: bool) {
    ON_DOWN.set(on_down);
}

type Listener = dyn Fn(&ClickEvent, &mut Window, &mut App);

pub(super) trait Activate: StatefulInteractiveElement {
    fn on_activate(self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        if ON_DOWN.get() {
            self.activate_on_down(Rc::new(f))
        } else {
            self.on_release(f)
        }
    }

    // Keep destructive confirmations cancellable by sliding off the button.
    fn on_release(self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_mouse_down(MouseButton::Left, |_, w, cx| {
            RELEASE.set(Some(w.window_handle().window_id()));
            // A nested button owns the gesture, including inside a draggable
            // title or a selectable row.
            cx.stop_propagation();
        })
        .on_click(move |event, w, cx| {
            if let ClickEvent::Mouse(e) = event
                && (e.up.button != MouseButton::Left
                    || RELEASE.take() != Some(w.window_handle().window_id()))
            {
                return;
            }
            f(event, w, cx);
        })
    }

    fn activate_on_down(self, f: Rc<Listener>) -> Self {
        let other = f.clone();
        self.on_mouse_down(MouseButton::Left, move |e, w, cx| {
            RELEASE.set(None);
            cx.stop_propagation();
            let event = ClickEvent::Mouse(MouseClickEvent {
                down: e.clone(),
                up: MouseUpEvent {
                    button: e.button,
                    position: e.position,
                    modifiers: e.modifiers,
                    click_count: e.click_count,
                },
            });
            f(&event, w, cx);
        })
        .on_click(move |event, w, cx| {
            if !matches!(event, ClickEvent::Mouse(_)) {
                other(event, w, cx)
            }
        })
    }
}
impl<T: StatefulInteractiveElement> Activate for T {}
