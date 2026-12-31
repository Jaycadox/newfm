use super::*;
use std::path::Path;

// Shared by SVG rendering and font discovery. Only initialize on a worker.
pub fn database() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> =
        std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            if let Ok(exe) = std::env::current_exe()
                && std::env::var_os("APPDIR").is_some()
                && let Some(usr) = exe.parent().and_then(Path::parent)
            {
                db.load_fonts_dir(usr.join("share/fonts"));
            }
            for family in ["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"] {
                if db
                    .faces()
                    .any(|face| face.families.iter().any(|(name, _)| name == family))
                {
                    db.set_sans_serif_family(family);
                    break;
                }
            }
            Arc::new(db)
        })
        .clone()
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Fonts {
    pub interface: String,
    pub text: String,
    pub code: String,
    pub console: String,
}

impl Fonts {
    pub fn ui(&self) -> SharedString {
        if self.interface.is_empty() {
            "Inter".into()
        } else {
            self.interface.clone().into()
        }
    }
    pub fn mono(&self, w: &Window) -> SharedString {
        if self.code.is_empty() {
            mono(w).into()
        } else {
            self.code.clone().into()
        }
    }
    pub fn preview(&self, doc: &text::Document, w: &Window) -> SharedString {
        if doc.language == "Plain Text" && !self.text.is_empty() {
            self.text.clone().into()
        } else {
            self.mono(w)
        }
    }
}

#[derive(Clone)]
pub struct Family {
    pub name: SharedString,
    pub fixed: bool,
    search: String,
}

pub fn catalog(names: Vec<String>) -> Vec<Family> {
    let db = database();
    let fixed: HashSet<_> = db
        .faces()
        .filter(|f| f.monospaced)
        .flat_map(|f| f.families.iter().map(|(n, _)| n.as_str()))
        .collect();
    let mut families: Vec<_> = names
        .into_iter()
        .filter(|s| !s.starts_with('.'))
        .map(|name| Family {
            fixed: fixed.contains(name.as_str()),
            search: name.to_lowercase(),
            name: name.into(),
        })
        .collect();
    families.sort_by(|a, b| a.search.cmp(&b.search));
    families
}

impl Cmd {
    pub fn is_font(self) -> bool {
        matches!(
            self,
            Self::InterfaceFont | Self::TextFont | Self::CodeFont | Self::ConsoleFont
        )
    }
    pub fn font_sample(self) -> &'static str {
        match self {
            Self::InterfaceFont => "Documents    24 items    1.8 GB",
            Self::TextFont => "The quick brown fox jumps over 42 lazy dogs.",
            Self::CodeFont => "fn main() { let x = [0, 1, 2]; }",
            Self::ConsoleFont => "~/src $ git status  •  0O 1Il |",
            _ => unreachable!(),
        }
    }
}

impl Browser {
    pub fn prepare_fonts(&mut self, cx: &mut Context<Self>) {
        if self.families.is_some() {
            return;
        }
        let fonts = cx.text_system().clone();
        let task = cx
            .background_executor()
            .spawn(async move { catalog(fonts.all_font_names()) });
        cx.spawn(async move |this, cx| {
            let list = task.await;
            let _ = this.update(cx, |s, cx| {
                s.families = Some(list);
                cx.notify();
            });
        })
        .detach();
    }
    pub fn font_options(&self, a: Cmd) -> Vec<SharedString> {
        let fixed = matches!(a, Cmd::ConsoleFont | Cmd::CodeFont);
        let query = self.query.trim().to_lowercase();
        let mut options = vec![];
        if "automatic default".contains(&query) {
            options.push(SharedString::default());
        }
        if let Some(families) = &self.families {
            options.extend(
                families
                    .iter()
                    .filter(|f| {
                        (!fixed || f.fixed)
                            && query.split_whitespace().all(|term| f.search.contains(term))
                    })
                    .map(|f| f.name.clone()),
            );
        }
        options
    }
    pub fn current_font(&self, a: Cmd) -> &str {
        let f = &self.settings.fonts;
        match a {
            Cmd::InterfaceFont => &f.interface,
            Cmd::TextFont => &f.text,
            Cmd::CodeFont => &f.code,
            Cmd::ConsoleFont => &f.console,
            _ => unreachable!(),
        }
    }
    pub fn choose_font(
        &mut self,
        a: Cmd,
        name: SharedString,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let f = &mut self.settings.fonts;
        match a {
            Cmd::InterfaceFont => f.interface = name.to_string(),
            Cmd::TextFont => f.text = name.to_string(),
            Cmd::CodeFont => f.code = name.to_string(),
            Cmd::ConsoleFont => {
                f.console = name.to_string();
                self.dock.family = name;
            }
            _ => unreachable!(),
        }
        ui::appearance::apply(&self.settings, cx);
        self.persist(cx);
        self.dismiss(w, cx);
    }
}
