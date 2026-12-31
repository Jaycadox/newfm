use super::*;
use nucleo_matcher::{
    Config, Matcher,
    pattern::{CaseMatching, Normalization, Pattern},
};
macro_rules! commands{
 ($($a:ident,$name:literal,$icon:literal,$key:literal;)*)=>{
 #[derive(Clone,Copy,PartialEq,Eq,Debug)]
 pub enum Cmd{$($a,)*}
 pub const ALL:&[Cmd]=&[$(Cmd::$a,)*];
 impl Cmd{
 pub fn name(self)->&'static str{match self{$(Self::$a=>$name,)*}}
 pub fn icon(self)->&'static str{match self{$(Self::$a=>$icon,)*}}
 pub fn key(self)->&'static str{match self{$(Self::$a=>$key,)*}}
 }
 }}
commands! {
 Open,"Open","folder-open","enter";
 NewTab,"New tab","plus","ctrl-t";
 Split,"Toggle split view","columns-2","f3";
 Filter,"Filter this folder","search","ctrl-f";
 Location,"Go to path","corner-down-right","ctrl-l";
 Folder,"New folder","folder-plus","ctrl-shift-n";
 File,"New file","file-plus","ctrl-n";
 Pin,"Toggle bookmark","bookmark","ctrl-d";
 Grid,"Thumbnail grid","grid-2x2","ctrl-2";
 List,"Details view","list","ctrl-1";
 Hidden,"Toggle hidden files","eye","ctrl-h";
 Settings,"Settings","settings","ctrl-,";
 Rename,"Rename","pencil","f2";
 Copy,"Copy","copy","ctrl-c";
 Cut,"Cut","scissors","ctrl-x";
 Paste,"Paste here","clipboard-paste","ctrl-v";
 CopyPath,"Copy path","link","ctrl-shift-c";
 Trash,"Move to trash","trash-2","delete";
 Info,"Properties & preview","info","space";
 Select,"Select all","check-check","ctrl-a";
 Other,"Open folder in other pane","columns-2","ctrl-enter";
 Terminal,"Open terminal here","terminal","ctrl-shift-t";
 Sidebar,"Toggle sidebar","panel-left","ctrl-b";
 Refresh,"Refresh","refresh-cw","f5";
 Up,"Parent folder","arrow-up","alt-up";
 Back,"Back","arrow-left","alt-left";
 Forward,"Forward","arrow-right","alt-right";
 Home,"Home folder","house","alt-home";
 Switch,"Focus other pane","arrow-left-right","tab";
 Next,"Next tab","chevron-right","ctrl-tab";
 Close,"Close tab","x","ctrl-w";
 Palette,"Command palette","command","ctrl-p";
}
use Cmd::*;
impl Browser {
    pub fn matches(&self) -> Vec<Cmd> {
        let mut matcher = Matcher::new(Config::DEFAULT);
        let pat = Pattern::parse(&self.query, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = vec![];
        let mut matches: Vec<_> = ALL
            .iter()
            .filter(|&&a| a != Palette)
            .filter_map(|&a| {
                let text = format!("{} {}", a.name(), a.key());
                pat.score(nucleo_matcher::Utf32Str::new(&text, &mut buf), &mut matcher)
                    .map(|score| (score, a))
            })
            .collect();
        matches.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
        matches.into_iter().map(|(_, a)| a).collect()
    }
    pub fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.focus.focus(w, cx);
        cx.notify()
    }
    pub fn popup(&mut self, a: Cmd, value: String, w: &mut Window, cx: &mut Context<Self>) {
        self.dialog = Some(a);
        self.highlight = 0;
        self.menu_scroll = UniformListScrollHandle::new();
        self.query = value.clone();
        if matches!(a, Palette | Location | Filter | Rename | File | Folder) {
            self.input.update(cx, |s, cx| {
                s.set_placeholder(
                    match a {
                        Palette => "Search commands or shortcuts…",
                        Filter => "Part of a file name…",
                        Location => "Folder or file path",
                        _ => "Name",
                    },
                    w,
                    cx,
                );
                s.set_value(value, w, cx);
                s.focus(w, cx);
                s.select_all(w, cx)
            });
        } else {
            self.focus.focus(w, cx)
        }
        cx.notify()
    }
    pub fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = self.dialog else { return };
        let text = self.query.clone();
        if a == Palette {
            if let Some(&act) = self.matches().get(self.highlight) {
                self.run(act, w, cx)
            }
            return;
        }
        let dir = self.tab().path.clone();
        let selected = self.selected();
        self.dismiss(w, cx);
        match a {
            Filter => {
                self.tab_mut().filter = text;
                self.tab_mut().scroll = UniformListScrollHandle::new();
                self.load(self.active, self.tab().loading, cx)
            }
            Location => {
                let p = if text == "~" {
                    home()
                } else if let Some(rest) = text.strip_prefix("~/") {
                    home().join(rest)
                } else {
                    dir.join(text)
                };
                let task = cx.background_executor().spawn(async move {
                    p.canonicalize().map(|p| {
                        let dir = p.is_dir();
                        (p, dir)
                    })
                });
                cx.spawn(async move |this, cx| {
                    let res = task.await;
                    let _ = this.update(cx, |s, cx| match res {
                        Ok((p, true)) => s.go(p, true, cx),
                        Ok((p, false)) => s.external("xdg-open", p, cx),
                        Err(e) => {
                            s.message = e.to_string();
                            cx.notify()
                        }
                    });
                })
                .detach()
            }
            Trash => self.operate(Operation::Trash(selected), cx),
            Rename | File | Folder => match named(&dir, &text) {
                Ok(dst) if a == Rename => {
                    if let Some(src) = selected.first() {
                        if src != &dst {
                            self.operate(Operation::Rename(src.clone(), dst), cx)
                        }
                    }
                }
                Ok(dst) => self.operate(Operation::Create(dst, a == Folder), cx),
                Err(e) => self.message = e.to_string(),
            },
            _ => {}
        }
    }
    pub fn selected(&self) -> Vec<PathBuf> {
        self.tab().selection.iter().cloned().collect()
    }
    pub fn persist(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = save(&self.settings) {
            self.message = e.to_string()
        }
        cx.notify()
    }
    pub fn reproject(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.panes.len() {
            self.load(i, self.panes[i].tab().loading, cx)
        }
    }
    pub fn run(&mut self, a: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(w, cx);
        self.message.clear();
        let dir = self.tab().path.clone();
        let idx = self.active;
        let grid = self.tab().grid;
        let n = self.tab().selection.len();
        if matches!(a, Open | Rename | Info | Other) && n != 1 {
            self.message = "Select one item first".into();
            return;
        }
        if matches!(a, Cut | Copy | CopyPath | Trash) && n == 0 {
            self.message = "Select files or folders first".into();
            return;
        }
        match a {
            Open | Other => {
                let p = self.selected().remove(0);
                if a == Other {
                    if !self.tab().data.iter().any(|e| e.path == p && e.dir) {
                        self.message = "Select a folder".into();
                        return;
                    }
                    if self.panes.len() == 1 {
                        self.panes.push(Pane::new(p.clone(), grid));
                    }
                    self.active = 1 - idx;
                    self.go(p, true, cx)
                } else if let Some(i) = self
                    .tab()
                    .ids
                    .iter()
                    .position(|&i| self.tab().data[i].path == p)
                {
                    self.open(i, cx)
                }
            }
            Back | Forward => {
                let t = self.tab_mut();
                let p = if a == Back {
                    t.back.pop()
                } else {
                    t.forward.pop()
                };
                if let Some(p) = p {
                    if a == Back {
                        t.forward.push(dir)
                    } else {
                        t.back.push(dir)
                    }
                    self.go(p, false, cx)
                }
            }
            Home => self.go(home(), true, cx),
            Up => {
                if let Some(p) = dir.parent() {
                    self.go(p.to_owned(), true, cx)
                }
            }
            Split => {
                if self.panes.len() == 2 {
                    self.panes.remove(1 - idx);
                    self.active = 0;
                } else {
                    self.panes.push(Pane::new(dir, !grid));
                }
                self.load(self.active, true, cx);
                if self.panes.len() == 2 {
                    self.load(1, true, cx)
                }
            }
            Switch => {
                if self.panes.len() == 2 {
                    self.active = 1 - idx
                }
            }
            NewTab => {
                let pane = &mut self.panes[idx];
                pane.tabs.push(Tab::new(dir, grid));
                pane.current = pane.tabs.len() - 1;
                self.load(idx, true, cx)
            }
            Close => {
                let pane = &mut self.panes[idx];
                if pane.tabs.len() > 1 {
                    pane.tabs.remove(pane.current);
                    pane.current = pane.current.min(pane.tabs.len() - 1);
                    self.load(idx, true, cx)
                } else if self.panes.len() == 2 {
                    self.active = 1 - idx;
                    self.run(Split, w, cx)
                } else if !self.busy {
                    w.remove_window()
                }
            }
            Next => {
                let pane = &mut self.panes[idx];
                pane.current = (pane.current + 1) % pane.tabs.len();
                self.load(idx, true, cx)
            }
            Pin => {
                let pins = &mut self.settings.bookmarks;
                if pins.contains(&dir) {
                    pins.retain(|p| p != &dir)
                } else {
                    pins.push(dir)
                }
                self.persist(cx)
            }
            Refresh => self.load(idx, true, cx),
            Grid | List => {
                self.tab_mut().grid = a == Grid;
                self.tab_mut().scroll = UniformListScrollHandle::new();
                self.settings.grid = a == Grid;
                self.persist(cx)
            }
            Hidden => {
                self.settings.hidden = !self.settings.hidden;
                self.persist(cx);
                self.reproject(cx)
            }
            Sidebar => {
                self.settings.no_sidebar = !self.settings.no_sidebar;
                self.persist(cx)
            }
            Select => {
                let t = self.tab_mut();
                t.selection = t.ids.iter().map(|&i| t.data[i].path.clone()).collect();
            }
            Copy | Cut => {
                self.clipboard = Some((self.selected(), a == Cut));
                self.message = format!("{n} ready to {}", if a == Copy { "copy" } else { "move" })
            }
            Paste => {
                if let Some((paths, cut)) = self.clipboard.clone() {
                    if !self.busy {
                        self.operate(Operation::Paste(paths, dir, cut), cx);
                        if cut {
                            self.clipboard = None
                        }
                    }
                } else {
                    self.message = "Copy or cut items in NewFM first".into()
                }
            }
            CopyPath => {
                let text = self
                    .selected()
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.message = "Path copied".into()
            }
            Terminal => {
                let bin = [
                    "xdg-terminal-exec",
                    "foot",
                    "kitty",
                    "alacritty",
                    "ghostty",
                    "konsole",
                    "gnome-terminal",
                    "xterm",
                ]
                .into_iter()
                .find(|b| std::path::Path::new("/usr/bin").join(b).exists())
                .unwrap_or("xterm");
                self.external(bin, dir, cx)
            }
            _ => {
                let value = match a {
                    Rename => label(&self.selected()[0]),
                    Filter => self.tab().filter.clone(),
                    Location => dir.display().to_string(),
                    _ => String::new(),
                };
                self.popup(a, value, w, cx)
            }
        }
        cx.notify()
    }
    pub fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        if key == "escape" {
            if self.dialog.is_some() {
                self.dismiss(w, cx)
            } else if !self.tab().filter.is_empty() {
                self.tab_mut().filter.clear();
                self.reproject(cx)
            } else {
                self.tab_mut().selection.clear();
                self.message.clear();
                cx.notify()
            }
            cx.stop_propagation();
            return;
        }
        if let Some(a) = self.dialog {
            if a == Palette && matches!(key, "up" | "down") {
                let n = self.matches().len().max(1);
                self.highlight = (self.highlight + if key == "down" { 1 } else { n - 1 }) % n;
                self.menu_scroll
                    .scroll_to_item(self.highlight, ScrollStrategy::Nearest);
                cx.stop_propagation();
                w.prevent_default();
                cx.notify()
            }
            if a == Trash && key == "enter" {
                self.submit(w, cx)
            }
            return;
        }
        let combo = format!(
            "{}{}{}{}",
            if m.control { "ctrl-" } else { "" },
            if m.alt { "alt-" } else { "" },
            if m.shift { "shift-" } else { "" },
            key.to_lowercase()
        );
        if let Some(&a) = ALL.iter().find(|a| a.key() == combo) {
            self.run(a, w, cx)
        } else if key == "backspace" {
            self.run(Up, w, cx)
        } else if matches!(key, "down" | "up" | "right" | "left" | "home" | "end") {
            let cols = self.columns(w, self.active);
            let t = self.tab_mut();
            let n = t.ids.len();
            if n == 0 {
                return;
            }
            let current = t.cursor.unwrap_or(0);
            let next = match key {
                "home" => 0,
                "end" => n - 1,
                _ if t.cursor.is_none() => 0,
                "up" => current.saturating_sub(cols),
                "down" => current + cols,
                "left" => current.saturating_sub(1),
                _ => current + 1,
            }
            .min(n - 1);
            t.pick(next, m.control, m.shift);
            t.scroll
                .scroll_to_item(next / cols, ScrollStrategy::Nearest);
            cx.notify()
        } else {
            return;
        }
        cx.stop_propagation();
        w.prevent_default()
    }
}
