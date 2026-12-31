use super::{Arc, Browser, Cmd, Context, HashSet, SharedString, Theme, Window, mono, ui};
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

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Fonts {
    pub interface: String,
    #[serde(alias = "code")]
    pub monospace: String,
    pub interface_size: f32,
    pub monospace_size: f32,
}

pub const UI_SIZE: f32 = 12.5;
pub const MONO_SIZE: f32 = 12.;

impl Default for Fonts {
    fn default() -> Self {
        Self {
            interface: String::new(),
            monospace: String::new(),
            interface_size: UI_SIZE,
            monospace_size: MONO_SIZE,
        }
    }
}

impl Fonts {
    pub fn clamp_sizes(&mut self) {
        self.interface_size = self.interface_size.clamp(9., 18.);
        self.monospace_size = self.monospace_size.clamp(8., 28.);
    }

    pub fn preview_metrics(&self) -> (f32, f32, f32) {
        let size = self.monospace_size;
        (size, size * 1.5, size * 3.5)
    }

    pub fn ui(&self) -> SharedString {
        if self.interface.is_empty() {
            "Inter".into()
        } else {
            self.interface.clone().into()
        }
    }
    pub fn mono(&self, w: &Window) -> SharedString {
        if self.monospace.is_empty() {
            mono(w).into()
        } else {
            self.monospace.clone().into()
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
        matches!(self, Self::InterfaceFont | Self::MonoFont)
    }
    pub fn font_sample(self) -> &'static str {
        match self {
            Self::InterfaceFont => "Documents    24 items    1.8 GB",
            Self::MonoFont => "$ fn main() { let x = 0; }   0O 1Il |",
            _ => unreachable!(),
        }
    }
}

impl Browser {
    pub fn prepare_fonts(&mut self, cx: &mut Context<Self>) {
        self.filter_fonts();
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
                s.filter_fonts();
                if !s.query.is_empty() {
                    s.preview_highlight(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    // Rebuild only for a new search or a newly available catalog. Scrolling
    // and hover reuse the visible choices without rescanning every family.
    pub fn filter_fonts(&mut self) {
        let Some(role) = self.dialog.filter(|a| a.is_font()) else {
            return;
        };
        let families = self.families.as_deref().unwrap_or_default();
        self.font_options = Arc::new(filtered(families, role, &self.query));
    }
    pub fn current_font(&self, a: Cmd) -> &str {
        let f = &self.settings.fonts;
        match a {
            Cmd::InterfaceFont => &f.interface,
            Cmd::MonoFont => &f.monospace,
            _ => unreachable!(),
        }
    }
    pub fn fonts(&self) -> &Fonts {
        self.font_preview.as_ref().unwrap_or(&self.settings.fonts)
    }
    fn candidate(&self, a: Cmd, name: &str) -> Fonts {
        let mut f = self.settings.fonts.clone();
        match a {
            Cmd::InterfaceFont => f.interface = name.into(),
            Cmd::MonoFont => f.monospace = name.into(),
            _ => unreachable!(),
        }
        f
    }
    // Keep prospective choices separate from settings. An unrelated save in
    // another pane must never commit a hovered font.
    fn set_font_preview(&mut self, preview: Option<Fonts>, cx: &mut Context<Self>) {
        if self.font_preview == preview {
            return;
        }
        self.font_preview = preview;
        self.dock.family = self.fonts().monospace.clone().into();
        let family = self.fonts().ui();
        if Theme::global(cx).font_family != family {
            Theme::update(cx, |theme| theme.font_family = family);
        }
        cx.notify();
    }
    pub fn clear_font_preview(&mut self, cx: &mut Context<Self>) {
        self.font_scroll = false;
        self.set_font_preview(None, cx);
    }
    pub fn preview_highlight(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.dialog.filter(|a| a.is_font()) else {
            return;
        };
        let preview = self
            .font_options
            .get(self.highlight)
            .map(|name| self.candidate(a, name));
        self.set_font_preview(preview, cx);
    }
    pub fn choose_font(
        &mut self,
        a: Cmd,
        name: SharedString,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.fonts = self.candidate(a, &name);
        self.dock.family = self.settings.fonts.monospace.clone().into();
        ui::appearance::apply(&self.settings, cx);
        self.persist(cx);
        self.dismiss(w, cx);
    }
}

fn filtered(families: &[Family], role: Cmd, query: &str) -> Vec<SharedString> {
    let query = query.trim().to_lowercase();
    let mut options = vec![];
    if query.is_empty() || query == "default" {
        options.push(SharedString::default());
    }
    options.extend(
        families
            .iter()
            .filter(|f| {
                (role == Cmd::InterfaceFont || f.fixed)
                    && query.split_whitespace().all(|term| f.search.contains(term))
            })
            .map(|f| f.name.clone()),
    );
    options
}

#[test]
fn only_the_interface_accepts_proportional_fonts() {
    let families = [("Sans", false), ("Example Mono", true)].map(|(name, fixed)| Family {
        name: name.into(),
        fixed,
        search: name.to_lowercase(),
    });
    assert_eq!(filtered(&families, Cmd::InterfaceFont, "").len(), 3);
    assert_eq!(filtered(&families, Cmd::MonoFont, "").len(), 2);
    assert!(filtered(&families, Cmd::MonoFont, "sans").is_empty());
    for role in [Cmd::InterfaceFont, Cmd::MonoFont] {
        assert_eq!(
            filtered(&families, role, "MONO ex")[0].as_ref(),
            "Example Mono"
        );
    }
}
