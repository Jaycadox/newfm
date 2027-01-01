//! Context actions for ephemeral targets. A process or service menu owns
//! the identity it opened on. It cannot fall back to file selection actions.
use super::*;
use std::{rc::Rc, sync::Weak};

type Handler = dyn Fn(&mut Browser, &mut Window, &mut Context<Browser>);
#[derive(Clone)]
pub struct ContextChoice {
    pub title: SharedString,
    pub icon: &'static str,
    pub danger: bool,
    pub warning: Option<&'static str>,
    pub file: Option<Cmd>,
    handler: Option<Rc<Handler>>,
}
impl ContextChoice {
    pub fn new(
        icon: &'static str,
        title: impl Into<SharedString>,
        f: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            icon,
            danger: false,
            warning: None,
            file: None,
            handler: Some(Rc::new(f)),
        }
    }
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
    pub fn submit(&self, b: &mut Browser, w: &mut Window, cx: &mut Context<Browser>) {
        if self.warning.is_some() {
            return;
        }
        if let Some(file) = self.file {
            b.run(file, w, cx);
        } else if let Some(handler) = &self.handler {
            b.dismiss(w, cx);
            handler(b, w, cx);
        }
    }
}

pub(super) struct ToolMenu {
    actions: Vec<ContextChoice>,
    ticket: Arc<()>,
}
impl Browser {
    pub fn tool_menu(
        &mut self,
        position: Point<Pixels>,
        title: String,
        actions: Vec<ContextChoice>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Weak<()> {
        let ticket = Arc::new(());
        let token = Arc::downgrade(&ticket);
        self.context_menu = Some(ActionMenu {
            tool: Some(ToolMenu { actions, ticket }),
            position,
            media: None,
            formats: None,
            batch: None,
            result: None,
            volume: None,
            folder: None,
            terminal: self.settings.program_terminal,
        });
        self.popup(Palette, String::new(), w, cx);
        self.input
            .update(cx, |i, cx| i.set_placeholder(title, w, cx));
        token
    }
    pub fn extend_tool_menu(
        &mut self,
        token: &Weak<()>,
        actions: Vec<ContextChoice>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tool) = self.context_menu.as_mut().and_then(|m| m.tool.as_mut())
            && token.ptr_eq(&Arc::downgrade(&tool.ticket))
        {
            // Existing rows stay put even if the service manager is slow.
            tool.actions.extend(actions);
            cx.notify();
        }
    }
    pub fn has_tool_menu(&self) -> bool {
        self.context_menu.as_ref().is_some_and(|m| m.tool.is_some())
    }
    pub fn menu_choices(&self) -> Vec<ContextChoice> {
        let Some(tool) = self.context_menu.as_ref().and_then(|m| m.tool.as_ref()) else {
            return self
                .matches()
                .into_iter()
                .map(|a| ContextChoice {
                    title: self.action_name(a).into(),
                    icon: a.icon(),
                    danger: matches!(a, DeleteNow | ClearTrash),
                    warning: self.context_warning(a),
                    file: Some(a),
                    handler: None,
                })
                .collect();
        };
        if self.query.is_empty() {
            return tool.actions.clone();
        }
        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(&self.query, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = vec![];
        let mut matching = tool
            .actions
            .iter()
            .filter_map(|item| {
                let score = pattern.score(
                    nucleo_matcher::Utf32Str::new(&item.title, &mut buf),
                    &mut matcher,
                )?;
                Some((std::cmp::Reverse(score), item))
            })
            .collect::<Vec<_>>();
        matching.sort_by_key(|e| e.0);
        matching.into_iter().map(|(_, i)| i.clone()).collect()
    }
}
