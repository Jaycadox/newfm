//! Arm an existing button for one action. A late mouse-up, an old animation
//! timer or an action with the same label on another row cannot approve it.
use super::*;

const TIME: Duration = Duration::from_secs(5);
const FADE: Duration = Duration::from_millis(320);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp(Instant);
impl Stamp {
    pub(super) fn active(self) -> bool {
        self.0.elapsed() < TIME
    }
    pub(super) fn strength(self) -> f32 {
        (TIME.saturating_sub(self.0.elapsed()).as_secs_f32() / FADE.as_secs_f32()).min(1.)
    }
}
pub(super) struct Armed<T> {
    pub(super) stamp: Stamp,
    pub(super) value: T,
}

impl<T: 'static> Armed<T> {
    pub(super) fn set(
        s: &mut Browser,
        value: T,
        slot: fn(&mut Browser) -> &mut Option<Self>,
        cx: &mut Context<Browser>,
    ) {
        let stamp = Stamp(Instant::now());
        *slot(s) = Some(Self { stamp, value });
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(TIME - FADE).await;
            // Only the short fade needs redraws, even in paused monitors.
            loop {
                if !view
                    .update(cx, |s, cx| {
                        let entry = slot(s);
                        if entry.as_ref().is_none_or(|a| a.stamp != stamp) {
                            return false;
                        }
                        cx.notify();
                        if !stamp.active() {
                            *entry = None;
                            return false;
                        }
                        true
                    })
                    .unwrap_or_default()
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
        })
        .detach();
    }
    pub(super) fn accept(slot: &mut Option<Self>, stamp: Stamp) -> Option<T> {
        if slot.as_ref()?.stamp != stamp || !stamp.active() {
            return None;
        }
        slot.take().map(|a| a.value)
    }
}

/// Reserve the same width in each state. The confirmation always runs on
/// release, even with the press-to-activate preference.
pub(super) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    danger: bool,
    active: bool,
    stamp: Option<Stamp>,
    cx: &Context<Browser>,
    callback: impl Fn(&mut Browser, Option<Stamp>, &mut Context<Browser>) + 'static,
) -> Stateful<Div> {
    let hint = hint.into();
    let tone = if danger { 0xc33b45 } else { 0x2268b4 };
    let ordinary = if danger {
        if palette().light { 0xa1272a } else { 0xff938b }
    } else {
        palette().text
    };
    let title = label.into();
    let mut d = action(
        id,
        if stamp.is_some() {
            "Confirm".into()
        } else {
            title
        },
        active,
    )
    .min_w(dp(66.))
    .px_1()
    .justify_center()
    .text_color(rgb(ordinary))
    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx));
    if let Some(t) = stamp {
        d = d
            .bg(rgb(tone))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0xffffff))
            .hover(|d| d.bg(rgb(tone)).text_color(rgb(0xffffff)))
            .opacity(0.28 + 0.72 * t.strength());
        d.on_release(cx.listener(move |s, _, _, cx| callback(s, Some(t), cx)))
    } else {
        d.on_activate(cx.listener(move |s, _, _, cx| callback(s, None, cx)))
    }
}
