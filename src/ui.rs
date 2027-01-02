pub(crate) mod appearance;
pub(crate) mod effects;
use effects::Layer;
pub(crate) mod sidebar;
use appearance::{dp, palette, text_dp, units};
pub(crate) mod archive_panel;
mod chrome;
mod click;
use click::Activate;
pub(crate) mod code;
pub(crate) mod database_view;
mod detail;
mod folder_icon;
use folder_icon::{folder, place_icon};
mod dock;
pub(crate) mod drag;
pub(crate) mod mods;
mod mount_index;
pub(crate) mod property_panel;
mod setup;
pub(crate) mod store_panel;
pub(crate) use setup::Remedies;
pub(crate) mod applications;
mod specimen;
pub(crate) mod tools;
pub(crate) mod updates;
pub(crate) mod workspace;
use super::*;
use crate::layout::Item;
use Cmd::*;
use drag::Destination;
use motion::Surface;
// Attach to any folder-bearing control, including virtualized picker rows.
// Capture the path rather than a row number that can change after a refresh.
fn folder_actions<E: InteractiveElement>(
    element: E,
    view: WeakEntity<Browser>,
    path: PathBuf,
    pane: Option<usize>,
) -> E {
    let middle = view.clone();
    let tab = path.clone();
    element
        .on_mouse_down(MouseButton::Right, move |ev, w, cx| {
            cx.stop_propagation();
            let _ = view.update(cx, |s, cx| {
                s.active = pane.unwrap_or_else(|| s.local_pane(w));
                s.context(ev.position, Some(path.clone()), w, cx);
            });
        })
        .on_mouse_down(MouseButton::Middle, move |_, w, cx| {
            cx.stop_propagation();
            let _ = middle.update(cx, |s, cx| {
                s.active = pane.unwrap_or_else(|| s.local_pane(w));
                s.dismiss(w, cx);
                s.new_tab(tab.clone(), cx)
            });
        })
}

const SIDEBAR_INDENT: f32 = 31.;
const SIDEBAR_LABEL: f32 = SIDEBAR_INDENT + 19. + 8.;
// GPUI Root owns the shadow, 1px frame and resize handles on untiled edges.
// Pane sizes and pointer coordinates must use the inside of that frame.
pub(crate) fn content_bounds(w: &Window) -> Bounds<Pixels> {
    let mut p = gpui::component::window_paddings(w);
    if let Decorations::Client { tiling } = w.window_decorations() {
        if !tiling.left {
            p.left += px(1.);
        }
        if !tiling.right {
            p.right += px(1.);
        }
        if !tiling.top {
            p.top += px(1.);
        }
        if !tiling.bottom {
            p.bottom += px(1.);
        }
    }
    let size = w.viewport_size();
    Bounds::from_corners(
        point(p.left, p.top),
        point(size.width - p.right, size.height - p.bottom),
    )
}

// Keep the sweep behind the item's contents and clip it independently of
// the expanding icon. On an accent-filled selection, lift the existing hue.
fn launch_wave(progress: f32, accent: u32, selected: bool) -> Div {
    let (color, strength) = if selected {
        (0xffffff, 0.40)
    } else {
        (accent, 0.26)
    };
    let alpha = strength * (1. - progress.powi(3));
    let tail = linear_color_stop(rgba(color << 8), 0.);
    let crest = linear_color_stop(rgb(color).opacity(alpha), 1.);
    let x = -0.54 + 1.62 * progress;
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .rounded(dp(3.))
        .child(
            row()
                .absolute()
                .left(relative(x))
                .w(relative(0.62))
                .h_full()
                .child(
                    div()
                        .h_full()
                        .w(relative(0.62))
                        .bg(linear_gradient(90., tail, crest)),
                )
                .child(
                    div()
                        .h_full()
                        .flex_1()
                        .bg(linear_gradient(270., tail, crest)),
                ),
        )
}

fn syntax_palette(colors: text::Palette) -> text::Palette {
    let ui = palette();
    colors.on_background(ui.light, ui.bg)
}
fn row() -> Div {
    div().flex().items_center().min_w_0()
}
// Each shared edge has one owner. Keep these fixed even when content overflows.
fn strip() -> Div {
    row()
        .h(dp(35.))
        .flex_shrink_0()
        .bg(Layer::Bars.paint(palette().bar))
        .border_b_1()
        .border_color(rgb(palette().line))
}
fn navigation() -> Div {
    row()
        .when(effects::translucent(), |d| {
            d.bg(Layer::Bars.paint(palette().bg))
        })
        .h(dp(30.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(rgb(palette().line))
}
fn footer() -> Div {
    row()
        .h(dp(29.))
        .flex_shrink_0()
        .border_t_1()
        .border_color(rgb(palette().line))
        .bg(Layer::Bars.paint(palette().side))
}
fn col() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
// All page selectors reserve the top edge while inactive. Focus, hover
// and selection never change the position of the label or adjacent tabs.
fn tab_surface(id: impl Into<ElementId>, active: bool, focused: bool) -> Stateful<Div> {
    let p = palette();
    row()
        .id(id)
        .h(dp(29.))
        .min_w_0()
        .rounded_t_md()
        .cursor_pointer()
        .gap_1()
        .border_t_2()
        .border_color(rgba(0x00000000))
        .when(!active, |d| d.hover(|d| d.bg(rgb(p.hover))))
        .when(active, |d| {
            d.bg(effects::active_tab())
                .border_color(rgb(if focused { p.accent } else { p.line }))
        })
}
fn view_tab(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    symbol: &'static str,
    active: bool,
) -> Stateful<Div> {
    let p = palette();
    tab_surface(id, active, true)
        .px_2()
        .gap_1()
        .text_size(text_dp(12.))
        .text_color(rgb(if active { p.text } else { p.soft }))
        .when(!symbol.is_empty(), |d| {
            d.child(icon(symbol, 15., if active { p.accent } else { p.soft }))
        })
        .child(div().min_w_0().truncate().child(title.into()))
}
pub(crate) fn icon(name: &'static str, n: f32, c: u32) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(dp(n))
        .flex_shrink_0()
        .text_color(rgb(c))
}
// GPUI's missing-family fallback uses regular weight. Choose an installed
// face with a distinct bold variant even when Inter isn't installed.
fn executable_font(w: &Window) -> &'static str {
    static FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        let fonts = w.text_system();
        [
            "Inter",
            ".SystemUIFont",
            "Noto Sans",
            "DejaVu Sans",
            "Liberation Sans",
        ]
        .into_iter()
        .find(|&name| fonts.resolve_font(&font(name)) != fonts.resolve_font(&font(name).bold()))
        .unwrap_or("Inter")
    })
}
fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text_dp(12.))
        .text_color(rgb(palette().soft))
        .truncate()
        .child(text.into())
}
fn setting_defaults() -> &'static files::Settings {
    static DEFAULTS: std::sync::LazyLock<files::Settings> =
        std::sync::LazyLock::new(Default::default);
    &DEFAULTS
}

impl Browser {
    // Keep a slot beside the label even at the default, so changing a value
    // never moves the control under the pointer.
    fn setting_label(
        &self,
        name: &'static str,
        changed: bool,
        cx: &Context<Browser>,
        reset: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) -> Div {
        row()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(marked(name, &self.query, false)),
            )
            .child(div().size(dp(22.)).flex_shrink_0().when(changed, |slot| {
                slot.child(
                    button((ElementId::from("reset-setting"), name))
                        .size(dp(22.))
                        .opacity(0.58)
                        .child(icon(
                            "reset",
                            13.,
                            if palette().light { 0x555555 } else { 0xa5a5a5 },
                        ))
                        .hover(|d| d.opacity(1.).bg(rgb(palette().line)))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(format!(
                                "Reset {name} to default"
                            ))
                            .build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            reset(s, w, cx);
                        })),
                )
            }))
    }
}
#[derive(Default)]
struct SettingRows(Vec<AnyElement>);

impl SettingRows {
    fn add(&mut self, row: impl IntoElement) {
        self.0.push(row.into_any_element());
    }
}

// Every segmented setting shares the same control column. When the
// labels no longer fit beside it, stack the entire column consistently.
#[derive(Clone, Copy)]
struct ChoiceLayout {
    stacked: bool,
    width: Pixels,
}

impl ChoiceLayout {
    fn new(w: &Window) -> Self {
        let width = dp(306.).max(text_dp(280.));
        let available = (content_bounds(w).size.width * 0.94).min(dp(560.));
        Self {
            width,
            stacked: available < width + dp(90.) + text_dp(150.),
        }
    }

    fn line(
        self,
        glyph: Option<&'static str>,
        label: Div,
        choices: impl IntoIterator<Item = Stateful<Div>>,
    ) -> Div {
        let p = palette();
        let title = row()
            .gap_2()
            .when(self.stacked, |d| d.w_full().h(dp(26.)))
            .when(!self.stacked, |d| d.flex_1())
            .when_some(glyph, |d, g| d.child(icon(g, 16., p.soft)))
            .when(glyph.is_none(), |d| d.pl(dp(24.)).text_color(rgb(p.soft)))
            .child(label);
        let group = segment_group(choices)
            .when(self.stacked, |d| d.w_full())
            .when(!self.stacked, |d| d.w(self.width));
        row()
            .flex_shrink_0()
            .px_2()
            .when(self.stacked, |d| d.flex_col().py_1().gap_1())
            .when(!self.stacked, |d| {
                d.h(dp(if glyph.is_some() { 40. } else { 36. })).gap_2()
            })
            .child(title)
            .child(group)
    }
}

fn segment_group(choices: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    let p = palette();
    row()
        .h(dp(29.))
        .flex_shrink_0()
        .rounded(dp(5.))
        .bg(rgb(p.bg))
        .border_1()
        .border_color(rgb(p.line))
        .p(dp(1.))
        .gap(dp(1.))
        .children(choices)
}

fn segment(id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
    button(id)
        .w_auto()
        .h_full()
        .flex_1()
        .min_w_0()
        .rounded(dp(3.))
        .text_size(text_dp(12.))
        .child(div().truncate().child(label))
}

fn dependent_setting(label: Div) -> Div {
    row()
        .h(dp(36.))
        .flex_shrink_0()
        .pl(dp(32.))
        .pr_2()
        .gap_2()
        .child(label.text_color(rgb(palette().soft)))
}

fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    row()
        .id(id)
        .justify_center()
        .size(dp(27.))
        .rounded(dp(4.))
        .cursor_pointer()
        .flex_shrink_0()
        .hover(|s| s.bg(rgb(palette().hover)))
}
type Place = (String, &'static str, PathBuf);
fn system_glyph(path: &std::path::Path) -> Option<&'static str> {
    if path == std::path::Path::new("/") {
        return Some("hard-drive");
    }
    if path.parent() != Some(std::path::Path::new("/")) {
        return None;
    }
    Some(match path.file_name()?.to_str()? {
        "home" => "account-group",
        "boot" | "efi" => "rocket-launch",
        "mnt" => "harddisk-plus",
        "media" => "disc",
        "usr" => "application",
        "etc" => "settings",
        "var" => "database",
        "opt" => "package-variant-closed",
        "bin" => "terminal",
        "sbin" => "tools",
        "lib" | "lib32" | "lib64" | "libx32" => "layers",
        "tmp" => "timer-sand",
        "root" => "shield-account",
        "dev" => "usb-flash-drive",
        "sys" => "chip",
        "proc" => "pulse",
        "run" => "flash",
        "srv" => "server",
        "lost+found" => "lifebuoy",
        "snap" | "nix" => "archive",
        "security" => "shield-lock",
        _ => return None,
    })
}
fn volume_icon(v: &storage::Volume, n: f32) -> AnyElement {
    if let Some(image) = &v.app_icon {
        img(image.clone())
            .size(dp(n))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        icon(v.glyph(), n, v.icon_color()).into_any_element()
    }
}
fn folder_for(
    places: &[Place],
    mounts: &storage::Mounts,
    path: &std::path::Path,
    n: f32,
) -> AnyElement {
    if path == recycle::place() {
        return place_icon("trash-2", n);
    }
    if let Some(v) = mounts.get(path) {
        return volume_icon(v, n);
    }
    if let Some((_, glyph, _)) = places.iter().find(|(_, _, p)| p == path) {
        place_icon(glyph, n)
    } else if let Some(glyph) = system_glyph(path) {
        place_icon(glyph, n)
    } else {
        folder(n).into_any_element()
    }
}
impl Browser {
    fn folder_label(&self, path: &std::path::Path) -> String {
        if path == recycle::place() {
            return "Trash".into();
        }
        self.mounts
            .get(path)
            .filter(|v| v.application.is_some() || v.store.is_some())
            .map_or_else(|| label(path), |v| v.name.clone())
    }
    fn file_icon(&self, e: &Entry, n: f32) -> AnyElement {
        self.scaled_file_icon(e, n, 1., false)
    }
    fn scaled_file_icon(&self, e: &Entry, base: f32, factor: f32, selected: bool) -> AnyElement {
        let n = base * factor;
        if e.dir {
            if let Some(game) = self.steam.games.get(&e.path) {
                return self.steam.icon(game, n);
            }
            return folder_for(&self.places, &self.mounts, &e.path, n);
        }
        if thumbs::video(&e.ext) && base > 24. {
            return row()
                .w(dp(n * 1.65))
                .h(dp(n))
                .rounded(dp(4.))
                .border_1()
                .border_color(rgb(0x584d72))
                .bg(rgb(0x312c40))
                .justify_center()
                .child(icon("play-circle", n * 0.48, 0xc5afe9))
                .into_any_element();
        }
        let (name, color) = if e.link {
            ("file-symlink", 0x6acbdf)
        } else {
            match e.ext.as_str() {
                "png" | "jpg" | "jpeg" | "svg" | "webp" | "avif" | "gif" => {
                    ("file-image", 0x73b9ff)
                }
                v if thumbs::video(v) => ("file-play", 0xc194f8),
                v if model::supported(v) => ("package-variant-closed", 0x7acde4),
                v if media::audio(v) => ("file-music", 0xfb93b0),
                "appimage" => ("application", 0x80baff),
                "snap" => ("package-variant-closed", 0x78caae),
                "flatpak" | "flatpakref" => ("package-variant-closed", 0x81b8f9),
                "exe" | "dll" => {
                    let resource = match (e.ext.as_str(), base <= 24.) {
                        ("exe", true) => "windows/exe-32.png",
                        ("exe", false) => "windows/exe-256.png",
                        (_, true) => "windows/dll-32.png",
                        (_, false) => "windows/dll-256.png",
                    };
                    return img(resource).size(dp(n)).into_any_element();
                }
                "pdf" => ("file-text", 0xff826e),
                "xls" | "xlsm" | "xlsx" | "ods" => ("file-delimited", 0x61cd94),
                "ppt" | "pptx" | "odp" => ("layers", 0xff9065),
                v if media::office(v) => ("file-document", 0x73aaff),
                "psd" | "psb" | "kra" | "ora" | "xcf" => ("layers", 0x67c7ff),
                "ttf" | "ttc" | "otf" => ("format-text", 0xf2c893),
                "zip" | "7z" | "rar" | "gz" | "tar" | "xz" => ("file-archive", 0xe6aa74),
                "c" | "h" => ("language-c", 0x87bfff),
                "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "hh" => ("language-cpp", 0x72a9ff),
                "cs" | "csx" => ("language-csharp", 0xb391fa),
                "css" => ("language-css3", 0x69b1ff),
                "f90" | "f95" | "f03" | "f" => ("language-fortran", 0xbd94fc),
                "go" => ("language-go", 0x57cce6),
                "hs" | "lhs" => ("language-haskell", 0xbe98ff),
                "html" | "htm" | "xhtml" => ("language-html5", 0xff8969),
                "jar" => {
                    let (cup, steam) = if selected {
                        (0xdaf3ff, 0xffbb77)
                    } else {
                        (0x479fda, 0xff7041)
                    };
                    return div()
                        .relative()
                        .size(dp(n))
                        .flex_shrink_0()
                        .child(icon("jar-cup", n, cup))
                        .child(icon("jar-steam", n, steam).absolute().top_0().left_0())
                        .into_any_element();
                }
                "java" => ("language-java", 0xf48967),
                "js" | "mjs" | "cjs" => ("language-javascript", 0xf2d963),
                "kt" | "kts" => ("language-kotlin", 0xcd91ff),
                "lua" => ("language-lua", 0x91aafa),
                "md" | "mdx" | "markdown" => ("language-markdown", 0xa3b8dc),
                "php" | "phtml" => ("language-php", 0xa8aaee),
                "py" | "pyw" | "pyi" | "ipynb" => ("language-python", 0xf3ce67),
                "r" | "rmd" => ("language-r", 0x75aff5),
                "rb" | "erb" | "gemspec" => ("language-ruby", 0xff7474),
                "rs" => ("language-rust", 0xf4ab80),
                "swift" => ("language-swift", 0xff8763),
                "ts" | "mts" | "cts" => ("language-typescript", 0x65aafb),
                "tsx" | "jsx" => ("react", 0x65d4ff),
                "vue" => ("vuejs", 0x65d69e),
                "sass" | "scss" => ("sass", 0xe293bc),
                "sh" | "bash" | "zsh" | "fish" | "ksh" => ("bash", 0x94d8ac),
                "json" | "json5" | "jsonc" | "jsonl" => ("code-json", 0xe4cb7a),
                "toml" | "ini" | "cfg" | "conf" | "env" | "properties" => ("file-cog", 0xb8a0f1),
                "yml" | "yaml" => ("script-text", 0xf38d95),
                "sql" | "sqlite" | "sqlite3" | "db3" | "db" | "gpkg" | "mbtiles" => {
                    ("database", 0x80bee8)
                }
                "xml" | "xaml" | "csproj" => ("xml", 0xf8af70),
                "patch" | "diff" => ("git", 0xf68268),
                "gql" | "graphql" => ("graphql", 0xfa8dd0),
                "csv" | "tsv" => ("file-delimited", 0x7bd09c),
                "dockerfile" => ("docker", 0x5bb6f9),
                "txt" | "log" | "rst" => ("file-document", 0xb7c5d7),
                "ps1" | "bat" | "cmd" => ("console", 0x80affe),
                _ if e.lower.starts_with("dockerfile") => ("docker", 0x5bb6f9),
                _ if e.lower.starts_with(".git") => ("git", 0xf68268),
                _ if matches!(e.lower.as_str(), ".bashrc" | ".zshrc" | ".profile") => {
                    ("bash", 0x94d8ac)
                }
                _ if matches!(
                    e.lower.as_str(),
                    "makefile" | "cmakelists.txt" | "justfile" | ".env"
                ) =>
                {
                    ("file-cog", 0xb8a0f1)
                }
                _ => self
                    .probes
                    .get(e, true)
                    .map_or(("file-text", 0xb1bdce), |v| v.icon),
            }
        };
        icon(name, n, color).into_any_element()
    }
}
impl Browser {
    fn accent(&self) -> u32 {
        palette().accent
    }
    fn tint(&self) -> Rgba {
        rgba((self.accent() << 8) | 0x58)
    }
    fn inspect_width(&self, w: &Window) -> f32 {
        if self.full && !self.tiled(w) {
            return f32::from(content_bounds(w).size.width);
        }
        if self.workspace.custom() {
            return self.workspace.rect(w, Item::Preview).map_or(0., |r| r.w);
        }
        if self.inspector_dir.is_none() {
            return 0.;
        }
        let width = f32::from(content_bounds(w).size.width);
        let max = (width - units(300.) * self.panes.len() as f32).max(width * 0.32);
        self.inspector_width
            .unwrap_or_else(|| {
                (width * if self.panes.len() == 1 { 0.44 } else { 0.30 }).min(units(670.))
            })
            .clamp(units(220.).min(max), max)
            .round()
    }
    fn side_width(&self, w: &Window) -> f32 {
        if self.workspace.custom() {
            return 0.;
        }
        if self.settings.no_sidebar
            || content_bounds(w).size.width - px(self.inspect_width(w))
                < dp(if self.panes.len() == 2 { 880. } else { 670. })
        {
            0.
        } else {
            self.workspace.places_width()
        }
    }
    fn available_width(&self, w: &Window) -> f32 {
        f32::from(content_bounds(w).size.width) - self.side_width(w) - self.inspect_width(w)
    }
    pub fn pane_width(&self, w: &Window, i: usize) -> f32 {
        if i == PREVIEW {
            return self.inspect_width(w);
        }
        if self.workspace.custom() {
            return self.workspace.rect(w, Item::Files(i)).map_or(300., |r| r.w);
        }
        let full = self.available_width(w);
        if self.panes.len() == 1 {
            return full;
        }
        let min = (full * 0.5).min(300.);
        let left = (full * self.split).clamp(min, full - min).round();
        if i == 0 { left } else { full - left }
    }
    pub fn columns(&self, w: &Window, i: usize) -> usize {
        if !self.display_tab(i).grid {
            return 1;
        }
        if let Some((pane, cols)) = self.grid_lock
            && pane == i
        {
            return cols;
        }
        ((self.pane_width(w, i)
            / units(self.display_tab(i).scale())
            / if self.settings.large { 210. } else { 154. }) as usize)
            .max(1)
    }
    fn tool(&self, a: Cmd, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let t = self.view_tab(i);
        let on = match a {
            Info => self.inspector_dir.is_some(),
            Dock => self.dock.visible,
            List => !t.grid,
            Grid => t.grid,
            Split => self.panes.len() > 1,
            Pin => self.settings.bookmarks.contains(&t.path),
            Filter => !t.filter.is_empty(),
            _ => false,
        };
        let off = match a {
            Back => t.back.is_empty(),
            Forward => t.forward.is_empty(),
            Up => t.path.parent().is_none(),
            _ => false,
        };
        let destination = match a {
            Back => t.back.last().map(|v| v.path.as_path()),
            Forward => t.forward.last().map(|v| v.path.as_path()),
            Up => t.path.parent(),
            _ => None,
        };
        button((a.key(), i))
            .when_some(destination, |d, p| {
                folder_actions(d, cx.weak_entity(), p.to_owned(), Some(i))
                    .on_hover(prefetch::hover(cx.weak_entity(), p.to_owned(), None))
            })
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(format!("{}    {}", a.name(), key_label(a)))
                    .build(w, cx)
            })
            .when(on, |d| d.bg(self.tint()))
            .when(off, |d| d.opacity(0.35))
            .child(icon(
                a.icon(),
                16.,
                if on { palette().text } else { palette().soft },
            ))
            .on_activate(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                s.active = i;
                s.run(a, w, cx)
            }))
    }
    fn local_pane(&self, w: &Window) -> usize {
        if self.workspace.visible(w, self.active) {
            return self.active;
        }
        (0..self.panes.len())
            .find(|&i| self.workspace.visible(w, i))
            .unwrap_or(self.active)
    }
    fn tabs(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let pane = &self.panes[i];
        let last = i == self.panes.len() - 1;
        let left = if i == 0 && self.side_width(w) == 0. {
            chrome::space(w, cx, true)
        } else {
            0.
        };
        let right = if last && self.inspector_dir.is_none() {
            chrome::space(w, cx, false)
        } else {
            0.
        };
        let room = (self.pane_width(w, i) - left - right) / units(1.);
        let mut strip = strip()
            .pl(px(units(4.) + left))
            .pr(px(units(4.) + right))
            .pt(dp(4.))
            .gap_1();
        if i == 0 && self.side_width(w) == 0. {
            strip = strip.child(self.tool(Sidebar, i, cx))
        }
        let merged = self.combined(i, w);
        if merged {
            strip = strip
                .child(self.tool(Back, i, cx))
                .child(self.tool(Forward, i, cx))
                .child(self.tool(Up, i, cx))
        }
        let max = (((room - if merged { 710. } else { 126. }) / 130.) as usize).max(1);
        let overflow = pane.tabs.len() > max;
        let reveal = overflow.then_some((pane.current, pane.tabs.len(), room as i32));
        if pane.revealed_tab.replace(reveal) != reveal && overflow {
            pane.tab_strip.scroll_to_item(pane.current);
        }
        let mut tabs = row()
            .id(("folder-tabs", i))
            .track_scroll(&pane.tab_strip)
            .overflow_x_scroll()
            .flex_1()
            .gap_1()
            .h(dp(29.));
        for (j, t) in pane.tabs.iter().enumerate() {
            let on = j == pane.current;
            let tab = tab_surface(
                (if i == 0 { "tab-l" } else { "tab-r" }, j),
                on,
                i == self.active,
            )
            .max_w(dp(if merged { 520. } else { 186. }))
            .when(overflow, |d| {
                d.flex_shrink_0().w(dp(if merged { 265. } else { 146. }))
            })
            .when(!overflow, |d| d.flex_1())
            .gap_2()
            .pl_3()
            .pr_1()
            .map(|d| {
                drag::target(
                    d,
                    cx.weak_entity(),
                    Destination::Folder(t.path.clone()),
                    self.tint(),
                )
            })
            .child(folder_for(&self.places, &self.mounts, &t.path, 16.))
            .child(if merged && on {
                self.breadcrumb(
                    i,
                    if max == 1 || pane.tabs.len() == 1 {
                        room - 655.
                    } else {
                        225.
                    },
                    true,
                    cx,
                )
            } else {
                div()
                    .id("tab-name")
                    .flex_1()
                    .truncate()
                    .child(self.folder_label(&t.path))
            })
            .child(
                button("close-tab")
                    .size(dp(22.))
                    .child(icon("x", 13., palette().soft))
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.active = i;
                        s.panes[i].current = j;
                        s.run(Close, w, cx)
                    })),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    let old = s.tab().id;
                    s.active = i;
                    s.focus.focus(w, cx);
                    if s.panes[i].current != j {
                        s.panes[i].current = j;
                        s.remember_file_tab(old, false);
                        s.load(i, true, cx)
                    }
                    s.workspace.begin(Item::Files(i), e.position);
                    cx.notify()
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.active = i;
                    s.panes[i].current = j;
                    s.workspace.popup(Item::Files(i), e.position, w);
                    cx.notify()
                }),
            );
            if overflow {
                tabs = tabs.child(tab)
            } else {
                strip = strip.child(tab)
            }
        }
        if overflow {
            let page = |forward: bool| {
                let handle = pane.tab_strip.clone();
                let glyph = if forward {
                    "chevron-right"
                } else {
                    "chevron-left"
                };
                button((glyph, i))
                    .child(icon(glyph, 14., palette().soft))
                    .on_activate(cx.listener(move |_, _, _, cx| {
                        let dx = handle.bounds().size.width * if forward { -0.85 } else { 0.85 };
                        let x = (handle.offset().x + dx).clamp(-handle.max_offset().x, px(0.));
                        handle.set_offset(point(x, px(0.)));
                        cx.notify();
                    }))
            };
            strip = strip
                .child(page(false))
                .child(self.viewport(Surface::Tabs(i), Some(&pane.tab_strip), tabs, cx))
                .child(page(true));
        }
        strip = strip
            .child(self.tool(NewTab, i, cx))
            .child(chrome::drag_area(
                div().when(!overflow, |d| d.flex_1()).min_w(dp(18.)),
                w,
                cx,
            ));
        if merged {
            strip = self.toolbar_end(strip, i, room - 440., cx)
        }
        if self.panes.len() == 2 && room > 320. && !(merged && self.searching(i)) {
            let side = if i == 0 {
                layout::Side::Left
            } else {
                layout::Side::Right
            };
            strip = strip.child(self.fold_button(Item::Files(i), i + 1, side, true, cx));
        }
        if last && !(merged && self.searching(i)) {
            strip = strip
                .when(room > 490., |d| {
                    d.child(self.layout_button(Item::Files(i), i, cx))
                })
                .when(room > 300., |d| d.child(self.tool(Palette, i, cx)))
                .when(room > 240., |d| d.child(self.tool(Split, i, cx)))
                .when(room > 210., |d| d.child(self.tool(Info, i, cx)))
        }
        strip
    }
    fn combined(&self, i: usize, w: &Window) -> bool {
        self.settings.combine_toolbar
            && i != PREVIEW
            && self.pane_width(w, i) / units(1.)
                >= if self.workspace.custom() { 840. } else { 760. }
    }
    fn breadcrumb(
        &self,
        i: usize,
        space: f32,
        draggable: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = self.display_tab(i);
        let mut crumbs = row()
            .flex_1()
            .overflow_hidden()
            .gap_1()
            .h_full()
            .cursor_pointer();
        let mut room = space;
        let mut paths = Vec::new();
        for p in t.path.ancestors().take(8) {
            let width = (self.folder_label(p).chars().count() as f32 * 7. + 12.).min(160.);
            if !paths.is_empty() && room < width {
                break;
            }
            paths.push(p);
            if p == recycle::place() || self.mounts.get(p).is_some_and(|v| v.store.is_some()) {
                break;
            }
            room -= width + 21.;
        }
        for (j, p) in paths.into_iter().enumerate().rev() {
            let path = p.to_owned();
            if let Some(d) = self.creation.as_ref().filter(|d| d.pane == i) {
                let virtual_dir = d.missing.as_ref().is_some_and(|first| p.starts_with(first));
                crumbs = crumbs.child(
                    div()
                        .truncate()
                        .px_1()
                        .text_color(rgb(if virtual_dir {
                            self.accent()
                        } else if j == 0 {
                            palette().text
                        } else {
                            palette().soft
                        }))
                        .child(self.folder_label(p)),
                );
                if j > 0 {
                    crumbs = crumbs.child(icon("chevron-right", 12., palette().soft));
                }
                continue;
            }
            crumbs = crumbs.child(
                div()
                    .min_w_0()
                    .truncate()
                    .rounded_sm()
                    .px_1()
                    .py_1()
                    .text_color(rgb(if j == 0 {
                        palette().text
                    } else {
                        palette().soft
                    }))
                    .id((if i == 0 { "crumb-l" } else { "crumb-r" }, j))
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .when(j > 0, |d| {
                        d.on_hover(prefetch::hover(cx.weak_entity(), path.clone(), None))
                    })
                    .map(|d| {
                        drag::target(
                            d,
                            cx.weak_entity(),
                            Destination::Folder(path.clone()),
                            self.tint(),
                        )
                    })
                    .child(self.folder_label(p))
                    .map(|d| folder_actions(d, cx.weak_entity(), path.clone(), Some(i)))
                    .map(|d| {
                        let follow = cx.listener(move |s, event: &ClickEvent, w, cx| {
                            if let ClickEvent::Mouse(e) = event
                                && (e.up.button != MouseButton::Left
                                    || s.workspace.dragging()
                                    || (e.up.position - e.down.position).magnitude()
                                        > f64::from(units(6.)))
                            {
                                return;
                            }
                            cx.stop_propagation();
                            s.active = i;
                            s.focus.focus(w, cx);
                            if j == 0 {
                                s.run(Location, w, cx)
                            } else {
                                s.go(path.clone(), true, cx)
                            }
                        });
                        if draggable {
                            d.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                                    cx.stop_propagation();
                                    s.active = i;
                                    s.focus.focus(w, cx);
                                    s.workspace.begin(Item::Files(i), e.position)
                                }),
                            )
                            .on_click(follow)
                        } else {
                            d.on_activate(follow)
                        }
                    }),
            );
            if j > 0 {
                crumbs = crumbs.child(icon("chevron-right", 13., palette().soft))
            }
        }
        crumbs
            .id(("location", i))
            .on_activate(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                s.active = i;
                s.run(Location, w, cx)
            }))
    }
    fn searching(&self, i: usize) -> bool {
        self.dialog == Some(Filter) && self.active == i
    }
    fn toolbar(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let room = self.pane_width(w, i) / units(1.);
        if room < 465. && self.searching(i) {
            return navigation();
        }
        let bar = navigation()
            .px_2()
            .gap_1()
            .child(self.tool(Back, i, cx))
            .when(room >= 430., |d| d.child(self.tool(Forward, i, cx)))
            .when(room >= 300., |d| d.child(self.tool(Up, i, cx)))
            .child(div().w(px(1.)).h(dp(16.)).bg(rgb(palette().line)))
            .child(self.breadcrumb(i, room - if room >= 580. { 510. } else { 340. }, false, cx));
        self.toolbar_end(bar, i, room, cx)
    }
    fn toolbar_end(&self, bar: Div, i: usize, room: f32, cx: &Context<Self>) -> Div {
        // Reserve the popup's space so no controls peek out from under it.
        if self.searching(i) {
            return bar.child(div().w(dp(328.)).flex_shrink_0());
        }
        let t = self.display_tab(i);
        let wide = room >= 650.;
        let status = if i == self.active && !self.message.is_empty() {
            self.message.clone()
        } else if t.selection.len() > 1 || (room >= 700. && !t.selection.is_empty()) {
            format!("{} selected", t.selection.len())
        } else if t.loading && t.data.is_empty() {
            "Refreshing…".into()
        } else {
            String::new()
        };
        let trash = t.path == recycle::place();
        let bar = bar
            .when(trash && room > 600. && !t.selection.is_empty(), |d| {
                d.child(
                    button(("restore-trash", i))
                        .w_auto()
                        .px_2()
                        .gap_1()
                        .child(icon("arrow-up", 15., palette().soft))
                        .child("Restore")
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.active = i;
                            s.run(RestoreTrash, w, cx);
                        })),
                )
            })
            .when(trash, |d| {
                d.child(
                    button(("empty-trash", i))
                        .w_auto()
                        .px_2()
                        .gap_1()
                        .child(icon(
                            "trash-2",
                            16.,
                            if palette().light { 0xb63c31 } else { 0xff897a },
                        ))
                        .when(room >= 380., |b| b.child("Clear Trash"))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Clear Trash").build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.active = i;
                            s.run(ClearTrash, w, cx);
                        })),
                )
            })
            .when(t.access == admin::Access::Listing, |d| {
                d.child(
                    button(("relock", i))
                        .child(icon("shield-lock", 16., 0xe8b16a))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Return to normal access")
                                .build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.load(i, true, cx);
                        })),
                )
            })
            .when(!status.is_empty(), |d| {
                d.child(
                    small(status.clone())
                        .max_w(dp(180.))
                        .text_color(rgb(palette().text))
                        .id(("pane-status", i))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(status.clone()).build(w, cx)
                        }),
                )
            })
            .when_some(t.git.clone(), |d, g| {
                let title = format!("{}   {}   {}", g.branch, g.ahead, g.last);
                d.child(
                    row()
                        .id(("branch", i))
                        .gap_1()
                        .cursor_pointer()
                        .max_w(dp(if room >= 760. { 132. } else { 22. }))
                        .overflow_hidden()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(title.clone()).build(w, cx)
                        })
                        .child(icon("source-branch", 14., 0x88cba3))
                        .when(room >= 760., |d| {
                            d.child(small(g.branch.clone()).text_color(rgb(palette().text)))
                        })
                        .child(small(if g.changes.is_empty() {
                            String::new()
                        } else {
                            g.changes.len().to_string()
                        }))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.active = i;
                            s.run(Git, w, cx)
                        })),
                )
            })
            .when(!t.filter.is_empty(), |d| d.child(self.tool(Filter, i, cx)))
            .when(room >= 400. && t.filter.is_empty(), |d| {
                let dirs = t.ids.partition_point(|&id| t.pins.folder(t.by_id(id)));
                d.child(
                    row()
                        .id(("counts", i))
                        .gap_1()
                        .px_1()
                        .rounded(dp(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Search this folder    /")
                                .build(w, cx)
                        })
                        .child(icon("folder", 13., palette().soft))
                        .child(small(dirs.to_string()).mr_1())
                        .child(icon("file", 13., palette().soft))
                        .child(small((t.ids.len() - dirs).to_string()))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.active = i;
                            s.run(Filter, w, cx)
                        })),
                )
            })
            .when(!trash, |d| d.child(self.tool(Dock, i, cx)))
            .when(room >= 345., |d| d.child(self.tool(Refresh, i, cx)))
            .child(div().w(px(1.)).h(dp(16.)).mx_1().bg(rgb(palette().line)));
        bar.child(
            button(("sort-by", i))
                .w_auto()
                .px_1()
                .gap_1()
                .when(wide, |d| {
                    d.child(small(match self.settings.sort {
                        Sort::Name => "Name",
                        Sort::Kind => "Type",
                        Sort::Modified => "Modified",
                        Sort::Size => "Size",
                    }))
                })
                .child(icon(
                    if self.settings.reverse {
                        "arrow-down"
                    } else {
                        "arrow-up"
                    },
                    14.,
                    0x72bed9,
                ))
                .tooltip(|w, cx| gpui::component::tooltip::Tooltip::new("Sort by").build(w, cx))
                .on_activate(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.active = i;
                    s.run(SortBy, w, cx)
                })),
        )
        .when(!trash && room >= 530., |d| {
            d.child(self.tool(Pin, i, cx))
                .child(self.tool(Folder, i, cx))
        })
        .when(room >= 300., |d| {
            d.child(self.tool(List, i, cx))
                .child(self.tool(Grid, i, cx))
        })
    }
    fn sort_menu(&self, w: &Window, cx: &Context<Self>) -> Div {
        let tile = self.workspace.rect(w, Item::Files(self.active));
        let right = tile.map_or_else(
            || {
                self.side_width(w)
                    + (0..=self.active)
                        .map(|i| self.pane_width(w, i))
                        .sum::<f32>()
            },
            |r| r.x + r.w,
        );
        let shell = col()
            .absolute()
            .left(px((right - units(340.)).max(4.)))
            .top(px(tile.map_or(0., |r| r.y)
                + if self.combined(self.active, w) {
                    units(35.)
                } else {
                    units(64.)
                }))
            .w(dp(324.))
            .bg(effects::menu(palette().bar))
            .border_1()
            .border_color(rgb(palette().line))
            .rounded(dp(5.))
            .shadow_lg()
            .p_1()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)));
        let mut menu = col()
            .max_h(px(f32::from(content_bounds(w).size.height) - units(80.)))
            .id("sort-list")
            .track_scroll(&self.scrolls.sort)
            .overflow_y_scroll();
        for (idx, (sort, title)) in [
            (Sort::Name, "Name"),
            (Sort::Kind, "Type"),
            (Sort::Modified, "Modified"),
            (Sort::Size, "Size"),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.settings.sort == sort;
            menu = menu.child(
                button(("sort", idx))
                    .w_full()
                    .px_2()
                    .justify_start()
                    .child(title)
                    .child(div().flex_1())
                    .when(on, |d| {
                        d.child(icon(
                            if self.settings.reverse {
                                "arrow-down"
                            } else {
                                "arrow-up"
                            },
                            14.,
                            palette().text,
                        ))
                    })
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        s.settings.reverse = if on {
                            !s.settings.reverse
                        } else {
                            matches!(sort, Sort::Modified | Sort::Size)
                        };
                        s.settings.sort = sort;
                        s.dismiss(w, cx);
                        s.persist(cx);
                        s.reproject(cx)
                    })),
            );
        }
        menu = menu.child(
            row()
                .border_t_1()
                .border_color(rgb(palette().line))
                .mt_1()
                .px_2()
                .child(small("Columns"))
                .child(div().flex_1())
                .child(
                    button("reset-fields")
                        .w_auto()
                        .px_1()
                        .child(small("Reset"))
                        .on_activate(cx.listener(|s, _, _, cx| {
                            s.settings.columns = default_columns();
                            s.persist(cx)
                        })),
                ),
        );
        for (idx, c) in self.settings.columns.into_iter().enumerate() {
            let name = c.field == Field::Name;
            let mut line = row()
                .id(("column", idx))
                .h(dp(31.))
                .flex_shrink_0()
                .px_1()
                .gap_1()
                .hover(|d| d.bg(rgb(palette().hover)))
                .drag_over::<FieldDrag>(|d, _, _, _| d.bg(rgb(0x275269)))
                .on_drop(cx.listener(move |s, drag: &FieldDrag, _, cx| {
                    let cols = &mut s.settings.columns;
                    if drag.0 < idx {
                        cols[drag.0..=idx].rotate_left(1)
                    } else {
                        cols[idx..=drag.0].rotate_right(1)
                    }
                    s.persist(cx)
                }))
                .child(
                    row()
                        .id(("grip", idx))
                        .flex_1()
                        .h_full()
                        .gap_2()
                        .cursor(CursorStyle::OpenHand)
                        .child(icon("drag", 16., palette().soft))
                        .child(c.field.title())
                        .on_drag(FieldDrag(idx, c.field.title()), |drag, _, _, cx| {
                            cx.new(|_| drag.clone())
                        }),
                );
            if name {
                line = line.child(small("Auto").pr_3())
            } else {
                for (id, step) in [("minus", -12i16), ("plus", 12)] {
                    if step > 0 {
                        line = line.child(small(format!("{} px", c.width)).w(dp(48.)).text_center())
                    }
                    line = line.child(
                        button((id, idx))
                            .child(icon(id, 14., palette().soft))
                            .on_activate(cx.listener(move |s, _, _, cx| {
                                let field = &mut s.settings.columns[idx];
                                field.width =
                                    field.width.saturating_add_signed(step).clamp(48, 480);
                                field.show = true;
                                s.persist(cx)
                            })),
                    );
                }
                line = line.child(
                    button(("show-column", idx))
                        .child(icon(
                            if c.show { "eye" } else { "eye-off" },
                            15.,
                            if c.show {
                                palette().text
                            } else {
                                palette().soft
                            },
                        ))
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            s.settings.columns[idx].show = !c.show;
                            s.persist(cx)
                        })),
                );
            }
            menu = menu.child(line)
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .map(|d| effects::overlay(d, 0))
            .child(shell.child(self.viewport(Surface::Sort, Some(&self.scrolls.sort), menu, cx)))
    }
    fn name_hint(&self, t: &Tab, draft: &Entry, original: Option<&Entry>) -> Div {
        if draft.name.is_empty() {
            return div();
        }
        if let Some(error) = self.name_error(t, draft, original) {
            return small(error).text_color(rgb(0xff9585));
        }
        small(format!(
            "{}{}",
            if draft.name.starts_with('.') {
                "Hidden "
            } else {
                ""
            },
            draft.kind()
        ))
        .max_w(dp(145.))
    }
    fn name_editor(&self, view: WeakEntity<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .bg(rgb(palette().bg))
            .border_1()
            .border_color(rgb(self.accent()))
            .rounded(dp(3.))
            .on_mouse_down_out(move |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if matches!(s.dialog, Some(File | Folder | Rename)) {
                        s.dismiss(w, cx)
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.input).appearance(false))
    }
    fn item(
        &self,
        i: usize,
        j: usize,
        width: f32,
        entity: WeakEntity<Self>,
        w: &Window,
    ) -> AnyElement {
        let t = self.display_tab(i);
        let e = t.entry(j);
        let drafting = t.draft.is_some();
        let creating = drafting && t.ids[j] == t.data.len();
        let draft = self.creation.as_ref().filter(|_| creating);
        let note = draft.and_then(create::Draft::note);
        let invalid = draft.is_some_and(|d| d.error.is_some());
        let selected = t.selection.contains(&e.path);
        let hit = drag::Row::new(t, i, j);
        let pinned = t.pins.folder(e) && t.pins.contains(&e.path);
        let pin_boundary = self.settings.pin_mode != PinMode::IconOnly
            && pinned
            && j + 1 < t.ids.len()
            && !t.pins.contains(&t.entry(j + 1).path);
        let edit = if self.active == i {
            self.rename_indices.get(&e.path).copied()
        } else {
            None
        };
        if edit.is_some() && self.rename_items.len() == 1 {
            let draft = Entry::draft(&t.path, &self.query, e.dir);
            let hint = self.name_hint(t, &draft, Some(e));
            let mut editor = row().flex_1().h_full().px_2().gap_2().bg(self.tint());
            if t.grid {
                editor = editor
                    .flex_col()
                    .justify_center()
                    .child(self.file_icon(&draft, 48.))
                    .child(div().w_full().child(self.name_editor(entity)))
                    .child(hint)
            } else {
                editor = editor
                    .child(self.file_icon(&draft, 18.))
                    .child(self.name_editor(entity))
                    .child(hint)
            }
            return editor.into_any_element();
        }
        let filename = if let Some(index) = edit {
            batch_target(&e.path, e.dir, index, &self.query)
                .map(|dst| format!("{}   →   {}", e.name, label(&dst)))
                .unwrap_or_else(|err| err.to_string())
        } else {
            e.name.clone()
        };
        let executable = e.regular && e.mode & 0o111 != 0;
        let opening = t.opening.as_ref().and_then(|(path, started)| {
            if path != &e.path {
                return None;
            }
            let elapsed = started.elapsed().as_secs_f32();
            if elapsed >= 0.30 {
                return None;
            }
            w.request_animation_frame();
            Some(elapsed)
        });
        let editor = if creating {
            let view = entity.clone();
            let font_size = dp(self.file_font_size(i));
            let height = font_size * 1.5;
            let input = Styled::h(
                Input::new(&self.input)
                    .appearance(false)
                    .p_0()
                    .text_size(font_size),
                height,
            );
            let mut slot = div().w_full().min_w_0();
            if t.grid {
                let text = if self.query.is_empty() {
                    if e.dir { "New folder" } else { "New file" }
                } else {
                    &self.query
                };
                let run = w.text_style().to_run(text.len());
                let measured = w.text_system().shape_line(
                    text.replace('\n', " ").into(),
                    font_size,
                    &[run],
                    None,
                );
                slot = slot.w(measured.width + dp(32.)).px(dp(10.)).max_w_full();
            }
            let field = row()
                .min_w_0()
                .h(height)
                .overflow_hidden()
                .when(!t.grid, |d| d.flex_1())
                .when(t.grid, |d| d.w_full().justify_center())
                .on_mouse_down_out(move |_, w, cx| {
                    let _ = view.update(cx, |s, cx| {
                        if s.creation.is_some() {
                            s.dismiss(w, cx)
                        }
                    });
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(slot.child(input));
            Some(field)
        } else {
            None
        };
        let filename = detail::single_line(filename);
        let git = t.git.as_ref().and_then(|g| g.files.get(&e.path)).copied();
        let scale = t.scale();
        let mut cell = div()
            .when(git.is_some_and(|state| state.ignored) && !selected, |d| {
                d.opacity(0.46)
            })
            .text_size(dp(self.file_font_size(i)))
            .min_w_0()
            .flex_1()
            .h_full()
            .rounded(dp(3.))
            .when(t.grid, |d| d.border_1().border_color(transparent_black()))
            .when(!t.grid, |d| {
                d.border_b_1()
                    .border_color(effects::row_line(i == PREVIEW, pin_boundary))
            })
            .when(!selected && executable, |d| {
                d.bg(rgba((self.accent() << 8) | 0x1c))
            })
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))))
            .when(selected, |d| {
                d.when(t.cursor == Some(j), |d| d.text_color(rgb(0xffffff)))
                    .bg(if t.cursor == Some(j) {
                        rgb(self.accent()).into()
                    } else {
                        self.tint()
                    })
                    .border_color(rgba((self.accent() << 8) | 0xb0))
            });
        if creating {
            cell = cell.bg(self.tint()).border_color(rgb(if invalid {
                0xff9585
            } else {
                self.accent()
            }));
        }
        if let Some(elapsed) = opening {
            let solid_selection = selected && t.cursor == Some(j);
            cell =
                cell.relative()
                    .child(launch_wave(elapsed / 0.30, self.accent(), solid_selection));
        }
        let scrub_view = entity.clone();
        let hover = entity.clone();
        let hover_path = e.path.clone();
        let middle = entity.clone();
        let target = entity.clone();
        let dest = if e.dir { Some(e.path.clone()) } else { None };
        let source = entity.clone();
        let click = entity.clone();
        let right = entity.clone();
        // Reuse the cell's hitbox for selection, menu and activation.
        let interactive = move |d: Stateful<Div>| {
            d.on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                cx.stop_propagation();
                let _ = entity.update(cx, |s, cx| {
                    hit.press(s, false, ev, w, cx);
                });
            })
            .on_mouse_up(MouseButton::Left, move |ev, w, cx| {
                let _ = click.update(cx, |s, cx| hit.release(s, ev, w, cx));
            })
            .on_mouse_down(MouseButton::Right, move |ev, w, cx| {
                cx.stop_propagation();
                let _ = right.update(cx, |s, cx| {
                    if !s.view_tab_mut(i).is_some_and(|t| hit.valid(t)) {
                        return;
                    }
                    if i == PREVIEW {
                        if let Some(t) = &s.folder_preview
                            && j < t.ids.len()
                            && t.entry(j).dir
                        {
                            s.context(ev.position, Some(t.entry(j).path.clone()), w, cx);
                        }
                        return;
                    }
                    s.active = i;
                    if !s.tab().selection.contains(&s.tab().entry(j).path) {
                        s.tab_mut().pick(j, false, false)
                    }
                    s.context(ev.position, None, w, cx)
                });
            })
        };
        if !drafting && self.settings.archives_as_folders && archives::folder_format(e) {
            let path = e.path.clone();
            cell = cell.on_mouse_down(MouseButton::Middle, move |_, w, cx| {
                cx.stop_propagation();
                let _ = middle.update(cx, |s, cx| {
                    if i != PREVIEW {
                        s.active = i;
                    }
                    s.archive_start(Cmd::OpenTab, vec![path.clone()], w, cx);
                });
            });
        } else if let Some(path) = dest.filter(|_| !drafting) {
            let open = path.clone();
            let tint = self.tint();
            cell = cell
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = middle.update(cx, |s, cx| {
                        if i != PREVIEW {
                            s.active = i;
                        }
                        s.new_tab(open.clone(), cx)
                    });
                })
                .map(|d| drag::target(d, target, Destination::Folder(path), tint));
        }
        let mount = if e.dir {
            self.mounts.get(&e.path)
        } else {
            None
        };
        let active_scrub = self.scrub.path.as_ref() == Some(&e.path) && self.scrub.frame.is_some();
        let is_model = model::supported(&e.ext) && !self.settings.no_previews;
        let thumb = if is_model
            && self.lit_thumb.matches(&e.path, e.stamp)
            && self.lit_thumb.frame.is_some()
        {
            self.lit_thumb.frame.clone()
        } else if active_scrub {
            self.scrub.frame.clone()
        } else if !self.settings.no_previews {
            self.thumbs.tile(e, self.archives.member(&e.path))
        } else {
            None
        };
        let tick = self.probes.tick(&e.path);
        let permission = tick.map(|_| true).or_else(|| self.probes.toggle(e));
        let hover_entry = prefetch::hover(hover.clone(), hover_path, Some((i, j)));
        let mod_loader = !drafting
            && runner::overrides::supported(e)
            && self.archives.member(&e.path).is_none()
            && t.path != recycle::place();
        let execute = permission
            .or_else(|| mod_loader.then_some(false))
            .filter(|_| !drafting)
            .filter(|&enabled| {
                enabled
                    || self.warm.over_entry(w, i, j, &e.path)
                    || (t.cursor == Some(j)
                        && self.dialog.is_none()
                        && if i == PREVIEW {
                            self.preview_focus.is_focused(w)
                        } else {
                            self.active == i && self.focus.is_focused(w)
                        })
            })
            .map(|_| {
                let view = source.clone();
                let path = e.path.clone();
                let stamp = e.stamp;
                let theme = palette();
                if let Some(alpha) = tick {
                    let ink = if selected {
                        0xffffff
                    } else if theme.light {
                        0x116546
                    } else {
                        0x78dabb
                    };
                    return row()
                        .id("exec-ok")
                        .justify_center()
                        .size(dp(19.))
                        .opacity(alpha)
                        .child(icon("check", 16., ink));
                }
                let ink = theme.text;
                let compact = if t.grid {
                    width / units(1.) / (self.columns(w, i) as f32) < 140.
                } else {
                    width / units(1.) < 235.
                };
                let height = if t.grid {
                    if compact { 18. } else { 22. }
                } else {
                    (self.row_height(i) / units(1.) - 4.).min(22.)
                };
                if mod_loader {
                    return button("wine-dll-override")
                        .h(dp(height))
                        .w(dp(if compact { 78. } else { 127. }))
                        .max_w_full()
                        .gap_1()
                        .bg(rgb(theme.line))
                        .text_size(text_dp(if compact { 11. } else { 12. }))
                        .line_height(text_dp(14.))
                        .text_color(rgb(ink))
                        .hover(|d| d.bg(rgb(theme.hover)))
                        .child(if compact {
                            "Override…"
                        } else {
                            "Wine DLL override…"
                        })
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new(
                                "Set or remove the override for a game",
                            )
                            .build(w, cx)
                        })
                        .on_activate(move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| s.mod_options(path.clone(), w, cx));
                            cx.stop_propagation();
                        });
                }
                button("execute-permission")
                    .h(dp(height))
                    .w(dp(if compact { 82. } else { 116. }))
                    .max_w_full()
                    .gap_1()
                    .bg(rgb(theme.line))
                    .text_size(text_dp(if compact { 11. } else { 12. }))
                    .line_height(text_dp(14.))
                    .text_color(rgb(ink))
                    .hover(|d| {
                        d.bg(rgb(if selected { theme.bg } else { self.accent() }))
                            .text_color(rgb(if selected { ink } else { 0xffffff }))
                    })
                    .child(if compact {
                        "Allow exec"
                    } else {
                        "Make executable"
                    })
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Make executable for your user")
                            .build(w, cx)
                    })
                    .on_activate(move |_, _, cx| {
                        let _ = view.update(cx, |s, cx| s.change_execute(path.clone(), stamp, cx));
                        cx.stop_propagation()
                    })
            });
        let icon_size = scale
            * if !t.grid {
                18.
            } else if self.settings.large {
                86.
            } else {
                64.
            };
        let thumb = if creating { None } else { thumb };
        let visual = |factor: f32| match &thumb {
            Some(image) => img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .when(t.grid, |d| d.rounded_md())
                .into_any_element(),
            None => self.scaled_file_icon(e, icon_size, factor, selected),
        };
        let show_icon = |slot: Div| {
            let slot = slot.child(visual(1.));
            let Some(elapsed) = opening.filter(|&time| time < 0.24) else {
                return slot;
            };
            let progress = elapsed / 0.24;
            // The duplicate paints above neighbouring rows without resizing
            // the original or changing the file's hit target.
            let growth = if t.grid { 0.32 } else { 0.72 } * (1. - (1. - progress).powi(3));
            let ghost = row()
                .absolute()
                .justify_center()
                .left(relative(-growth / 2.))
                .top(relative(-growth / 2.))
                .size(relative(1. + growth))
                .opacity(0.82 * (1. - progress).powi(2))
                .child(visual(1. + growth));
            slot.relative().child(deferred(ghost))
        };
        let draggable = |d: Div, id: &'static str| {
            d.map(|d| {
                if drafting {
                    d.into_any_element()
                } else {
                    drag::source(d.id((id, j)), source.clone(), hit).into_any_element()
                }
            })
        };
        let content = if t.grid {
            let filename = editor.unwrap_or_else(|| {
                div()
                    .truncate()
                    .when(executable, |d| {
                        d.when(self.fonts().interface.is_empty(), |d| {
                            d.font_family(executable_font(w))
                        })
                        .font_weight(FontWeight::BOLD)
                    })
                    .child(filename)
            });
            cell.flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .p_2()
                .child(
                    row()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .justify_center()
                        .map(show_icon)
                        .relative()
                        .child(draggable(
                            div()
                                .absolute()
                                .h_full()
                                .w(dp(icon_size + 24.))
                                .max_w_full(),
                            "drag-thumbnail",
                        )),
                )
                .child(draggable(
                    filename
                        .max_w_full()
                        .px_2()
                        .text_center()
                        .when(creating, |d| d.w_full()),
                    "drag-label",
                ))
                .map(|d| {
                    // Reuse the metadata line so small tiles never cover the model or filename.
                    let meta = small(match mount {
                        _ if creating => note.clone().unwrap_or_else(|| e.kind()),
                        Some(v) => v.available().unwrap_or_else(|| v.kind().into()),
                        None if e.dir => "Folder".into(),
                        None => e.bytes(),
                    })
                    .max_w_full()
                    .when(invalid, |d| d.text_color(rgb(0xff9585)))
                    .when(selected && t.cursor == Some(j), |d| {
                        d.text_color(rgb(0xffffff))
                    });
                    if permission.is_none() {
                        return d.child(meta);
                    }
                    let footer = row()
                        .w_full()
                        .justify_center()
                        .flex_shrink_0()
                        .h(dp(if scale < 0.9 { 18. } else { 22. }));
                    d.child(match execute {
                        Some(action) => footer.child(action),
                        None => footer.child(meta),
                    })
                })
                .when_some(mount, |d, v| {
                    d.when_some(v.fraction(), |d, f| {
                        d.relative().child(
                            div()
                                .absolute()
                                .bottom(dp(3.))
                                .left(dp(14.))
                                .right(dp(14.))
                                .child(meter(f, v.color(), 3.)),
                        )
                    })
                })
        } else {
            let mut layout = self.settings.layout(width / units(1.));
            // Keep feedback out of the editable name, even in narrow splits.
            let note_column = note.as_ref().and_then(|_| {
                layout
                    .iter()
                    .position(|c| c.show && c.field == Field::Modified)
            });
            if note.is_some() && note_column.is_none() {
                for c in &mut layout {
                    c.show = c.field == Field::Name;
                }
            }
            let filename = if let Some(input) = editor {
                input.min_w_0().into_any_element()
            } else {
                detail::Name {
                    text: filename.into(),
                    bold: executable,
                    fallback: executable && self.fonts().interface.is_empty(),
                }
                .into_any_element()
            };
            let mut line = cell.flex().items_center().px(dp(10.));
            let mut name = Some(
                row()
                    .flex_1()
                    .gap_3()
                    .pr_3()
                    .child(draggable(
                        row()
                            .h_full()
                            .max_w_full()
                            .gap_3()
                            .pr_2()
                            .when(creating, |d| d.flex_1())
                            .child(
                                row()
                                    .justify_center()
                                    .size(dp(20. * scale))
                                    .flex_shrink_0()
                                    .map(show_icon),
                            )
                            .child(filename),
                        "drag-name",
                    ))
                    .when(execute.is_some(), |d| d.child(div().flex_1()))
                    .children(execute)
                    .when(pinned, |d| {
                        d.child(icon(
                            "pin",
                            13.,
                            if selected && t.cursor == Some(j) {
                                0xffffff
                            } else {
                                palette().soft
                            },
                        ))
                    })
                    .when_some(mount, |d, v| {
                        let room = width
                            - layout
                                .iter()
                                .filter(|c| c.show && c.field != Field::Name)
                                .map(|c| units(c.width as f32))
                                .sum::<f32>();
                        mount_usage(d, v, room, scale, selected)
                    }),
            );
            let mut fields = detail::Fields::default();
            for c in layout.into_iter().filter(|c| c.show) {
                let text = match c.field {
                    Field::Name => {
                        line = fields.append_to(line);
                        if let Some(n) = name.take() {
                            line = line.child(n)
                        }
                        continue;
                    }
                    Field::Permissions if creating => String::new(),
                    Field::Kind if creating => e.kind(),
                    Field::Kind => mount.map_or_else(|| self.probes.kind(e), |v| v.kind().into()),
                    Field::Size => mount
                        .filter(|v| v.total > 0 && v.free.is_some())
                        .map_or_else(|| e.bytes(), |v| bytes(v.total)),
                    Field::Modified => note.clone().unwrap_or_else(|| e.date()),
                    Field::Extension => e.ext.clone(),
                    Field::Permissions => format!("{:04o}", e.mode & 0o7777),
                    Field::Git => git.map_or("", |g| g.label()).to_string(),
                };
                let color = if selected && t.cursor == Some(j) {
                    0xffffff
                } else if invalid && c.field == Field::Modified {
                    0xff9585
                } else {
                    palette().soft
                };
                fields.push(c, text, color);
            }
            let line = fields.append_to(line);
            line.when_some(note.filter(|_| note_column.is_none()), |d, n| {
                d.child(
                    small(n)
                        .max_w(relative(0.48))
                        .when(invalid, |d| d.text_color(rgb(0xff9585))),
                )
            })
        };
        // Draft indices belong to the projected directory, never the live tab.
        if drafting {
            return content.into_any_element();
        }
        interactive(
            content
                .when(pinned && t.grid, |d| {
                    d.relative()
                        .child(div().absolute().top_1().right_1().child(icon(
                            "pin",
                            14.,
                            palette().soft,
                        )))
                })
                .when_some(git.filter(|g| !g.ignored), |d, g| {
                    d.relative().child(
                        row()
                            .absolute()
                            .left(px(2.))
                            .top(dp(3.))
                            .gap(px(1.))
                            .when(g.staged, |d| {
                                d.child(div().w(dp(3.)).h(dp(12.)).bg(rgb(0x72d795)))
                            })
                            .when(g.modified || g.new || g.conflict, |d| {
                                d.child(div().w(dp(3.)).h(dp(12.)).bg(rgb(g.color())))
                            }),
                    )
                })
                .id((
                    match i {
                        0 => "left-entry",
                        PREVIEW => "preview-entry",
                        _ => "right-entry",
                    },
                    j,
                ))
                .when(is_model, |d| {
                    let Some(map) = self.thumbs.normals(e) else {
                        return d;
                    };
                    let bounds =
                        std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
                    let measure = bounds.clone();
                    let path = e.path.clone();
                    let stamp = e.stamp;
                    let view = scrub_view.clone();
                    d.relative()
                        .child(
                            canvas(move |area, _, _| measure.set(area), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                        .on_mouse_move(move |ev, _, cx| {
                            if ev.pressed_button.is_none() {
                                let light = model::direction(ev.position, bounds.get());
                                let _ = view.update(cx, |s, cx| {
                                    s.lit_thumb.hover(&path, stamp, map.clone(), light, cx)
                                });
                            }
                        })
                })
                .when(thumbs::video(&e.ext) && !self.settings.no_previews, |d| {
                    let bounds =
                        std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
                    let b = bounds.clone();
                    let path = e.path.clone();
                    d.relative()
                        .child(
                            canvas(move |area, _, _| b.set(area), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                        .when(active_scrub, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .w(relative(self.scrub.pos))
                                    .h(px(2.))
                                    .bg(rgb(0x25bdea)),
                            )
                            .when(t.grid, |d| {
                                d.child(
                                    small(format!(
                                        "{}:{:02}",
                                        self.scrub.seconds as usize / 60,
                                        self.scrub.seconds as usize % 60
                                    ))
                                    .absolute()
                                    .top_1()
                                    .right_1()
                                    .bg(rgba(0x111314cc))
                                    .text_color(rgb(palette().text))
                                    .px_1(),
                                )
                            })
                        })
                        .on_mouse_move(move |ev, _, cx| {
                            let area = bounds.get();
                            if ev.pressed_button.is_none() && area.size.width > px(0.) {
                                let pos = (f32::from(ev.position.x - area.origin.x)
                                    / f32::from(area.size.width))
                                .clamp(0., 1.);
                                let _ =
                                    scrub_view.update(cx, |s, cx| s.scrub.hover(&path, pos, cx));
                            }
                        })
                })
                .when_some(mount, |d, v| {
                    let mut tip = format!("{}  {}  {}", v.kind(), v.fs, v.capacity());
                    if let Some(g) = git {
                        tip.push_str(&format!("\n{}", g.label()));
                    }
                    d.tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                    })
                })
                .when_some(git.filter(|_| mount.is_none()), |d, g| {
                    d.tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(g.label()).build(w, cx)
                    })
                })
                .on_hover(move |inside, w, cx| {
                    hover_entry(inside, w, cx);
                    if permission == Some(false) {
                        let _ = hover.update(cx, |_, cx| cx.notify());
                    }
                }),
        )
        .into_any_element()
    }
    fn folder_grip(
        &self,
        i: usize,
        vertical: bool,
        start: f32,
        extent: f32,
        w: &Window,
        owner: &Entity<Self>,
    ) -> Stateful<Div> {
        div()
            .absolute()
            .occlude()
            .when(vertical, |d| {
                d.top_0()
                    .left(px(start - 4.))
                    .w(dp(9.))
                    .h_full()
                    .cursor(CursorStyle::ResizeLeftRight)
            })
            .when(!vertical, |d| {
                d.left_0()
                    .top(px(start - 4.))
                    .h(dp(9.))
                    .w_full()
                    .cursor(CursorStyle::ResizeUpDown)
            })
            .id(("folder-split", i))
            .hover(|d| d.bg(rgba(0x93999d30)))
            .on_mouse_down(
                MouseButton::Left,
                w.listener_for(owner, move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    if e.click_count == 1 {
                        s.folder_drag = Some(FolderDrag {
                            window: w.window_handle().window_id(),
                            pane: i,
                            vertical,
                            origin: e.position,
                            start,
                            extent,
                        });
                    } else if let Some(tab) = s.view_tab_mut(i) {
                        if vertical {
                            tab.folder_share = DEFAULT_FOLDER_SHARE;
                        } else {
                            tab.folder_height = 0.5;
                        }
                        s.folder_drag = None;
                    }
                    cx.notify();
                }),
            )
    }
    fn file_area(&self, mut d: Div, i: usize, w: &Window, owner: &Entity<Self>) -> Div {
        let t = self.display_tab(i);
        let n = t.ids.len();
        let width = self.pane_width(w, i);
        let cols = self.columns(w, i);
        let (sections, layout, available) = self.sections(i, w);
        let parallel = layout == FolderLayout::Vertical;
        let stacked = layout == FolderLayout::Horizontal;
        if matches!(t.access, admin::Access::Locked | admin::Access::Requesting) {
            let waiting = t.access == admin::Access::Requesting;
            let local = admin::local(&t.path, &self.mounts);
            let path = t.path.display().to_string();
            let message = t
                .error
                .clone()
                .unwrap_or_else(|| "Waiting for authorization…".into());
            let actions = row()
                .gap_2()
                .justify_center()
                .child(
                    button(("retry-read", i))
                        .w_auto()
                        .px_3()
                        .child("Retry")
                        .on_activate(w.listener_for(owner, move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.load_target((i != PREVIEW).then_some(i), true, cx);
                        })),
                )
                .when(local, |d| {
                    d.child(
                        button(("unlock-folder", i))
                            .w_auto()
                            .px_3()
                            .gap_1()
                            .bg(rgb(self.accent()))
                            .text_color(rgb(0xffffff))
                            .hover(|d| d.opacity(0.85))
                            .child(icon("shield-lock", 15., 0xffffff))
                            .child("Authorize")
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new(
                                    "List this folder as administrator",
                                )
                                .build(w, cx)
                            })
                            .on_activate(w.listener_for(owner, move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.request_access(i, cx);
                            })),
                    )
                });
            return d.child(
                col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .child(icon("shield-lock", 26., palette().soft))
                    .child(
                        div()
                            .max_w(relative(0.94))
                            .truncate()
                            .child(path.clone())
                            .id(("locked-path", i))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(path.clone()).build(w, cx)
                            }),
                    )
                    .child(
                        div()
                            .max_w(dp(396.))
                            .text_center()
                            .text_size(text_dp(12.))
                            .text_color(rgb(palette().soft))
                            .child(message),
                    )
                    .when(!waiting, |d| d.child(actions)),
            );
        }
        if n == 0 && (layout == FolderLayout::None || t.loading || t.error.is_some()) {
            let msg = t.error.clone().unwrap_or_else(|| {
                if t.loading {
                    "Loading…"
                } else if !t.filter.is_empty() {
                    "No matching files"
                } else if t.path == recycle::place() {
                    "Trash is empty"
                } else {
                    "This folder is empty"
                }
                .into()
            });
            d = d.child(
                col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap_3()
                    .child(icon("folder-open", 42., palette().soft))
                    .child(small(msg)),
            )
        } else {
            let height = self.row_height(i);
            let left_width = (width * t.folder_share)
                .round()
                .clamp(180., width.max(360.) - 180.);
            let top_height = (available * t.folder_height)
                .round()
                .clamp(48., (available - 48.).max(48.));
            let mut folders = col()
                .when(parallel, |d| d.w(px(left_width)).h_full())
                .when(stacked, |d| d.h(px(top_height)).flex_shrink_0());
            let mut files = col().flex_1();
            for section in sections {
                let entity = owner.downgrade();
                let start = section.start;
                let end = section.end;
                let handle = section.handle;
                let count = end - start;
                let documents = section.key == "documents";
                let right = parallel && documents;
                let width = if !parallel {
                    width
                } else if right {
                    width - left_width - 1.
                } else {
                    left_width
                };
                let list = uniform_list(
                    (section.key, i),
                    count.div_ceil(cols),
                    move |range, w, cx| {
                        range
                            .map(|r| {
                                let first = start + r * cols;
                                let layout = LineLayout {
                                    i,
                                    first,
                                    end: end.min(first + cols),
                                    width,
                                    height,
                                    cols,
                                };
                                let row =
                                    w.use_keyed_state(("file-row", first), cx, |_, _| FileLine {
                                        view: entity.clone(),
                                        layout,
                                    });
                                if row.read(cx).layout != layout {
                                    row.update(cx, |s, cx| {
                                        s.layout = layout;
                                        cx.notify()
                                    });
                                }
                                row.cached(
                                    StyleRefinement::default().w(px(width - 1.)).h(px(height)),
                                )
                            })
                            .collect()
                    },
                )
                .track_scroll(handle)
                .size_full();
                let region = div().relative().min_h_0().overflow_hidden().on_mouse_down(
                    MouseButton::Left,
                    w.listener_for(owner, move |s, ev, w, cx| {
                        s.arm_marquee(i, ev, w);
                        if i != PREVIEW {
                            s.active = i;
                            s.focus.focus(w, cx);
                        } else {
                            s.preview_focus.focus(w, cx);
                        }
                        if !ev.modifiers.control && !ev.modifiers.shift {
                            if let Some(t) = s.view_tab_mut(i) {
                                t.selection.clear();
                                t.cursor = None;
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
                // Long pin lists scroll independently without crowding out regular rows.
                let region = if section.key == "pins" {
                    region
                        .flex_shrink_0()
                        .h(px(height * count.div_ceil(cols) as f32))
                        .max_h(relative(0.5))
                } else {
                    region.flex_1()
                };
                let region = region.when(count > 0, |region| {
                    region
                        .child(self.bound_list_view(
                            if self.dialog == Some(Filter) && self.active == i {
                                Surface::Search(i)
                            } else {
                                Surface::Files(i, section.key)
                            },
                            handle,
                            list,
                            owner.downgrade(),
                        ))
                        .child(motion::bar(
                            handle,
                            Scrollbar::vertical(handle)
                                .id(SharedString::from(format!("scroll-{i}-{}", section.key))),
                        ))
                        .when(section.key == "pins", |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .w_full()
                                    .h(px(1.))
                                    .bg(rgb(palette().line)),
                            )
                        })
                });
                let region = region.children(
                    self.marquee
                        .as_ref()
                        .and_then(|m| m.overlay(i, section.key, self.accent(), w)),
                );
                if documents {
                    files = files.child(region);
                } else if parallel || stacked {
                    folders = folders.child(region);
                } else {
                    d = d.child(region);
                }
            }
            if parallel {
                let grip = self.folder_grip(i, true, left_width, width, w, owner);
                d = d.child(
                    row()
                        .relative()
                        .items_stretch()
                        .flex_1()
                        .min_h_0()
                        .child(folders)
                        .child(div().w(px(1.)).flex_shrink_0().bg(rgb(palette().line)))
                        .child(files)
                        .child(grip),
                );
            } else if stacked {
                d = d.child(
                    col()
                        .relative()
                        .flex_1()
                        .child(folders)
                        .child(div().h(px(1.)).flex_shrink_0().bg(rgb(palette().line)))
                        .child(files)
                        .child(self.folder_grip(i, false, top_height, available, w, owner)),
                );
            }
        }
        if let Some(start) = t.refreshed {
            let progress = start.elapsed().as_secs_f32() / 0.17;
            if progress < 1. {
                w.request_animation_frame();
                let wash = if palette().light {
                    0x00000000
                } else {
                    0xffffff00
                };
                let alpha = (18. * (1. - progress).powi(2)) as u32;
                d = d
                    .relative()
                    .child(div().absolute().inset_0().bg(rgba(wash | alpha)));
            }
        }
        d
    }
    fn pane(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let t = self.view_tab(i);
        let width = self.pane_width(w, i);
        let mut d = col()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .overflow_hidden()
            .when(i == 1, |d| d.border_l_1().border_color(rgb(palette().line)))
            .map(|d| {
                drag::target(
                    d,
                    cx.weak_entity(),
                    Destination::Pane(i, t.path.clone()),
                    self.tint(),
                )
            })
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.run(Back, w, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.run(Forward, w, cx)
                }),
            )
            .when(!self.workspace.custom(), |d| d.child(self.tabs(i, w, cx)))
            .when(!self.combined(i, w), |d| d.child(self.toolbar(i, w, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.focus.focus(w, cx);
                    s.tab_mut().selection.clear();
                    cx.notify()
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                    s.active = i;
                    s.tab_mut().selection.clear();
                    s.context(ev.position, None, w, cx)
                }),
            );
        if self.active == i && self.rename_items.len() > 1 {
            d = d.child(
                row()
                    .h(dp(34.))
                    .flex_shrink_0()
                    .px_2()
                    .gap_2()
                    .bg(self.tint())
                    .child(icon("pencil", 17., palette().soft))
                    .child(self.name_editor(cx.weak_entity()))
                    .when(width > 440., |d| d.child(small("{n} number   {name} stem"))),
            );
        }
        if let Some(list) = self.file_regions.get(i) {
            d.child(
                list.clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
        } else {
            self.file_area(d, i, w, &cx.entity())
        }
    }
}

// Retain the file pane independently. A scrollbar change is local to
// this part of the window, and a hover in the UI around the files needn't
// pay to build the list again. Browser notifications still invalidate it.
pub(super) struct FileRegion {
    owner: WeakEntity<Browser>,
    pane: usize,
}
impl Render for FileRegion {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut area = col().size_full().overflow_hidden();
        if effects::translucent() {
            area = area.bg(Layer::Files.paint(palette().bg));
        }
        let Some(owner) = self.owner.upgrade() else {
            return area;
        };
        if self.pane >= owner.read(cx).panes.len() {
            return area;
        }
        owner.read(cx).file_area(area, self.pane, w, &owner)
    }
}
#[derive(PartialEq, Clone, Copy)]
struct LineLayout {
    i: usize,
    first: usize,
    end: usize,
    width: f32,
    height: f32,
    cols: usize,
}
struct FileLine {
    view: WeakEntity<Browser>,
    layout: LineLayout,
}
impl Render for FileLine {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let LineLayout {
            i,
            first,
            end,
            width,
            height,
            cols,
        } = self.layout;
        if *TRACE_ROWS.get_or_init(|| std::env::var_os("NEWFM_TRACE_FRAMES").is_some()) {
            trace_line(format!("NewFM rows {first} 1\n"));
        }
        let mut cells = row()
            .w(px(width - 1.))
            .h(px(height))
            .px(dp(4.))
            .when(cols > 1, |d| d.gap_1().py_1());
        let Some(view) = self.view.upgrade() else {
            return cells;
        };
        let s = view.read(cx);
        if (i == PREVIEW && s.folder_preview.is_none()) || (i != PREVIEW && i >= s.panes.len()) {
            return cells;
        }
        let end = end.min(s.display_tab(i).ids.len());
        for j in first..first + cols {
            cells = cells.child(if j < end {
                s.item(i, j, width, self.view.clone(), w)
            } else {
                div().flex_1().into_any_element()
            });
        }
        cells
    }
}
impl Tab {
    // A Space preview is stable as the pointer moves, but never a file-operation target.
    pub fn previewed(&self, peek: &Option<(usize, PathBuf)>) -> Option<&Entry> {
        self.inspected().or_else(|| {
            let (j, path) = peek.as_ref()?;
            let e = &self.data[*self.ids.get(*j)?];
            (&e.path == path).then_some(e)
        })
    }
    pub fn inspected(&self) -> Option<&Entry> {
        let t = self;
        t.cursor
            .filter(|&j| j < t.ids.len() && t.selection.contains(&t.entry(j).path))
            .map(|j| t.entry(j))
            .or_else(|| {
                t.selection
                    .iter()
                    .next()
                    .and_then(|path| t.data.iter().find(|e| &e.path == path))
            })
    }
}
static TRACE_ROWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
// `eprintln!` makes a write for every part of a line, which would show up in
// the measurements these lines are for.
fn trace_line(line: String) {
    use std::io::Write as _;
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}
impl Render for Browser {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if *TRACE_ROWS.get_or_init(|| std::env::var_os("NEWFM_TRACE_FRAMES").is_some()) {
            eprintln!("NewFM main");
        }
        click::configure(self.settings.click_on_down);
        w.set_background_appearance(self.settings.effects.window());
        if self.editor.is_some()
            && self
                .workspace
                .input_window
                .is_none_or(|id| id == w.window_handle().window_id())
        {
            let root = self
                .edit_surface(w, cx)
                .relative()
                .when(self.choosing_save_path(w), |d| {
                    d.children(self.action_sheet(w, cx))
                });
            return self.with_prompts(chrome::decorate(self.settings_gear(root, w, cx), w, cx), cx);
        }
        self.layout_sync(w, cx);
        self.file_regions.truncate(self.panes.len());
        while self.file_regions.len() < self.panes.len() {
            let owner = cx.weak_entity();
            let pane = self.file_regions.len();
            self.file_regions
                .push(cx.new(|_| FileRegion { owner, pane }));
        }
        let tiled = self.tiled(w);
        let divs = if tiled { self.arrange(w) } else { vec![] };
        if (tiled && !self.full) || self.tools.has_sheet() {
            self.live_tools(w, cx)
        }
        if self.workspace.input_window == Some(w.window_handle().window_id()) {
            if self.font_scroll && self.dialog.is_some_and(|a| a.is_font() || a == SyntaxTheme) {
                let syntax = self.dialog == Some(SyntaxTheme);
                let h = self.menu_scroll.0.borrow().base_handle.clone();
                let at = w.mouse_position();
                if h.bounds().contains(&at) {
                    let j = (f32::from(at.y - h.bounds().origin.y - h.offset().y)
                        / units(if syntax { 36. } else { 39. }))
                        as usize;
                    if j != self.highlight
                        && j < if syntax {
                            self.syntax_options().len()
                        } else {
                            self.font_options.len()
                        }
                    {
                        self.highlight = j;
                        self.preview_highlight(cx);
                    }
                }
            }
            if let Some(d) = &mut self.creation {
                if std::mem::take(&mut d.reveal)
                    && let Some(row) = d.row
                {
                    let pane = d.pane;
                    self.reveal_in(pane, row, w);
                }
            } else if !self.tab().loading
                && let Some(path) = self.tab_mut().created.take()
                && let Some(j) = self
                    .tab()
                    .ids
                    .iter()
                    .position(|&id| self.tab().data[id].path == path)
            {
                self.tab_mut().pick(j, false, false);
                self.reveal(j, w);
            }
        }
        let selected = self.tab().inspected().map(|e| (e.path.clone(), e.stamp));
        // Reconcile before measuring panes, including when switching tabs or
        // splits. A refresh or deselection in the same folder is not navigation.
        if !self.workspace.custom()
            && self.pinned.is_none()
            && self
                .inspector_dir
                .as_ref()
                .is_some_and(|dir| dir != &self.tab().path)
        {
            if selected.is_some() {
                self.inspector_dir = Some(self.tab().path.clone());
            } else {
                self.close_preview(w, cx);
            }
        }
        if self.peek.is_some()
            && (self.inspector_dir.is_none()
                || self.source_tab().inspected().is_some()
                || self.source_tab().previewed(&self.peek).is_none())
        {
            self.peek = None;
        }
        if selected != self.warm.selected {
            self.warm.selected = selected;
            if let Some(j) = self.tab().cursor {
                self.anticipate(self.active, j, cx)
            }
        }
        let mut root = row()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(effects::root_color(palette().bg))
            .text_color(rgb(palette().text))
            .font(self.fonts().ui_font())
            .text_size(text_dp(12.5))
            .track_focus(&self.focus)
            .capture_any_mouse_down(cx.listener(|s, _, _, cx| {
                s.motion.stop();
                s.file_press = None;
                s.marquee = None;
                if s.text.selection.take().is_some() {
                    cx.notify()
                }
            }))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    s.move_marquee(e.position, w, cx);
                } else if s.marquee.take().is_some() {
                    cx.notify();
                }
                if let Some(drag) = s.folder_drag
                    && drag.window == w.window_handle().window_id()
                {
                    if e.pressed_button != Some(MouseButton::Left) {
                        s.folder_drag = None;
                    } else if let Some(tab) = s.view_tab_mut(drag.pane) {
                        let delta = e.position - drag.origin;
                        let (share, change, min) = if drag.vertical {
                            (&mut tab.folder_share, delta.x, 180.)
                        } else {
                            (&mut tab.folder_height, delta.y, 48.)
                        };
                        *share = (drag.start + f32::from(change)).clamp(min, drag.extent - min)
                            / drag.extent;
                        cx.notify();
                    }
                }
                if s.resizing_preview {
                    s.resizing_preview = e.pressed_button == Some(MouseButton::Left);
                    if s.resizing_preview {
                        s.inspector_width =
                            Some(f32::from(content_bounds(w).right() - e.position.x));
                        cx.notify()
                    }
                }
                if s.resizing {
                    if e.pressed_button != Some(MouseButton::Left) {
                        s.resizing = false;
                        return;
                    }
                    s.split = ((f32::from(e.position.x - content_bounds(w).origin.x)
                        - s.side_width(w))
                        / s.available_width(w))
                    .clamp(0.12, 0.88);
                    cx.notify()
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    s.file_press = None;
                    if s.marquee.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    s.resizing = false;
                    s.file_press = None;
                    s.marquee = None;
                    s.folder_drag = None;
                    s.resizing_preview = false;
                    cx.notify()
                }),
            );
        if (!self.full || tiled) && self.side_width(w) > 0. {
            root = root.child(self.places_dock(w, cx))
        }
        for i in 0..if self.full || tiled {
            0
        } else {
            self.panes.len()
        } {
            root = root.child(self.pane(i, w, cx))
        }
        if !tiled && !self.full && self.panes.len() == 2 {
            let left = self.side_width(w) + self.pane_width(w, 0);
            root = root.child(
                div()
                    .absolute()
                    .left(px(left - 2.))
                    .top_0()
                    .w(dp(5.))
                    .h_full()
                    .occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .id("divider")
                    .hover(|d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            s.resizing = e.click_count == 1;
                            if !s.resizing {
                                s.split = 0.5
                            }
                            cx.notify()
                        }),
                    ),
            );
        }
        let parent = self.pinned.as_ref().and_then(|e| e.path.parent());
        if parent != self.pinned_parent.as_deref() {
            self.pinned_parent = parent.map(ToOwned::to_owned);
            self.watch_visible();
        }
        self.archive_preview(cx);
        let entry = if self.inspector_dir.is_some() {
            self.pinned
                .as_ref()
                .or_else(|| self.tools.inspect.as_ref().map(|(_, e)| e))
                .or_else(|| {
                    self.panes[self.workspace.follow.unwrap_or(self.active)]
                        .tab()
                        .previewed(&self.peek)
                })
        } else {
            None
        };
        let entry = entry.and_then(|e| self.archives.mapped(e));
        let video_width = self.inspect_width(w) * w.scale_factor();
        if !tiled || video_width > 0. || entry.is_none() {
            self.player.sync(entry, video_width, cx);
        }
        let db = entry.filter(|e| {
            e.regular
                && !e.link
                && (database::extension(&e.ext)
                    || e.ext.is_empty() && self.probes.kind(e) == "SQLite")
        });
        self.database.sync(db, cx);
        self.media.sync(entry, cx);
        self.model.sync(entry, cx);
        self.text.request(
            entry.filter(|_| db.is_none()),
            text::scheme(&self.settings.syntax_theme).0,
            self.media.failed,
            entry.and_then(|e| self.tools.match_spot(e)),
            cx,
        );
        self.text.reveal_match();
        let folder = entry.filter(|e| e.dir).map(|e| e.path.clone());
        if self.folder_preview.as_ref().map(|t| &t.path) != folder.as_ref() {
            self.folder_preview = folder.map(|p| {
                let grid = self.settings.grid_for(&p);
                Tab::new(p, grid)
            });
            if self.folder_preview.is_some() {
                self.load_target(None, true, cx)
            } else {
                self.watch_visible()
            }
        }
        if tiled {
            root = self.tiles(root, divs, w, cx)
        } else if self.full {
            root = root.child(self.inspect(w, cx)).on_mouse_move(cx.listener(
                |s, e: &MouseMoveEvent, w, cx| {
                    let show = e.position.y
                        > content_bounds(w).size.height
                            - px(if s.strip_visible { 154. } else { 76. });
                    if show != s.strip_visible {
                        s.strip_visible = show;
                        cx.notify()
                    }
                },
            ));
            if self.strip_visible && self.code.is_none() {
                root = root.child(self.carousel(w, cx))
            }
        } else if self.inspector_dir.is_some() {
            root = root.child(self.inspect(w, cx)).child(
                div()
                    .absolute()
                    .top_0()
                    .right(px(self.inspect_width(w) - 4.))
                    .w(dp(8.))
                    .h_full()
                    .occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .id("preview-divider")
                    .hover(|d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            s.resizing_preview = e.click_count == 1;
                            if !s.resizing_preview {
                                s.inspector_width = None
                            }
                            cx.notify()
                        }),
                    ),
            )
        }
        let mut root = col()
            .size_full()
            .relative()
            .text_color(rgb(palette().text))
            .font(self.fonts().ui_font())
            .text_size(text_dp(12.5))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                if s.dock.sizing_height {
                    s.dock.sizing_height = e.pressed_button == Some(MouseButton::Left);
                    if s.dock.sizing_height {
                        s.dock.height = Some(f32::from(content_bounds(w).bottom() - e.position.y));
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dock.sizing_height = false),
            )
            .child(root.flex_1().min_h_0());
        if !self.workspace.custom() && !self.full && self.dock.visible {
            root = root.child(self.terminal_panel(w, cx));
        }
        if self.workspace.main == w.window_handle().window_id()
            && let Some(t) = &self.transfer
            && t.visible()
        {
            root = root.child(self.copy_panel(t, w, cx))
        }
        root = self.layout_events(root, cx);
        root = self.settings_gear(root, w, cx);
        root = self.layout_menu(root, w, cx);
        root = root
            .children(self.mod_notice(w, cx))
            .children(self.action_sheet(w, cx));
        if let Some(a) = self.dialog
            && self
                .workspace
                .input_window
                .is_none_or(|id| id == w.window_handle().window_id())
            && !matches!(a, Rename | File | Folder)
        {
            root = root.child(self.overlay(a, w, cx))
        }
        let root = self.code_prompt(root, w, cx);
        let root = self.with_prompts(chrome::decorate(drag::platform(root, w, cx), w, cx), cx);
        self.install_overlay(root)
    }
}
fn key_label(a: Cmd) -> String {
    a.key()
        .split('-')
        .map(|p| match p {
            "ctrl" => "Ctrl".into(),
            "alt" => "Alt".into(),
            "shift" => "Shift".into(),
            "enter" => "Enter".into(),
            "space" => "Space".into(),
            "delete" => "Del".into(),
            "tab" => "Tab".into(),
            _ => p.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}
fn cap(text: impl Into<SharedString>) -> Div {
    small(text)
        .px(dp(5.))
        .py(px(1.))
        .text_size(text_dp(11.))
        .bg(rgb(palette().hover))
        .border_1()
        .border_color(rgb(palette().line))
        .rounded(dp(5.))
        .text_color(rgb(palette().text))
}
fn marked(text: &'static str, query: &str, on: bool) -> StyledText {
    let style = HighlightStyle {
        color: Some(
            rgb(if on {
                0xffffff
            } else if palette().light {
                palette().accent
            } else {
                0x25bbea
            })
            .into(),
        ),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let q = query.trim().to_ascii_lowercase();
    let ranges = if q.is_empty() {
        vec![]
    } else {
        text.to_ascii_lowercase()
            .match_indices(&q)
            .map(|(i, v)| (i..i + v.len(), style))
            .collect()
    };
    StyledText::new(text).with_highlights(ranges)
}
impl Browser {
    fn select_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        let hidden = self.settings.hidden;
        self.settings.apply_preset(preset);
        self.theme_gallery = false;
        self.scale_drag = None;
        if hidden != self.settings.hidden {
            self.reproject(cx);
        } else {
            self.refresh_folder_order(cx);
        }
        self.persist(cx);
    }

    fn preset_row(&self, layout: ChoiceLayout, cx: &Context<Self>) -> Div {
        let title = self.setting_label(
            "Preset",
            !self.settings.matches_preset(Preset::Default),
            cx,
            |s, _, cx| s.select_preset(Preset::Default, cx),
        );
        let (choices, matched) = self.preset_choices("preset", cx);
        let label = row()
            .flex_1()
            .child(title)
            .when(!matched, |d| d.child(small("Custom")));
        layout.line(Some("layers"), label, choices)
    }

    fn preset_choices(&self, id: &'static str, cx: &Context<Self>) -> ([Stateful<Div>; 2], bool) {
        let mut matched = false;
        let choices = [
            (
                Preset::Default,
                "Default",
                "Click on release. Double-click folders. Use one list and show the terminal on output.",
            ),
            (
                Preset::Advanced,
                "Advanced",
                "Click on press. Single-click folders. Use compact tabs and automatic splits. Keep the terminal closed.",
            ),
        ];
        let choices = choices.map(|(preset, label, hint)| {
            let active = self.settings.matches_preset(preset);
            matched |= active;
            segment((id, preset as usize), label)
                .when(active, |d| d.bg(self.tint()))
                .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint).build(w, cx))
                .on_activate(cx.listener(move |s, _, _, cx| {
                    if active {
                        return;
                    }
                    s.select_preset(preset, cx);
                }))
        });
        (choices, matched)
    }

    pub(crate) fn service_action(&mut self, action: service::Action, cx: &mut Context<Self>) {
        if self.prewarm.busy {
            return;
        }
        self.prewarm.busy = true;
        let work = cx
            .background_executor()
            .spawn(async move { service::update(action) });
        cx.spawn(async move |this, cx| {
            let panel = work.await;
            let _ = this.update(cx, |s, cx| {
                s.prewarm = panel;
                s.watch_index_size(cx);
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }

    fn service_controls(&self, cx: &Context<Self>) -> Div {
        use service::Action;
        let p = &self.prewarm;
        let action = if p.enabled {
            Action::Disable
        } else {
            Action::Enable
        };
        let toggle = button("background-service")
            .w_auto()
            .min_w(dp(70.))
            .px_2()
            .child(if p.enabled { "Disable" } else { "Enable" })
            .when(p.enabled, |d| {
                d.bg(rgba(0xe74c4226))
                    .text_color(rgb(if palette().light { 0xb62020 } else { 0xff8982 }))
                    .hover(|d| d.bg(rgba(0xe74c4240)))
            })
            .when(!p.enabled, |d| d.bg(self.tint()))
            .when(p.busy, |d| d.opacity(0.5))
            .when(!p.busy, |d| {
                d.on_activate(cx.listener(move |s, _, _, cx| s.service_action(action, cx)))
            });
        let line = row()
            .h(dp(40.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .child(icon("rocket-launch", 16., palette().soft))
            .child(self.setting_label(
                "Background service",
                p.enabled && !p.busy,
                cx,
                |s, _, cx| s.service_action(Action::Disable, cx),
            ))
            .child(toggle);
        let hint = if let Some(owner) = &p.other_copy {
            format!(
                "{} manages this service for your account. It pauses after a week without use.",
                owner.display()
            )
        } else {
            "Keep NewFM ready from login. The service pauses after a week without use.".to_string()
        };
        let mut body = col().flex_shrink_0().child(
            line.id("prewarm-owner")
                .when(p.other_copy.is_some(), |d| {
                    d.child(icon("alert", 14., palette().soft))
                })
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                }),
        );
        use service::meter::Status;
        if p.power != Status::Unavailable {
            let granted = p.power.granted();
            let enabled = !p.busy && (granted || p.enabled);
            let (label, action) = if granted {
                ("Revoke", Action::RevokePower)
            } else {
                ("Grant…", Action::GrantPower)
            };
            let hint = match p.power {
                Status::Repair => {
                    "Repair restarts the read-only CPU power reader and checks its first sample. Enable the background service first."
                }
                Status::Granted => {
                    "This account has read-only CPU energy access. Revoke removes the power reader with administrator approval."
                }
                _ if !p.enabled => {
                    "Enable the background service to read CPU power without repeated prompts."
                }
                _ => {
                    "One administrator approval installs a read-only CPU energy reader for this Linux account. NewFM stays unprivileged."
                }
            };
            let toggle = button("background-power")
                .w_auto()
                .min_w(dp(70.))
                .px_2()
                .child(label)
                .when(granted, |d| {
                    d.bg(rgba(0xe74c4226))
                        .text_color(rgb(if palette().light { 0xb62020 } else { 0xff8982 }))
                        .hover(|d| d.bg(rgba(0xe74c4240)))
                })
                .when(!granted && enabled, |d| d.bg(self.tint()))
                .when(!enabled, |d| d.opacity(0.5).cursor_default())
                .when(enabled, |d| {
                    d.on_release(cx.listener(move |s, _, _, cx| s.service_action(action, cx)))
                });
            body = body.child(
                row()
                    .id("cpu-power-grant")
                    .h(dp(36.))
                    .flex_shrink_0()
                    .pl(dp(32.))
                    .pr_2()
                    .gap_2()
                    .child(icon(
                        "shield-lock",
                        15.,
                        if p.power == Status::Repair {
                            0xe8b16a
                        } else {
                            palette().soft
                        },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(marked(
                        "CPU power access",
                        &self.query,
                        false,
                    )))
                    .when(p.power == Status::Repair, |d| {
                        let repair = p.enabled && !p.busy;
                        d.child(
                            button("background-power-repair")
                                .w_auto()
                                .min_w(dp(70.))
                                .px_2()
                                .bg(self.tint())
                                .child("Repair…")
                                .when(!repair, |d| d.opacity(0.5).cursor_default())
                                .when(repair, |d| {
                                    d.on_release(cx.listener(|s, _, _, cx| {
                                        s.service_action(Action::RepairPower, cx)
                                    }))
                                }),
                        )
                    })
                    .child(toggle)
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                    }),
            );
        }
        if let Some(e) = &p.error {
            body = body.child(
                div()
                    .pl(dp(32.))
                    .pb_2()
                    .text_size(text_dp(11.))
                    .text_color(rgb(0xff9585))
                    .child(e.clone()),
            );
        }
        body
    }

    fn preferences(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let s = &self.settings;
        let body = col()
            .id("settings")
            .track_scroll(&self.scrolls.settings)
            .p_2()
            .overflow_y_scroll()
            .max_h(px(f32::from(content_bounds(w).size.height) - units(130.)));
        let query = self.query.to_lowercase();
        let defaults = setting_defaults();
        let presets = "presets default advanced custom".contains(&query);
        let groups = ChoiceLayout::new(w);
        let mut appearance = SettingRows::default();
        let mut fonts = SettingRows::default();
        let mut listing = SettingRows::default();
        let mut sorting = SettingRows::default();
        let mut opening = SettingRows::default();
        let mut layout = SettingRows::default();
        let mut programs = SettingRows::default();
        let mut startup = SettingRows::default();
        let mut support = SettingRows::default();
        if presets {
            appearance.add(self.preset_row(groups, cx));
        }
        self.appearance(&mut appearance, &query, w, cx);
        for (action, keywords) in [
            (
                InterfaceFont,
                "interface font size ui font file names typography",
            ),
            (
                MonoFont,
                "monospace font size code editor text preview font console font terminal font fixed width typography",
            ),
        ] {
            if !keywords.contains(&query)
                && query != "fonts"
                && !"opentype kerning ligatures slashed zero tabular digits".contains(&query)
            {
                continue;
            }
            let current = self.current_font(action);
            let name = if current.is_empty() {
                "Default"
            } else {
                current
            };
            let sample = match action {
                InterfaceFont => s.fonts.ui(),
                _ => s.fonts.mono(w),
            };
            let interface = action == InterfaceFont;
            let (size, default) = if interface {
                (s.fonts.interface_size, typefaces::UI_SIZE)
            } else {
                (s.fonts.monospace_size, typefaces::MONO_SIZE)
            };
            let family = row()
                .flex_1()
                .min_w_0()
                .id(action.name())
                .h(dp(40.))
                .px_2()
                .gap_2()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(icon(action.icon(), 16., palette().soft))
                .child(self.setting_label(
                    action.name(),
                    !current.is_empty()
                        || size != default
                        || s.fonts.face(action) != Default::default(),
                    cx,
                    move |s, _, cx| {
                        if interface {
                            s.settings.fonts.interface.clear();
                            s.settings.fonts.interface_face = Default::default();
                            s.settings.fonts.interface_size = default;
                            appearance::apply(&s.settings, cx);
                        } else {
                            s.settings.fonts.monospace.clear();
                            s.settings.fonts.monospace_face = Default::default();
                            s.dock.face = Default::default();
                            s.settings.fonts.monospace_size = default;
                            s.dock.family = SharedString::default();
                            s.dock.font = None;
                            s.dock.base_size = Some(default);
                        }
                        s.persist(cx);
                    },
                ))
                .child(
                    small(name.to_owned())
                        .max_w(relative(0.44))
                        .text_color(rgb(palette().text))
                        .text_size(dp(size))
                        .font(s.fonts.face(action).font(sample)),
                )
                .child(icon("chevron-right", 15., palette().soft))
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(action.details().1).build(w, cx)
                })
                .on_activate(cx.listener(move |s, _, w, cx| s.run(action, w, cx)));
            let adjust = |id: &'static str, delta: f32| {
                button((id, interface as usize)).on_activate(cx.listener(move |s, _, _, cx| {
                    let fonts = &mut s.settings.fonts;
                    let target = if interface {
                        &mut fonts.interface_size
                    } else {
                        &mut fonts.monospace_size
                    };
                    *target = if delta == 0. {
                        default
                    } else {
                        *target + delta
                    };
                    fonts.clamp_sizes();
                    if interface {
                        appearance::apply(&s.settings, cx);
                    } else {
                        s.dock.font = None;
                        s.dock.base_size = Some(fonts.monospace_size);
                    }
                    s.persist(cx);
                }))
            };
            fonts.add(
                row()
                    .h(dp(40.))
                    .flex_shrink_0()
                    .child(family)
                    .child(div().h(dp(18.)).w(px(1.)).bg(rgb(palette().line)))
                    .child(adjust("font-minus", -0.5).child(icon("minus", 14., palette().soft)))
                    .child(
                        adjust("font-reset", 0.)
                            .w(dp(52.))
                            .text_size(dp(12.))
                            .child(format!("{size} px"))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(format!(
                                    "Reset to {default} px"
                                ))
                                .build(w, cx)
                            }),
                    )
                    .child(adjust("font-plus", 0.5).child(icon("plus", 14., palette().soft))),
            );
        }
        if query == "fonts"
            || "font smoothing lcd subpixel rendering antialiasing rgb bgr grayscale"
                .contains(&query)
        {
            use typefaces::Smoothing::*;
            let select =
                |b: &mut Browser, mode: typefaces::Smoothing, cx: &mut Context<Browser>| {
                    b.settings.fonts.smoothing = mode;
                    mode.apply(cx);
                    b.persist(cx);
                    cx.refresh_windows();
                };
            let choices = [
                (
                    Auto,
                    "Auto",
                    "Follow the display layout. Assume RGB when unknown",
                ),
                (Rgb, "RGB", "Horizontal LCD stripes, red on the left"),
                (Bgr, "BGR", "Horizontal LCD stripes, blue on the left"),
                (
                    Grayscale,
                    "Gray",
                    "No coloured edges. Ideal for non-stripe OLED or scaled displays",
                ),
            ]
            .map(|(mode, label, hint)| {
                segment(("smoothing", mode as usize), label)
                    .when(s.fonts.smoothing == mode, |d| d.bg(self.tint()))
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint).build(w, cx))
                    .on_activate(cx.listener(move |b, _, _, cx| select(b, mode, cx)))
            });
            fonts.add(groups.line(
                Some("format-text"),
                self.setting_label(
                    "Font smoothing",
                    s.fonts.smoothing != Auto,
                    cx,
                    move |b, _, cx| select(b, Auto, cx),
                ),
                choices,
            ));
        }
        let filter_by_name = !"syntax theme highlighting code colors text preview".contains(&query);
        if !filter_by_name || !text::matches(&query, palette().light).is_empty() {
            let filter = if filter_by_name {
                query.clone()
            } else {
                String::new()
            };
            fonts.add(
                row()
                    .id("syntax-theme")
                    .h(dp(40.))
                    .flex_shrink_0()
                    .px_2()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon("code-json", 16., palette().soft))
                    .child(self.setting_label(
                        "Syntax theme",
                        s.syntax_theme != defaults.syntax_theme,
                        cx,
                        |b, _, cx| {
                            b.settings.syntax_theme = setting_defaults().syntax_theme.clone();
                            b.color_code(cx);
                            b.persist(cx);
                        },
                    ))
                    .child(small(text::scheme(&s.syntax_theme).1).text_color(rgb(palette().text)))
                    .child(icon("chevron-right", 15., palette().soft))
                    .on_activate(
                        cx.listener(move |s, _, w, cx| s.popup(SyntaxTheme, filter.clone(), w, cx)),
                    ),
            );
        }
        let toggle_rows = |s: &files::Settings| {
            [
                (
                    "list",
                    "Compact rows",
                    "Fit more files in details view",
                    s.compact,
                ),
                (
                    "file-image",
                    "Show thumbnails",
                    "Images, videos and PDF covers",
                    !s.no_previews,
                ),
                (
                    "grid-2x2",
                    "Large tiles",
                    "Use a larger preview in grid view",
                    s.large,
                ),
                (
                    "eye",
                    "Show hidden files",
                    "Include names starting with a dot",
                    s.hidden,
                ),
                (
                    "folder-open",
                    "Single-click to open folders",
                    "Double-click directories when off",
                    s.single_click_folders,
                ),
                (
                    "file",
                    "Single-click to open files",
                    "Double-click files and executables when off",
                    s.single_click_files,
                ),
                (
                    "panel-left",
                    "Show sidebar",
                    "Places, bookmarks and storage",
                    !s.no_sidebar,
                ),
                (
                    "panels-top-left",
                    "Combine tabs and toolbar",
                    "Ribbon navigation path bar breadcrumbs in the active tab on wide panes",
                    s.combine_toolbar,
                ),
                (
                    "arrow-down",
                    "Split folders below",
                    "Stack new file panes vertically",
                    s.split_below,
                ),
                (
                    "shield-lock",
                    "Common sense",
                    "Safety checks for risky moves, renames, trash and system folders",
                    s.common_sense,
                ),
                (
                    "folder-network",
                    "Show mounted folders first",
                    "Sort network shares, mounts and drives below pinned folders",
                    s.mounts_first,
                ),
                (
                    "console",
                    "Vim mode",
                    "Modal editing in text previews",
                    s.vim,
                ),
                (
                    "flash",
                    "Fast startup",
                    "Fast reopening after closing",
                    s.fast_reopen,
                ),
                (
                    "search",
                    "Remember system index",
                    "Keep a private search and disk usage index on local SSDs. The background service updates it while the app is closed.",
                    s.system_index,
                ),
                (
                    "linux",
                    "Group kernel threads",
                    "Task Manager processes kworker Linux kernel threads",
                    s.group_kernel_threads,
                ),
                (
                    "layers",
                    "Group processes by service",
                    "Task Manager workers processes service",
                    s.group_service_processes,
                ),
                (
                    "application",
                    "Group by application",
                    "Task Manager processes web browsers games Wine prefixes",
                    s.group_by_application,
                ),
                (
                    "application",
                    "Suggest Wine DLL overrides",
                    "Proton game mods downloads Wine mod loader",
                    s.suggest_wine_mods,
                ),
            ]
        };
        let toggles = toggle_rows(s);
        let default_toggles = toggle_rows(defaults);
        let matches = toggles.map(|(_, title, detail, _)| {
            format!("{title} {detail}").to_lowercase().contains(&query)
        });
        for (i, (glyph, title, _, on)) in toggles.into_iter().enumerate() {
            let visible = match i {
                1 => matches[1] || matches[2],
                // Tile sizing also applies to plain icons. Allow a direct search
                // to reach it when thumbnails are disabled.
                2 => (!s.no_previews && matches[1]) || (matches[2] && !query.is_empty()),
                _ => matches[i],
            };
            if !visible || (i == 12 && !standby::available()) {
                continue;
            }
            let forced = i == 12 && self.prewarm.enabled;
            let locked = forced || (i == 12 && self.prewarm.busy) || (i == 13 && self.index_busy());
            let on = forced || on;
            let toggle = move |b: &mut Browser, cx: &mut Context<Browser>| {
                let s = &mut b.settings;
                match i {
                    0 => s.compact = !on,
                    1 => s.no_previews = on,
                    2 => s.large = !on,
                    3 => s.hidden = !on,
                    4 => s.single_click_folders = !on,
                    5 => s.single_click_files = !on,
                    6 => s.no_sidebar = on,
                    7 => s.combine_toolbar = !on,
                    8 => s.split_below = !on,
                    9 => s.common_sense = !on,
                    10 => s.mounts_first = !on,
                    11 => s.vim = !on,
                    13 => return b.toggle_index(cx),
                    17 => return b.mod_suggestions(!on, cx),
                    14 => s.group_kernel_threads = !on,
                    15 => s.group_service_processes = !on,
                    16 => {
                        s.group_by_application = !on;
                        b.application_mode();
                    }
                    _ => {
                        s.fast_reopen = !on;
                        standby::rearm(s.fast_reopen);
                    }
                }
                if (14..=16).contains(&i) {
                    return b.regroup_tasks(cx);
                }
                b.persist(cx);
                if i == 11 {
                    b.refresh_code_mode(cx)
                } else if i == 3 {
                    b.reproject(cx)
                } else if i == 10 {
                    b.refresh_folder_order(cx)
                }
            };
            let label = self.setting_label(
                title,
                !locked && on != default_toggles[i].3,
                cx,
                move |b, _, cx| toggle(b, cx),
            );
            let timed = i == 12
                && on
                && !self.prewarm.enabled
                && !self.prewarm.busy
                && !standby::persistent();
            let line = if i == 2 {
                dependent_setting(label)
            } else {
                row()
                    .h(dp(40.))
                    .px_2()
                    .gap_2()
                    .flex_shrink_0()
                    .child(icon(glyph, 16., palette().soft))
                    .child(label.when(timed, |d| {
                        d.child(icon(
                            "alert",
                            15.,
                            if palette().light { 0x995300 } else { 0xe9ae6d },
                        ))
                    }))
            };
            let tick = if forced {
                palette().soft
            } else {
                self.accent()
            };
            let section = match i {
                0..=3 => &mut listing,
                4 | 5 | 9 | 17 => &mut opening,
                6..=8 => &mut layout,
                10 => &mut sorting,
                11 => &mut fonts,
                14..=16 => &mut programs,
                _ => &mut startup,
            };
            section.add(
                line.when(!locked, |d| d.cursor_pointer().hover(|d| d.bg(rgb(palette().hover))))
                    .id(("preference", i))
                    .when(i == 12, |d| {
                        d.tooltip(move |w, cx| {
                            if timed {
                                return gpui::component::tooltip::Tooltip::new(format!(
                                    "Without the background service, Fast startup only works for {} minutes after closing NewFM.",
                                    standby::IDLE.as_secs() / 60
                                )).build(w, cx);
                            }
                            let hint = if forced {
                                "Always on while the background service is enabled."
                            } else if standby::persistent() {
                                "Keep a renderer ready between windows for this session."
                            } else {
                                "Keep a renderer ready for three minutes after closing."
                            };
                            gpui::component::tooltip::Tooltip::new(hint).build(w,cx)
                        })
                    })
                    .when(i == 13, |d|d.child(self.index_controls(cx)).tooltip(|w,cx|gpui::component::tooltip::Tooltip::new("Share a private index of names and sizes on local SSDs. The background service keeps it up to date. Turn off to delete the saved index.").build(w,cx)))
                    .when((14..=16).contains(&i), |d| d.tooltip(move |w,cx| {
                        let hint = match i {
                            14 => "Show Linux kernel threads as one expandable row in Task Manager. Search for a thread or PID to see it directly.",
                            16 => "Open Task Manager in application view. Expand a browser or Wine prefix to see its individual processes.",
                            _ => "Combine processes owned by the same service in Task Manager. Expand a service to inspect individual workers.",
                        };
                        gpui::component::tooltip::Tooltip::new(hint).build(w,cx)
                    }))
                    .when(i==17,|d|d.tooltip(|w,cx|gpui::component::tooltip::Tooltip::new("Offer to load common mod DLLs with Wine or Proton after a download, copy, move or extraction.").build(w,cx)))
                    .when(i == 9, |d| {
                        d.tooltip(|w, cx| {
                            let hint = "Protect Home and system folders. Confirm risky changes before writing.";
                            gpui::component::tooltip::Tooltip::new(hint).build(w,cx)
                        })
                    })
                    .child(
                        row()
                            .size(dp(16.))
                            .justify_center()
                            .rounded(dp(3.))
                            .border_1()
                            .border_color(rgb(if on { tick } else { palette().soft }))
                            .when(on, |d| {
                                d.bg(rgb(tick)).child(icon("check", 14., 0xffffff))
                            }),
                    )
                    .when(!locked, |d| d.on_activate(cx.listener(move |b, _, _, cx| {
                            toggle(b, cx);
                        }),
                    )),
            );
        }
        if "group services task manager processes group systemd services core systemd runit openrc all services no grouping".contains(&query) {
            use crate::monitor::ServiceGroup;
            let select = |b: &mut Browser, level, cx: &mut Context<Browser>| {
                if b.settings.group_services != level {
                    b.settings.group_services = level;
                    b.regroup_tasks(cx);
                }
            };
            programs.add(groups.line(
                Some("server"),
                self.setting_label("Group services", s.group_services != defaults.group_services, cx,
                    move |b, _, cx| select(b, setting_defaults().group_services, cx)),
                ServiceGroup::options(crate::units::systemd_running()).iter().map(|&level| {
                    let (title,hint)=match level {
                        ServiceGroup::Off=>("None", "Show services separately. Processes in one service can still be grouped."),
                        ServiceGroup::Core=>("Core systemd", "Group only systemd itself and its own units, including journald, networkd and resolved."),
                        ServiceGroup::All=>("All", "Group all detected services across systemd, runit and OpenRC in Task Manager."),
                    };
                    segment(("service-group",level as usize),title)
                        .when(s.group_services.effective() == level, |d|d.bg(self.tint()))
                        .tooltip(move |w,cx|gpui::component::tooltip::Tooltip::new(hint).build(w,cx))
                        .on_activate(cx.listener(move |b,_,_,cx| select(b,level,cx)))
                }),
            ));
        }
        if "click on mouse up mouse down button press release timing activate pointer"
            .contains(&query)
        {
            let select = |b: &mut Browser, down: bool, cx: &mut Context<Browser>| {
                if b.settings.click_on_down != down {
                    b.settings.click_on_down = down;
                    b.persist(cx);
                }
            };
            opening.add(groups.line(
                Some("mouse"),
                self.setting_label("Click on", s.click_on_down != defaults.click_on_down, cx,
                    move |b, _, cx| select(b, setting_defaults().click_on_down, cx)),
                [(false, "Mouse up"), (true, "Mouse down")].map(|(on, title)| {
                    segment(("click-on", on as usize), title)
                        .when(s.click_on_down == on, |d| d.bg(self.tint()))
                        .tooltip(move |w, cx| {
                            let text = if on {
                                "Act on press. File names and icons select immediately and open on release so you can drag."
                            } else {
                                "Act on release. Move off a button to cancel."
                            };
                            gpui::component::tooltip::Tooltip::new(text).build(w,cx)
                        })
                        .on_activate(cx.listener(move |b, _, _, cx| select(b,on,cx)))
                }),
            ));
        }
        if standby::available()
            && "background service prewarm at login user service startup fast startup fast reopening systemd runit openrc autostart hardware access administrator permission cpu power access energy power meter grant revoke"
                .contains(&query)
        {
            startup.add(self.service_controls(cx));
        }
        if "install installation portable newfm native appimage user application desktop integration check for updates github version download apply update restart".contains(&query){
            support.add(self.update_controls(cx));
        }
        if "automatic updates auto updates update frequency check every hour day 3 days week month download and apply when inactive after 24 hours".contains(&query) {
            support.add(self.automatic_controls(groups, cx));
        }
        if let Some(controls) = self.application_controls(&query, cx) {
            support.add(controls);
        }
        if "quick setup checklist first launch getting started places onboarding".contains(&query) {
            support.add(self.setup_setting(cx));
        }
        if "doctor dependencies helpers diagnostics".contains(&query) {
            support.add(self.doctor_setting(cx));
        }
        let pin_keywords = "pinned folders keep pinned folders visible always on top scroll with list scroll past pins sort normally icon only";
        if pin_keywords.contains(&query) {
            let choices = [
                (
                    PinMode::Sticky,
                    "Always on top",
                    "Keep pinned folders visible while scrolling",
                ),
                (
                    PinMode::Scroll,
                    "Scroll with list",
                    "Show pinned folders first, then let them scroll out of view",
                ),
                (
                    PinMode::IconOnly,
                    "Icon only",
                    "Sort pinned folders normally and keep the pin icon",
                ),
            ]
            .map(|(mode, label, hint)| {
                segment(label, label)
                    .when(s.pin_mode == mode, |d| d.bg(self.tint()))
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint).build(w, cx))
                    .on_activate(cx.listener(move |b, _, _, cx| {
                        if b.settings.pin_mode != mode {
                            b.settings.pin_mode = mode;
                            b.persist(cx);
                            b.refresh_folder_order(cx);
                        }
                    }))
            });
            sorting.add(groups.line(
                Some("pin"),
                self.setting_label(
                    "Pinned folders",
                    s.pin_mode != defaults.pin_mode,
                    cx,
                    |b, _, cx| {
                        b.settings.pin_mode = setting_defaults().pin_mode;
                        b.persist(cx);
                        b.refresh_folder_order(cx);
                    },
                ),
                choices,
            ));
        }
        if "treat archives as folders files zip rar 7z".contains(&query) {
            let select = |b: &mut Browser, on: bool, cx: &mut Context<Browser>| {
                b.settings.archives_as_folders = on;
                b.persist(cx);
                b.refresh_folder_order(cx);
            };
            listing.add(groups.line(
                Some("archive"),
                self.setting_label(
                    "Treat archives as",
                    !s.archives_as_folders,
                    cx,
                    move |b, _, cx| select(b, true, cx),
                ),
                [(true, "Folders"), (false, "Files")].map(|(on, label)| {
                    segment(("archives", on as usize), label)
                        .when(s.archives_as_folders == on, |d| d.bg(self.tint()))
                        .on_activate(cx.listener(move |b, _, _, cx| select(b, on, cx)))
                }),
            ));
        }
        let layout_keywords = "folders and files folder/file split auto folder layout side-by-side split vertically split horizontally stacked none split when always only when needed automatic overflow";
        if layout_keywords.contains(&query) {
            let modes = [
                (FolderLayout::None, "None"),
                (FolderLayout::Auto, "Auto"),
                (FolderLayout::Vertical, "Vertical"),
                (FolderLayout::Horizontal, "Horizontal"),
            ];
            let choices = modes.map(|(layout, label)| {
                segment(label, label)
                    .when(s.folder_layout == layout, |r| r.bg(self.tint()))
                    .when(layout == FolderLayout::Auto, |d| {
                        d.tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new(
                                "Side by side in wide panes, stacked in narrow or tall panes",
                            )
                            .build(w, cx)
                        })
                    })
                    .on_activate(cx.listener(move |b, _, w, cx| {
                        b.settings.folder_layout = layout;
                        b.persist(cx);
                        if let Some(j) = b.tab().cursor {
                            b.reveal(j, w);
                        }
                    }))
            });
            sorting.add(groups.line(
                Some("columns-2"),
                self.setting_label(
                    "Folder/file split",
                    s.folder_layout != defaults.folder_layout,
                    cx,
                    |b, w, cx| {
                        b.settings.folder_layout = setting_defaults().folder_layout;
                        b.persist(cx);
                        if let Some(j) = b.tab().cursor {
                            b.reveal(j, w);
                        }
                    },
                ),
                choices,
            ));
            if s.folder_layout != FolderLayout::None {
                let choices = [
                    (
                        false,
                        "Always",
                        "Keep the split even when one side is empty",
                    ),
                    (
                        true,
                        "Only when needed",
                        "Split when the list needs scrolling and contains both folders and files",
                    ),
                ]
                .map(|(automatic, label, hint)| {
                    segment(("split-when", automatic as usize), label)
                        .when(s.split_on_overflow == automatic, |r| r.bg(self.tint()))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                        })
                        .on_activate(cx.listener(move |b, _, w, cx| {
                            b.settings.split_on_overflow = automatic;
                            b.persist(cx);
                            if let Some(j) = b.tab().cursor {
                                b.reveal(j, w);
                            }
                        }))
                });
                sorting.add(groups.line(
                    None,
                    self.setting_label(
                        "Split when",
                        s.split_on_overflow != defaults.split_on_overflow,
                        cx,
                        |b, w, cx| {
                            b.settings.split_on_overflow = setting_defaults().split_on_overflow;
                            b.persist(cx);
                            if let Some(j) = b.tab().cursor {
                                b.reveal(j, w);
                            }
                        },
                    ),
                    choices,
                ));
            }
        }
        if "new terminals dock layout position".contains(&query) {
            layout.add(self.side_setting(false, groups, cx))
        }
        if "new previews inspector dock layout position".contains(&query) {
            layout.add(self.side_setting(true, groups, cx))
        }
        let launch_match = "terminal when launching programs terminal on launch always open terminal on output open terminal on program output don't open don’t open dont open without terminal executable".contains(&query);
        let close_match =
            "terminal close closing a program tab detach terminate ask".contains(&query);
        if launch_match || close_match {
            programs.add(self.program_launch_setting(groups, cx));
            // Manual and per-file terminal launches can override Never.
            if s.program_terminal != terminal::ProgramTerminal::Never
                || (close_match && !launch_match)
            {
                programs.add(self.program_setting(groups, cx));
            }
        }
        // Filter before inserting separators so search results have no empty groups.
        let mut body = body;
        let mut first = true;
        for section in [
            appearance, fonts, listing, sorting, opening, layout, programs, startup, support,
        ] {
            if section.0.is_empty() {
                continue;
            }
            if !first {
                body = body.child(
                    div()
                        .flex_shrink_0()
                        .h(px(1.))
                        .my_1()
                        .bg(rgb(palette().line)),
                );
            }
            body = body.children(section.0);
            first = false;
        }
        if first {
            body = body.child(small("No matching settings").p_2())
        }
        self.viewport(Surface::Settings, Some(&self.scrolls.settings), body, cx)
            .into_any_element()
    }
    fn overlay(&self, a: Cmd, w: &Window, cx: &Context<Self>) -> Div {
        if self.archives.panel.is_some() {
            return self.archive_panel(w, cx);
        }
        if a == AddStore {
            return self.store_dialog(w, cx);
        }
        if a == Properties {
            return self.property_panel(w, cx);
        }
        if a == Storage {
            return self.picker(a, w, cx);
        }
        if a == SortBy {
            return self.sort_menu(w, cx);
        }
        if a == Git {
            return self.git_panel(w, cx);
        }
        if let Some(menu) = &self.context_menu {
            return self.context_menu(menu.position - content_bounds(w).origin, w, cx);
        }
        if a == Filter {
            let tile = self.workspace.rect(w, Item::Files(self.active));
            let left = tile.map_or_else(
                || self.side_width(w) + self.active as f32 * self.pane_width(w, 0),
                |r| r.x,
            );
            let merged = self.combined(self.active, w);
            let top = tile.map_or(0., |r| r.y) + if merged { units(2.) } else { units(34.) };
            let right = left + self.pane_width(w, self.active);
            let inset = if merged
                && top <= units(2.)
                && right >= f32::from(content_bounds(w).size.width) - 1.
            {
                chrome::space(w, cx, false)
            } else {
                0.
            };
            let width = (right - left - inset - units(12.)).clamp(0., units(324.));
            return div()
                .absolute()
                .inset_0()
                .occlude()
                .child(self.viewport(
                    Surface::Search(self.active),
                    None,
                    div().absolute().inset_0(),
                    cx,
                ))
                .child(
                    row()
                        .absolute()
                        .left(px(right - inset - width - units(6.)))
                        .top(px(top))
                        .w(px(width))
                        .h(dp(32.))
                        .occlude()
                        .rounded(dp(5.))
                        .shadow_md()
                        .bg(effects::menu(palette().bar))
                        .border_1()
                        .border_color(rgb(self.accent()))
                        .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
                        .child(
                            Input::new(&self.input)
                                .flex_1()
                                .prefix(icon("search", 14., palette().soft))
                                .appearance(false)
                                .cleanable(true),
                        )
                        .when(!self.query.is_empty(), |d| {
                            d.child(
                                small(self.tab().ids.len().to_string())
                                    .pr_2()
                                    .flex_shrink_0(),
                            )
                        }),
                );
        }
        if a.is_font()
            || matches!(
                a,
                Palette | Location | Settings | Materials | Doctor | SyntaxTheme
            )
        {
            return self.picker(a, w, cx);
        }
        let n = self.tab().selection.len();
        let title = if n == 1 {
            format!("Move “{}” to trash?", label(&self.selected()[0]))
        } else {
            format!("Move {n} items to trash?")
        };
        let panel = col()
            .w(dp(430.))
            .overflow_hidden()
            .rounded(dp(9.))
            .bg(effects::menu(palette().side))
            .border_1()
            .border_color(rgb(palette().line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                row()
                    .h(dp(42.))
                    .px_3()
                    .gap_2()
                    .child(icon("trash-2", 16., 0xff897a))
                    .child(div().truncate().child(title)),
            )
            .child(
                row()
                    .h(dp(36.))
                    .border_t_1()
                    .border_color(rgb(palette().line))
                    .px_2()
                    .gap_2()
                    .justify_end()
                    .child(
                        button("cancel")
                            .w_auto()
                            .px_2()
                            .child("Cancel")
                            .on_activate(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    )
                    .child(
                        button("trash")
                            .w_auto()
                            .px_2()
                            .text_color(rgb(0xff897a))
                            .child("Move to trash")
                            .on_release(cx.listener(|s, _, w, cx| s.submit(w, cx))),
                    ),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .map(|d| effects::overlay(d, 0x05070738))
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }
}
impl Browser {
    pub(crate) fn syntax_options(&self) -> Vec<usize> {
        text::matches(&self.query, palette().light)
    }

    fn picker(&self, a: Cmd, w: &Window, cx: &Context<Self>) -> Div {
        let location = a == Location;
        let demo = matches!(a, MonoFont | SyntaxTheme);
        let bounds = content_bounds(w).size;
        let narrow = demo && bounds.width < dp(900.);
        let width = (f32::from(bounds.width) * 0.94).min(units(if demo { 490. } else { 760. }));
        let height = (f32::from(bounds.height) * if narrow { 0.58 } else { 0.76 }).min(units(554.));
        let mut top = row()
            .h(dp(40.))
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(rgb(palette().line))
            .bg(effects::menu_header(palette().side));
        let review = a == Doctor && self.remedies.reviewing();
        top = if review || !self.picker_history.is_empty() {
            top.child(
                button("picker-back")
                    .child(icon("arrow-left", 16., palette().soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Back    Esc").build(w, cx)
                    })
                    .on_activate(cx.listener(|s, _, w, cx| s.picker_back(w, cx))),
            )
        } else if location {
            top.child(folder_for(
                &self.places,
                &self.mounts,
                &self.tab().path,
                16.,
            ))
        } else {
            top.child(icon("search", 16., palette().soft))
        };
        top = if review {
            top.child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Review setup"),
            )
        } else {
            top.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.input).appearance(false)),
            )
        };
        if location {
            top = top.child(
                button("parent")
                    .child(icon("arrow-up", 16., palette().soft))
                    .on_activate(cx.listener(|s, _, w, cx| {
                        let p = PathBuf::from(&s.query);
                        if let Some(p) = p.parent() {
                            s.set_location(p.to_owned(), w, cx)
                        }
                    })),
            );
        }
        if a == Storage {
            top = top.child(self.add_store_button(false, cx));
        }
        if a == Doctor && !review {
            top = self.setup_controls(top, cx);
        }
        top = top
            .child(div().w(px(1.)).h(dp(17.)).bg(rgb(palette().line)))
            .child(
                button("dismiss-picker")
                    .child(icon("x", 15., palette().soft))
                    .on_activate(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
            );
        let mut panel = col()
            .w(px(width))
            .rounded(dp(10.))
            .overflow_hidden()
            .bg(effects::menu(palette().side))
            .border_1()
            .border_color(rgb(palette().line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(top);
        if a == Storage {
            let matches = self.storage_matches();
            let n = matches.len();
            let view = cx.weak_entity();
            if n == 0 {
                panel = panel.child(small("No matching volumes").p_3())
            } else {
                let list = uniform_list("drive-picker", n, move |range, _, cx| {
                    let Some(view) = view.upgrade() else {
                        return Vec::new();
                    };
                    let mut rows = vec![];
                    for j in range {
                        let _ = view.update(cx, |s, cx| {
                            rows.push(
                                s.volume_row(j, &matches[j], false, cx)
                                    .w(px(width - units(18.))),
                            )
                        });
                    }
                    rows
                })
                .track_scroll(&self.menu_scroll)
                .size_full();
                panel = panel.child(
                    div()
                        .relative()
                        .p_1()
                        .h(px((n as f32 * units(28.) + 8.).min(height - units(80.))))
                        .child(self.list_view(Surface::Picker, &self.menu_scroll, list, cx))
                        .child(Scrollbar::vertical(&self.menu_scroll)),
                );
            }
            if self.busy || !self.storage_note.is_empty() {
                panel = panel.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(palette().line))
                        .p_2()
                        .text_color(rgb(0xffda80))
                        .child(if self.storage_note.is_empty() {
                            "Wait for the file operation to finish before unmounting".to_string()
                        } else {
                            self.storage_note.clone()
                        }),
                )
            }
            return div()
                .absolute()
                .inset_0()
                .occlude()
                .map(|d| effects::overlay(d, 0x00000021))
                .flex()
                .items_center()
                .justify_center()
                .child(panel);
        }
        if matches!(a, Settings | Materials | Doctor) {
            return div()
                .absolute()
                .inset_0()
                .occlude()
                .map(|d| effects::overlay(d, 0x00000021))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| s.scale_motion(e, cx)))
                .capture_any_mouse_up(cx.listener(|s, _, _, cx| s.finish_scale(cx)))
                .child(
                    panel
                        .w(px(width.min(
                            units(560.).max(
                                self.scale_drag
                                    .map_or(0., |r| f32::from(r.size.width) + units(248.)),
                            ),
                        )))
                        .child(if a == Doctor {
                            self.doctor_panel(w, cx)
                        } else if a == Materials {
                            self.effects_panel(w, cx)
                        } else {
                            self.preferences(w, cx)
                        }),
                );
        }
        if a.is_font() {
            panel = panel.child(self.font_controls(a, cx));
        }
        let themes = a == SyntaxTheme;
        let options = if themes {
            self.syntax_options()
        } else {
            vec![]
        };
        let current = text::scheme(&self.settings.syntax_theme).0;
        let demo_index = options.get(self.highlight).copied().unwrap_or_else(|| {
            text::SCHEMES
                .iter()
                .position(|&(id, _)| id == current)
                .unwrap_or(0)
        });
        let face = self.fonts().face(a);
        let family = self.fonts().mono(w);
        let fonts = self.font_options.clone();
        let sample_size = if a == InterfaceFont {
            self.fonts().interface_size
        } else {
            self.fonts().monospace_size
        };
        let selected = if self.font_held {
            self.font_options
                .get(self.highlight)
                .map(ToString::to_string)
                .unwrap_or_default()
        } else if a.is_font() {
            self.current_font(a).to_string()
        } else {
            String::new()
        };
        let automatic: SharedString = match a {
            InterfaceFont => "Inter".into(),
            _ => mono(w).into(),
        };
        let actions = if location || themes || a.is_font() {
            vec![]
        } else {
            self.matches()
                .into_iter()
                .map(|a| (a, self.available(a)))
                .collect::<Vec<_>>()
        };
        let dirs = self.suggestions.clone();
        let places = self.places.clone();
        let mounts = self.mounts.clone();
        let n = if a.is_font() {
            fonts.len()
        } else if themes {
            options.len()
        } else if location {
            dirs.len()
        } else {
            actions.len()
        };
        let active = self.highlight;
        let entity = cx.weak_entity();
        let query = self.query.clone();
        let accent = self.accent();
        let tint = self.tint();
        if n > 0 {
            let list = uniform_list("picker", n, move |range, _, _| {
                let first = range.start;
                range
                    .map(|i| {
                        let view = entity.clone();
                        let on = active == i;
                        let mut line = row()
                            .w(px(width - units(20.)))
                            .px_2()
                            .gap_2()
                            .h(if location {
                                dp(28.)
                            } else {
                                dp(45.).max(text_dp(43.))
                            })
                            .cursor_pointer()
                            .when(on, |d| {
                                d.bg(rgb(accent)).rounded(dp(3.)).text_color(rgb(0xffffff))
                            })
                            .id(("match", i))
                            .when(!on, |d| d.hover(|d| d.bg(tint).rounded(dp(3.))));
                        if a.is_font() {
                            let name = fonts[i].clone();
                            let sample = if name.is_empty() {
                                automatic.clone()
                            } else {
                                name.clone()
                            };
                            let title = if name.is_empty() {
                                format!("Default ({sample})")
                            } else {
                                name.to_string()
                            };
                            let hover = view.clone();
                            return line
                                .h(dp(39.))
                                .on_mouse_move(move |e, _, cx| {
                                    if e.pressed_button.is_none() {
                                        let _ = hover.update(cx, |s, cx| {
                                            if s.dialog == Some(a)
                                                && !s.font_held
                                                && (s.highlight != i || s.font_preview.is_none())
                                            {
                                                s.highlight = i;
                                                s.preview_highlight(cx);
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                                .child(div().w(dp(17.)).when(
                                    name.as_ref() == selected.as_str(),
                                    |d| {
                                        d.child(icon(
                                            "check",
                                            15.,
                                            if on { 0xffffff } else { palette().text },
                                        ))
                                    },
                                ))
                                .child(div().w(relative(0.38)).truncate().child(title))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_size(dp(sample_size))
                                        .font(face.font(sample))
                                        .child(a.font_sample()),
                                )
                                .on_activate(move |e, w, cx| {
                                    let _ = view.update(cx, |s, cx| {
                                        if e.click_count() > 1 {
                                            s.choose_font(a, name.clone(), w, cx);
                                        } else {
                                            s.motion.stop();
                                            s.font_scroll = false;
                                            s.font_held = true;
                                            s.highlight = i;
                                            s.preview_highlight(cx);
                                            cx.notify();
                                        }
                                    });
                                });
                        }
                        if themes {
                            let index = options[i];
                            let (id, name) = text::SCHEMES[index];
                            line = line
                                .h(dp(36.))
                                .on_mouse_move({
                                    let hover = view.clone();
                                    move |e, _, cx| {
                                        if e.pressed_button.is_none() {
                                            let _ = hover.update(cx, |s, cx| {
                                                if s.dialog == Some(SyntaxTheme) && s.highlight != i
                                                {
                                                    s.highlight = i;
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    }
                                })
                                .child(div().w(dp(18.)).when(id == current, |d| {
                                    d.child(icon("check", 16., palette().text))
                                }))
                                .child(div().flex_1().truncate().child(name));
                            if let Some(sample) =
                                text::SAMPLES.get().and_then(|samples| samples.get(index))
                            {
                                let highlights = sample
                                    .spans
                                    .iter()
                                    .map(|(r, c)| {
                                        (
                                            r.clone(),
                                            HighlightStyle {
                                                color: Some(rgb(*c).into()),
                                                ..Default::default()
                                            },
                                        )
                                    })
                                    .collect::<Vec<_>>();
                                line = line.child(
                                    row()
                                        .w(px((width * 0.5).min(units(304.))))
                                        .h(dp(26.))
                                        .rounded_sm()
                                        .px_2()
                                        .bg(rgb(syntax_palette(sample.palette).bg))
                                        .text_color(rgb(sample.palette.fg))
                                        .font(face.font(family.clone()))
                                        .text_size(dp(sample_size))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(
                                            StyledText::new(text::SAMPLE)
                                                .with_highlights(highlights),
                                        ),
                                );
                            }
                            return line.on_activate(move |_, w, cx| {
                                let _ = view.update(cx, |s, cx| s.choose_scheme(index, w, cx));
                            });
                        }
                        if location {
                            let p = dirs.get(i).unwrap().clone();
                            return folder_actions(line, view.clone(), p.clone(), None)
                                .on_hover(prefetch::hover(view.clone(), p.clone(), None))
                                .child(folder_for(&places, &mounts, &p, 16.))
                                .child(div().flex_1().truncate().child(label(&p)))
                                .on_activate(move |ev, w, cx| {
                                    let _ = view.update(cx, |s, cx| {
                                        s.choose_dir(p.clone(), ev.modifiers().control, w, cx)
                                    });
                                });
                        }
                        let (act, enabled) = actions[i];
                        let (group, detail) = act.details();
                        let boundary = i > 0 && actions[i - 1].0.details().0 != group;
                        if query.is_empty() && boundary {
                            line = line.border_t_1().border_color(rgb(palette().line));
                        }
                        let fg = if on { 0xe3f6ff } else { palette().soft };
                        line = line
                            .when(!enabled, |d| d.opacity(0.43).cursor_default())
                            .child(
                                div()
                                    .w(text_dp(80.))
                                    .flex_shrink_0()
                                    .when(i == first || boundary || !query.is_empty(), |d| {
                                        d.child(small(group).text_color(rgb(fg)))
                                    }),
                            )
                            .child(icon(act.icon(), 15., fg))
                            .child(
                                col()
                                    .flex_1()
                                    .gap(px(2.))
                                    .child(div().truncate().child(marked(act.name(), &query, on)))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(text_dp(11.5))
                                            .text_color(rgb(fg))
                                            .child(marked(detail, &query, on)),
                                    ),
                            )
                            .when(!act.key().is_empty(), |d| d.child(cap(key_label(act))));
                        if enabled {
                            line = line.on_activate(move |_, w, cx| {
                                let _ = view.update(cx, |s, cx| {
                                    s.highlight = i;
                                    s.run(act, w, cx)
                                });
                            })
                        }
                        line
                    })
                    .collect()
            })
            .track_scroll(&self.menu_scroll)
            .size_full();
            panel = panel.child(
                div()
                    .relative()
                    .pl(dp(5.))
                    .py(dp(5.))
                    .h(px(
                        (height - units(if a.is_font() { 169. } else { 73. })).max(units(39.))
                    ))
                    .child(self.list_view(Surface::Picker, &self.menu_scroll, list, cx))
                    .child(Scrollbar::vertical(&self.menu_scroll)),
            );
        } else if location {
            panel = panel.child(
                div()
                    .h(px(height - units(73.)))
                    .p_4()
                    .when(!self.suggestions.pending(), |d| {
                        d.child(small("No matching folders"))
                    }),
            );
        } else {
            panel = panel.child(div().p_4().child(small(if a.is_font() {
                if self.families.is_none() {
                    "Loading fonts…"
                } else {
                    "No matching fonts"
                }
            } else if themes {
                "No matching themes"
            } else {
                "No matching commands"
            })))
        }
        let mut bottom = row()
            .border_t_1()
            .border_color(rgb(palette().line))
            .h(dp(32.))
            .justify_center()
            .gap_1();
        for (key, desc) in [
            ("↑ ↓", "Navigate"),
            (
                "Enter",
                if themes || a.is_font() {
                    "Apply"
                } else if location {
                    "Open"
                } else {
                    "Run"
                },
            ),
            ("Tab", "Expand"),
            ("Ctrl+Enter", "Other pane"),
            (
                "Esc",
                if self.picker_history.is_empty() {
                    "Dismiss"
                } else {
                    "Back"
                },
            ),
        ] {
            if (!location || width < units(535.)) && matches!(key, "Tab" | "Ctrl+Enter") {
                continue;
            }
            bottom = bottom
                .child(cap(key))
                .child(small(desc).text_size(text_dp(11.)).mr_2());
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .map(|d| effects::overlay(d, 0x00000021))
            .flex()
            .when(demo, |d| d.child(self.specimen(themes, demo_index, w)))
            .when(demo && !narrow, |d| {
                d.items_center().justify_end().pr(dp(22.))
            })
            .when(narrow, |d| d.items_end().justify_center().pb(dp(12.)))
            .when(!demo, |d| d.items_center().justify_center())
            .when(a.is_font(), |d| {
                d.on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                    if s.font_drag.is_some() && e.pressed_button == Some(MouseButton::Left) {
                        s.font_size_at(a, e.position.x, cx);
                    }
                }))
                .capture_any_mouse_up(cx.listener(|s, _, _, _| s.font_drag = None))
            })
            .child(panel.child(bottom))
    }
}

impl Browser {
    pub fn close_preview(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.code_guard(cx) {
            return;
        }
        self.code = None;
        if self.full {
            self.toggle_full(w, cx);
        }
        self.pinned = None;
        let tool = self.tools.inspect.take().map(|(k, _)| k);
        self.workspace.follow = None;
        self.inspector_dir = None;
        self.peek = None;
        self.resizing_preview = false;
        if self.preview_focus.is_focused(w) {
            if let Some(k) = tool.filter(|k| self.workspace.active_here(w, Item::Tool(*k))) {
                self.tools.focus(k, w, cx)
            } else {
                self.focus.focus(w, cx);
            }
        }
        cx.notify();
    }
    pub(crate) fn preview_entry(&self) -> Option<&Entry> {
        self.pinned
            .as_ref()
            .or_else(|| self.tools.inspect.as_ref().map(|(_, e)| e))
            .or_else(|| self.source_tab().previewed(&self.peek))
    }
    fn preview_fields(&self, e: &Entry) -> Vec<String> {
        let kind = if let Some(doc) = self.text.document() {
            format!(
                "{}{}",
                doc.language,
                if doc.partial { " (partial)" } else { "" }
            )
        } else {
            self.probes.kind(e)
        };
        let mut fields = vec![kind];
        if !e.dir {
            fields.push(e.bytes());
        }
        let date = e.date();
        if !date.is_empty() {
            fields.push(date);
        }
        fields
    }
    fn preview_meta(&self, e: &Entry, room: f32) -> Stateful<Div> {
        let mut fields = self.preview_fields(e);
        let hint = fields.join("\n");
        if room < 235. {
            fields.truncate(if e.dir { 1 } else { 2 });
        }
        row()
            .gap_3()
            .overflow_hidden()
            .children(fields.into_iter().map(small))
            .id("preview-meta")
            .max_w(dp(room.max(0.)))
            .mr_1()
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
    }
    fn inspect(&self, w: &Window, cx: &Context<Self>) -> Div {
        let mut panel = col()
            .track_focus(&self.preview_focus)
            .capture_any_mouse_down(cx.listener(|s, _, w, cx| {
                s.preview_focus.focus(w, cx);
                cx.notify();
            }))
            .w(px(self.inspect_width(w)))
            .h_full()
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(palette().line))
            .bg(Layer::Preview.paint(palette().bg));
        let t = self.source_tab();
        let entry = self.preview_entry().and_then(|e| self.archives.mapped(e));
        if !self.tiled(w) {
            panel = panel.child(self.preview_tabs(w, cx));
        }
        if self.code.is_some() {
            return self.code_panel(panel, w, cx);
        }
        if !self.settings.combine_toolbar {
            let parent = self
                .preview_entry()
                .and_then(|e| e.path.parent())
                .unwrap_or(&t.path);
            let mut bar = navigation().px_2().gap_2().child(
                small(parent.display().to_string())
                    .min_w_0()
                    .flex_1()
                    .text_ellipsis_start(),
            );
            if let Some(e) = entry {
                bar = bar.child(self.preview_meta(e, self.inspect_width(w) / units(1.) - 110.));
            }
            panel = panel.child(bar);
        }
        if entry.is_none()
            && let Some(message) = self.archives.preview_error()
        {
            return panel.child(
                div()
                    .p_3()
                    .text_color(rgb(palette().soft))
                    .child(message.to_owned()),
            );
        }
        if self.database.active() {
            return self.database_panel(panel, w, cx);
        }
        if let Some(folder) = &self.folder_preview {
            return self.folder_panel(panel, folder, w, cx);
        }
        if let Some(e) = entry {
            if let Some(doc) = self.text.document() {
                let spot = self.text.spot();
                if spot.is_none()
                    && matches!(
                        e.ext.as_str(),
                        "md" | "markdown" | "mdown" | "mkd" | "mkdn" | "mdx"
                    )
                {
                    let scroll = &self.text.markdown;
                    let body = gpui::component::text::TextView::markdown(
                        ("rendered-md", e.stamp as usize),
                        SharedString::from(doc.source.clone()),
                    )
                    .scrollable(false)
                    .selectable(true)
                    .link(|link, _| {
                        (link.url.starts_with("https://") || link.url.starts_with("http://"))
                            .then(|| link.clone())
                    })
                    .text_size(text_dp(14.))
                    .line_height(text_dp(22.))
                    .w_full();
                    let content = div()
                        .id("markdown-content")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .child(div().px_4().py_3().child(body));
                    return panel.child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.viewport(Surface::Code, Some(scroll), content, cx))
                            .child(Scrollbar::vertical(scroll).id("md-scroll")),
                    );
                }
                let preview_font = self.fonts().mono_font(w);
                let (size, line_height, gutter) = self.fonts().preview_metrics();
                let palette = syntax_palette(doc.palette);
                let widest = doc.widest;
                let selection = self.text.selection;
                let list = uniform_list("code", doc.lines.len(), move |range, _, _| {
                    range
                        .map(|i| {
                            let line = &doc.lines[i];
                            let mut highlights = vec![];
                            let mut add = |range: std::ops::Range<usize>, color: u32| {
                                let mut style = HighlightStyle {
                                    color: Some(rgb(color).into()),
                                    ..Default::default()
                                };
                                if let Some((a, b)) = selection {
                                    let (start, end) = (a.min(b), a.max(b));
                                    if i >= start.0 && i <= end.0 {
                                        let x = if i == start.0 {
                                            range.start.max(start.1)
                                        } else {
                                            range.start
                                        };
                                        let y = if i == end.0 {
                                            range.end.min(end.1)
                                        } else {
                                            range.end
                                        };
                                        if x < y {
                                            if x > range.start {
                                                highlights.push((range.start..x, style))
                                            }
                                            if y < range.end {
                                                highlights.push((y..range.end, style))
                                            }
                                            style.background_color = Some(rgb(0x126788).into());
                                            style.color = Some(rgb(0xffffff).into());
                                            highlights.push((x..y, style));
                                            return;
                                        }
                                    }
                                }
                                highlights.push((range, style));
                            };
                            if line.colors.is_empty() {
                                add(0..line.content.len(), palette.fg)
                            } else {
                                for (r, c) in &line.colors {
                                    add(r.clone(), *c)
                                }
                            }
                            highlights.sort_by_key(|(r, _)| r.start);
                            let text =
                                StyledText::new(line.content.clone()).with_highlights(highlights);
                            row()
                                .h(dp(line_height))
                                .whitespace_nowrap()
                                .child(
                                    div()
                                        .w(dp(gutter))
                                        .flex_shrink_0()
                                        .pr_2()
                                        .text_right()
                                        .text_color(rgb(palette.gutter))
                                        .child(
                                            (i + 1 + spot.map_or(0, |s| s.line_base)).to_string(),
                                        ),
                                )
                                .child(text)
                        })
                        .collect()
                })
                .with_width_from_item(widest)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(&self.text.scroll)
                .size_full();
                return panel.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .relative()
                        .font(preview_font)
                        .cursor(CursorStyle::IBeam)
                        .id("code-area")
                        .when(
                            !effects::translucent() || palette.bg != appearance::palette().bg,
                            |d| d.bg(rgb(palette.bg)),
                        )
                        .text_color(rgb(palette.fg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, e: &MouseDownEvent, w, cx| {
                                let pos = s.text_point(e.position, w);
                                if let Some(doc) = s.text.document() {
                                    s.text.selection = Some(if e.click_count > 1 {
                                        ((pos.0, 0), (pos.0, doc.lines[pos.0].content.len()))
                                    } else {
                                        (pos, pos)
                                    });
                                    cx.notify()
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                            if e.pressed_button == Some(MouseButton::Left)
                                && let Some((a, b)) = s.text.selection
                            {
                                let pos = s.text_point(e.position, w);
                                if b != pos {
                                    s.text.selection = Some((a, pos));
                                    cx.notify()
                                }
                            }
                        }))
                        .text_size(dp(size))
                        .line_height(dp(line_height))
                        .child(self.list_view(Surface::Code, &self.text.scroll, list, cx))
                        .child(Scrollbar::vertical(&self.text.scroll)),
                );
            }
            if thumbs::video(&e.ext) || media::audio(&e.ext) {
                return self.media_panel(panel, e, cx);
            }
            if model::supported(&e.ext) {
                return self.model_panel(panel, e, cx);
            }
            if media::paged(&e.ext) {
                return self.page_panel(panel, e, w, cx);
            }
            let visual = if let Some(t) = self.preview.get(e).or_else(|| self.thumbs.get(e)) {
                img(t)
                    .id(("preview-image", e.stamp as usize))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                self.file_icon(e, 74.)
            };
            panel = panel.child(
                row()
                    .min_h_0()
                    .justify_center()
                    .flex_1()
                    .overflow_hidden()
                    .p_2()
                    .child(visual),
            );
        }
        panel
    }
    fn format_row(
        &self,
        family: convert::Source,
        ext: &'static str,
        index: usize,
        active: bool,
    ) -> Stateful<Div> {
        let draft = Entry::draft(std::path::Path::new(""), &format!("output.{ext}"), false);
        row()
            .id(("target-format", index))
            .h(dp(28.))
            .px_2()
            .gap_2()
            .w_full()
            .rounded(dp(3.))
            .cursor_pointer()
            .when(active, |d| d.bg(self.tint()))
            .hover(|d| d.bg(rgb(palette().hover)))
            .child(self.file_icon(&draft, 16.))
            .child(div().flex_1().child(ext.to_ascii_uppercase()))
            .child(small(family.hint(ext)).truncate())
    }
    fn context_menu(&self, pos: Point<Pixels>, w: &Window, cx: &Context<Self>) -> Div {
        let family = self.format_source();
        let acts = if family.is_none() {
            self.menu_choices()
        } else {
            vec![]
        };
        let formats = self.format_choices();
        let n = acts.len() + formats.len();
        let active = self.highlight;
        let entity = cx.weak_entity();
        let color = self.accent();
        let progress = self.index_progress(cx);
        let foot = if progress.is_some() { units(76.) } else { 0. };
        let height = (n.max(1) as f32 * units(28.))
            .min((f32::from(content_bounds(w).size.height) - units(65.) - foot).max(0.));
        let x = f32::from(pos.x)
            .min(f32::from(content_bounds(w).size.width) - units(299.))
            .max(0.);
        let y = f32::from(pos.y)
            .min(f32::from(content_bounds(w).size.height) - height - units(52.) - foot)
            .max(0.);
        let mut body = col()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(dp(294.))
            .bg(effects::menu(palette().side))
            .border_1()
            .border_color(rgb(palette().line))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                row()
                    .h(dp(36.))
                    .border_b_1()
                    .border_color(rgb(palette().line))
                    .when(family.is_some(), |d| {
                        d.child(
                            button("formats-back")
                                .ml_1()
                                .size(dp(25.))
                                .child(icon("chevron-left", 16., palette().soft))
                                .on_activate(cx.listener(|s, _, w, cx| s.formats_back(w, cx))),
                        )
                    })
                    .child(
                        Input::new(&self.input)
                            .flex_1()
                            .min_w_0()
                            .prefix(icon("search", 14., palette().soft))
                            .appearance(false)
                            .cleanable(true),
                    ),
            );
        if n == 0 {
            body = body.child(
                small(if family.is_some() {
                    "No matching formats"
                } else {
                    "No matching actions"
                })
                .m_2(),
            )
        } else if let Some(family) = family {
            let list = uniform_list("context-targets", n, move |range, _, cx| {
                entity
                    .update(cx, |s, cx| {
                        range
                            .map(|i| {
                                let ext = formats[i];
                                s.format_row(family, ext, i, i == active).on_activate(
                                    cx.listener(move |s, _, w, cx| s.submit_format(ext, w, cx)),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .track_scroll(&self.menu_scroll)
            .size_full();
            body = body.child(div().m_1().h(px(height)).child(self.list_view(
                Surface::Picker,
                &self.menu_scroll,
                list,
                cx,
            )));
        } else {
            let list = uniform_list("context-actions", n, move |range, _, _| {
                range
                    .map(|j| {
                        let entry = acts[j].clone();
                        let warning = entry.warning;
                        let view = entity.clone();
                        row()
                            .h(dp(28.))
                            .px_2()
                            .gap_2()
                            .w(dp(280.))
                            .rounded(dp(3.))
                            .when(j == active && warning.is_none(), |d| {
                                d.bg(rgb(color)).text_color(rgb(0xffffff))
                            })
                            .id(("action", j))
                            .when(warning.is_none(), |d| {
                                d.cursor_pointer()
                                    .hover(|d| d.bg(rgb(color)).text_color(rgb(0xffffff)))
                            })
                            .when(warning.is_some(), |d| d.text_color(rgb(palette().soft)))
                            .child(icon(
                                entry.icon,
                                14.,
                                if j == active && warning.is_none() {
                                    palette().text
                                } else if entry.danger {
                                    if palette().light { 0xb63c31 } else { 0xff897a }
                                } else {
                                    palette().soft
                                },
                            ))
                            .child(div().flex_1().truncate().child(entry.title.clone()))
                            .when(entry.file == Some(ConvertFiles), |d| {
                                d.child(icon("chevron-right", 15., palette().soft))
                            })
                            .when_some(entry.file.filter(|a| !a.key().is_empty()), |d, a| {
                                d.child(cap(key_label(a)))
                            })
                            .when_some(warning, |d, hint| {
                                d.child(icon(
                                    "alert",
                                    14.,
                                    if palette().light { 0xad6400 } else { 0xe1ad63 },
                                ))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                                })
                            })
                            .when(warning.is_none(), |d| {
                                d.on_activate(move |_, w, cx| {
                                    let _ = view.update(cx, |s, cx| entry.submit(s, w, cx));
                                })
                            })
                    })
                    .collect()
            })
            .track_scroll(&self.menu_scroll)
            .size_full();
            body = body.child(div().m_1().h(px(height)).child(self.list_view(
                Surface::Picker,
                &self.menu_scroll,
                list,
                cx,
            )));
        }
        effects::overlay(div().absolute().inset_0().occlude(), 0).child(body.children(progress))
    }
}

// A colored tab and front face stay legible independently of the row selection.
impl steam::Steam {
    fn icon(&self, game: &steam::Game, size: f32) -> AnyElement {
        use gpui::StyledImage;
        self.image(game)
            .size(dp(size))
            .flex_shrink_0()
            .with_loading(move || place_icon("disc", size))
            .with_fallback(move || place_icon("disc", size))
            .into_any_element()
    }
}
impl Browser {
    pub fn folder_action(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let cols = if self.folder_preview.is_some() {
            self.columns(w, PREVIEW)
        } else {
            return false;
        };
        if key == "f5" {
            self.reload_folder(PREVIEW, cx);
            return true;
        }
        if m.control && self.zoom_key(PREVIEW, key, w, cx) {
            return true;
        }
        if self.cross_split(PREVIEW, key, m, w, cx) {
            return true;
        }
        let Some(t) = self.folder_preview.as_mut() else {
            return false;
        };
        match key {
            "tab" => self.focus.focus(w, cx),
            "space" => self.close_preview(w, cx),
            "a" if m.control => {
                t.selection = t.ids.iter().map(|&i| t.data[i].path.clone()).collect()
            }
            "c" | "x" if m.control && !t.selection.is_empty() => {
                self.clipboard = Some((t.selection.iter().cloned().collect(), key == "x"));
                self.message = format!("{} ready to transfer", t.selection.len());
            }
            "v" if m.control && !self.busy => {
                if let Some((items, cut)) = self.clipboard.clone() {
                    let path = t.path.clone();
                    self.operate(Operation::Paste(items, path, cut), cx);
                }
            }
            "up" | "down" | "left" | "right" | "home" | "end" if !t.ids.is_empty() => {
                let j = match key {
                    "home" => 0,
                    "end" => t.ids.len() - 1,
                    "left" => t.cursor.unwrap_or(0).saturating_sub(1),
                    "up" => t.cursor.unwrap_or(0).saturating_sub(cols),
                    "down" => t.cursor.map_or(0, |i| (i + cols).min(t.ids.len() - 1)),
                    _ => t.cursor.map_or(0, |i| (i + 1).min(t.ids.len() - 1)),
                };
                t.pick(j, m.control, m.shift);
                self.reveal_in(PREVIEW, j, w);
            }
            "enter" if t.cursor.is_some() => {
                let e = t.entry(t.cursor.unwrap()).clone();
                self.pinned = Some(e);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn folder_panel(&self, panel: Div, t: &Tab, w: &Window, cx: &Context<Self>) -> Div {
        let n = t.ids.len();
        let area = folder_actions(
            self.file_area(col().flex_1(), PREVIEW, w, &cx.entity()),
            cx.weak_entity(),
            t.path.clone(),
            None,
        );
        let status = if let Some(err) = &t.error {
            err.clone()
        } else if t.loading {
            "Loading…".into()
        } else if t.selection.is_empty() {
            format!("{n} items")
        } else {
            format!("{} selected", t.selection.len())
        };
        panel
            .map(|d| {
                drag::target(
                    d,
                    cx.weak_entity(),
                    Destination::Folder(t.path.clone()),
                    self.tint(),
                )
            })
            .child(area)
            .child(
                footer()
                    .px_2()
                    .gap_2()
                    .when(self.preview_focus.is_focused(w), |d| d.bg(self.tint()))
                    .child(small(status).flex_1())
                    .children(
                        [
                            ("copy", "Copy from preview", "c", !t.selection.is_empty()),
                            (
                                "clipboard-paste",
                                "Paste into preview",
                                "v",
                                self.clipboard.is_some(),
                            ),
                        ]
                        .map(|(ic, title, key, on)| {
                            button(("preview-action", key.as_bytes()[0] as usize))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(title).build(w, cx)
                                })
                                .child(icon(
                                    ic,
                                    15.,
                                    if on { palette().text } else { palette().soft },
                                ))
                                .when(on, |d| {
                                    d.on_activate(cx.listener(move |s, _, w, cx| {
                                        s.folder_action(
                                            key,
                                            Modifiers {
                                                control: true,
                                                ..Default::default()
                                            },
                                            w,
                                            cx,
                                        );
                                    }))
                                })
                        }),
                    ),
            )
    }
}
impl Browser {
    fn model_panel(&self, panel: Div, e: &Entry, cx: &Context<Self>) -> Div {
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let visual = if let Some(im) = self.model.frame.clone().or_else(|| self.thumbs.get(e)) {
            img(im)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            self.file_icon(e, 64.)
        };
        let stage = row()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .justify_center()
            .bg(rgb(0x101416))
            .cursor(CursorStyle::OpenHand)
            .child(
                canvas(move |area, _, _| measure.set(area), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(visual)
            .on_scroll(cx.listener(|s, ev: &ScrollEvent, _, cx| {
                let amount = f32::from(ev.delta.pixel_delta(dp(38.)).y);
                s.model.zoom((amount * 0.004).clamp(-0.25, 0.25).exp(), cx);
                cx.stop_propagation()
            }))
            .on_pinch(cx.listener(|s, ev: &PinchEvent, _, cx| {
                if ev.phase == TouchPhase::Moved {
                    s.model.zoom(1. + ev.delta, cx);
                }
                cx.stop_propagation()
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        s.model.reset(cx)
                    } else {
                        s.model.drag = Some(e.position)
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.model.drag = None),
            )
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                s.model.pointer(e, bounds.get(), cx)
            }));
        let info = if self.model.failed {
            "Preview unavailable".into()
        } else if self.model.count() > 0 {
            format!("{} triangles", self.model.count())
        } else {
            String::new()
        };
        panel.child(stage).child(
            footer()
                .px_2()
                .gap_1()
                .child(small(info).flex_1().truncate())
                .children(
                    [
                        ("minus", "Zoom out", 0.8),
                        ("refresh", "Reset view", 0.),
                        ("plus", "Zoom in", 1.25),
                    ]
                    .map(|(name, label, factor)| {
                        button(name)
                            .child(icon(name, 15., palette().soft))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(label).build(w, cx)
                            })
                            .on_activate(cx.listener(move |s, _, _, cx| {
                                if factor == 0. {
                                    s.model.reset(cx)
                                } else {
                                    s.model.zoom(factor, cx)
                                }
                            }))
                    }),
                ),
        )
    }
    fn page_panel(&self, panel: Div, e: &Entry, w: &Window, cx: &Context<Self>) -> Div {
        let page = self.media.page();
        let total = self.media.pages;
        let handle = &self.media.scroll;
        let width = (self.inspect_width(w) - units(20.)).max(80.);
        let height = (width * self.media.aspect).round();
        let entry = e.clone();
        let view = cx.weak_entity();
        let list = uniform_list(
            "document-pages",
            total.max(1) as usize,
            move |range, _, cx| {
                let Some(view) = view.upgrade() else {
                    return vec![];
                };
                let s = view.read(cx);
                let end = range.end;
                let rows = range
                    .map(|index| {
                        let number = index as u32 + 1;
                        let image = s
                            .preview
                            .page(&entry, number)
                            .or_else(|| (number == 1).then(|| s.thumbs.get(&entry)).flatten());
                        let content = match image {
                            Some(im) => img(im)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None if s.media.failed || s.preview.failed(&entry, number) => {
                                small("Page unavailable").into_any_element()
                            }
                            None => small(format!("{number}")).into_any_element(),
                        };
                        row()
                            .w_full()
                            .justify_center()
                            .h(px(height + units(10.)))
                            .pt(dp(10.))
                            .child(
                                row()
                                    .justify_center()
                                    .w(px(width))
                                    .h(px(height))
                                    .bg(rgb(palette().side))
                                    .child(content),
                            )
                    })
                    .collect::<Vec<_>>();
                // Only speculate once the visible pages have joined the queue.
                if end > 0 && end < total as usize && end >= page as usize {
                    s.preview.page(&entry, end as u32 + 1);
                }
                rows
            },
        )
        .with_width_from_item(Some(page as usize - 1))
        .track_scroll(handle)
        .size_full();
        let nav = |next: bool| {
            let enabled = if next { page < total } else { page > 1 };
            let glyph = if next {
                "chevron-right"
            } else {
                "chevron-left"
            };
            button(glyph)
                .child(icon(
                    glyph,
                    17.,
                    if enabled {
                        palette().text
                    } else {
                        palette().line
                    },
                ))
                .when(enabled, |d| {
                    d.on_activate(cx.listener(move |s, _, _, cx| {
                        s.media.turn(next);
                        cx.notify()
                    }))
                })
        };
        panel
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.list_view(Surface::Pages, handle, list, cx))
                    .child(Scrollbar::vertical(handle).id("document-scroll")),
            )
            .child(
                footer()
                    .gap_1()
                    .px_2()
                    .justify_center()
                    .child(nav(false))
                    .child(small(if total > 0 {
                        format!("{page} / {total}")
                    } else {
                        String::new()
                    }))
                    .child(nav(true)),
            )
    }
    fn media_panel(&self, panel: Div, e: &Entry, cx: &Context<Self>) -> Div {
        use video::Control;
        let p = &self.player;
        let audio = media::audio(&e.ext);
        let duration = if p.duration > 0. {
            p.duration
        } else {
            self.media.duration
        };
        let playing = p.path.is_some() && !p.paused;
        let frame = p
            .frame
            .clone()
            .or_else(|| self.preview.get(e))
            .or_else(|| self.thumbs.get(e));
        let visual = frame
            .map(|f| {
                img(f)
                    .size_full()
                    .object_fit(if audio {
                        ObjectFit::Fill
                    } else {
                        ObjectFit::Contain
                    })
                    .into_any_element()
            })
            .unwrap_or_else(|| self.file_icon(e, 72.));
        let time = |secs: f64| format!("{}:{:02}", secs as usize / 60, secs as usize % 60);
        let progress = if duration > 0. {
            (p.time / duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        let toggle = |cmd| {
            let path = e.path.clone();
            cx.listener(move |s, _: &ClickEvent, _, cx| s.player.control(path.clone(), cmd, cx))
        };
        let measure = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let bounds_video = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let seek = |bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>| {
            let path = e.path.clone();
            cx.listener(move |s, ev: &ClickEvent, _, cx| {
                let area = bounds.get();
                if duration > 0. && area.size.width > px(0.) {
                    let pos = (f32::from(ev.position().x - area.origin.x)
                        / f32::from(area.size.width))
                    .clamp(0., 1.);
                    s.player
                        .control(path.clone(), Control::Seek(pos as f64 * duration), cx);
                }
            })
        };
        let wave_seek = seek(measure.clone());
        let bar_seek = seek(bounds_video.clone());
        let video = if audio {
            col()
                .id("audio-preview")
                .flex_1()
                .min_h_0()
                .justify_center()
                .gap_3()
                .px_3()
                .child(
                    small(e.name.clone())
                        .truncate()
                        .text_color(rgb(palette().text)),
                )
                .child(small(self.media.detail.clone()).truncate())
                .child(
                    row()
                        .relative()
                        .h(dp(148.))
                        .w_full()
                        .cursor_pointer()
                        .child(
                            canvas(move |area, _, _| measure.set(area), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                        .child(visual)
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .h_full()
                                .w(relative(progress))
                                .bg(rgba(0x7bd9ff16))
                                .border_r_1()
                                .border_color(rgb(palette().text)),
                        )
                        .id("audio-seek")
                        .on_activate(wave_seek),
                )
        } else {
            row()
                .relative()
                .flex_1()
                .min_h_0()
                .justify_center()
                .overflow_hidden()
                .bg(rgb(0x0b0c0d))
                .cursor_pointer()
                .child(visual)
                .when(!playing, |d| {
                    d.child(
                        row()
                            .absolute()
                            .size(dp(48.))
                            .rounded_full()
                            .bg(rgba(0x090a0cce))
                            .justify_center()
                            .child(icon("play", 30., 0xffffff)),
                    )
                })
                .id("video-toggle")
                .on_activate(toggle(Control::Play))
        };
        panel
            .child(video)
            .when_some(p.error.clone(), |d, err| d.child(small(err).px_2().py_1()))
            .child(
                row()
                    .id("video-seek")
                    .relative()
                    .map(|d| {
                        d.child(
                            canvas(move |area, _, _| bounds_video.set(area), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                    })
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Back / forward 5s    J / L")
                            .build(w, cx)
                    })
                    .h(dp(14.))
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .h(dp(4.))
                            .bg(rgb(palette().line))
                            .child(div().h_full().w(relative(progress)).bg(rgb(self.accent()))),
                    )
                    .on_activate(bar_seek),
            )
            .child(
                footer()
                    .px_2()
                    .gap_2()
                    .child(
                        button("play")
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Play / pause    K")
                                    .build(w, cx)
                            })
                            .child(icon(
                                if playing { "pause" } else { "play" },
                                17.,
                                palette().text,
                            ))
                            .on_activate(toggle(Control::Play)),
                    )
                    .when_else(
                        duration > 0.,
                        |d| {
                            d.child(
                                small(format!("{} / {}", time(p.time), time(duration))).flex_1(),
                            )
                        },
                        |d| d.child(div().flex_1()),
                    )
                    .child(
                        button("mute")
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Mute    M").build(w, cx)
                            })
                            .child(icon(
                                if p.muted { "volume-off" } else { "volume-high" },
                                16.,
                                palette().text,
                            ))
                            .on_activate(toggle(Control::Mute)),
                    ),
            )
    }
}

pub struct Section<'a> {
    key: &'static str,
    start: usize,
    end: usize,
    pub handle: &'a UniformListScrollHandle,
}
impl Browser {
    pub fn sticky_count(&self, i: usize) -> usize {
        let t = self.display_tab(i);
        if self.settings.pin_mode != PinMode::Sticky || !t.filter.is_empty() {
            return 0;
        }
        t.ids
            .partition_point(|&id| t.pins.folder(t.by_id(id)) && t.pins.contains(&t.by_id(id).path))
    }
    pub fn sections(&self, i: usize, w: &Window) -> (Vec<Section<'_>>, FolderLayout, f32) {
        let t = self.display_tab(i);
        let n = t.ids.len();
        let mut sections = Vec::with_capacity(3);
        let terminal = if !self.workspace.custom() && !self.full && self.dock.visible {
            self.dock.height(w)
        } else {
            0.
        };
        let available = self
            .workspace
            .rect(
                w,
                if i == PREVIEW {
                    Item::Preview
                } else {
                    Item::Files(i)
                },
            )
            .map_or_else(
                || f32::from(content_bounds(w).size.height) - terminal,
                |r| r.h,
            )
            - if i == PREVIEW {
                units(if self.settings.combine_toolbar {
                    64.
                } else {
                    94.
                })
            } else if self.combined(i, w) {
                units(35.)
            } else {
                units(65.)
            };
        let dirs = if t.filter.is_empty() {
            t.ids.partition_point(|&id| t.pins.folder(t.by_id(id)))
        } else {
            0
        };
        let layout = match self.settings.folder_layout {
            _ if t.grid || !t.filter.is_empty() => FolderLayout::None,
            // Measure the unsplit list, so the split cannot change its own threshold.
            _ if self.settings.split_on_overflow
                && (dirs == 0 || dirs == n || n as f32 * self.row_height(i) <= available) =>
            {
                FolderLayout::None
            }
            layout => layout.resolve(self.pane_width(w, i) / units(1.), available / units(1.)),
        };
        let pins = self.sticky_count(i);
        // A pane containing only pins can use the entire scroll area.
        let first_end = if layout == FolderLayout::None {
            n
        } else {
            dirs
        };
        let start = if pins > 0 && pins < first_end {
            sections.push(Section {
                key: "pins",
                start: 0,
                end: pins,
                handle: &t.pin_scroll,
            });
            pins
        } else {
            0
        };
        if layout != FolderLayout::None {
            sections.push(Section {
                key: "directories",
                start,
                end: dirs,
                handle: &t.scroll,
            });
            sections.push(Section {
                key: "documents",
                start: dirs,
                end: n,
                handle: &t.file_scroll,
            });
        } else if n > 0 {
            sections.push(Section {
                key: "files",
                start,
                end: n,
                handle: &t.scroll,
            });
        }
        (sections, layout, available - 1.)
    }
    pub(crate) fn reload_folder(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(t) = self.view_tab_mut(i) else {
            return;
        };
        if t.access == admin::Access::Requesting {
            return;
        }
        crate::git::invalidate(&t.path);
        t.refreshing = Some(t.path.clone());
        if t.access == admin::Access::Listing {
            self.request_access(i, cx)
        } else {
            self.load_target((i != PREVIEW).then_some(i), true, cx)
        }
    }

    // Use actual screen coordinates: the two lists can scroll independently,
    // and a sticky pin group has its own origin and offset on the left.
    pub(crate) fn cross_split(
        &mut self,
        i: usize,
        key: &str,
        m: Modifiers,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(key, "left" | "right") {
            return false;
        }
        let (sections, layout, _) = self.sections(i, w);
        if layout != FolderLayout::Vertical {
            return false;
        }
        let right = key == "right";
        let height = self.row_height(i);
        let t = self.view_tab(i);
        let current = t.cursor.filter(|_| !t.selection.is_empty());
        let mut y = None;
        if let Some(j) = current
            && let Some(source) = sections.iter().find(|s| (s.start..s.end).contains(&j))
        {
            if (source.key == "documents") == right {
                return true;
            }
            let h = source.handle.0.borrow().base_handle.clone();
            let top = f32::from(h.bounds().origin.y);
            let bottom = top + f32::from(h.bounds().size.height);
            y = Some(
                (top + f32::from(h.offset().y) + (j - source.start) as f32 * height + height * 0.5)
                    .clamp(top, bottom.max(top)),
            );
        }
        let target = sections
            .iter()
            .filter(|s| (s.key == "documents") == right && s.start < s.end)
            .map(|s| {
                let h = s.handle.0.borrow().base_handle.clone();
                let top = f32::from(h.bounds().origin.y);
                let extent = f32::from(h.bounds().size.height);
                let pos = y.unwrap_or(top + height * 0.5);
                let local = (pos - top).clamp(0., (extent - 0.01).max(0.));
                let row = ((local - f32::from(h.offset().y)) / height).floor() as usize;
                ((pos - top - local).abs(), (s.start + row).min(s.end - 1))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, j)) = target {
            self.motion.stop();
            self.view_tab_mut(i).unwrap().pick(j, m.control, m.shift);
            self.reveal_in(i, j, w);
            cx.notify();
        }
        true
    }
    pub fn reveal(&self, j: usize, w: &Window) {
        self.reveal_in(self.active, j, w)
    }
    fn reveal_in(&self, i: usize, j: usize, w: &Window) {
        for section in self.sections(i, w).0 {
            if (section.start..section.end).contains(&j) {
                section.handle.scroll_to_item(
                    (j - section.start) / self.columns(w, i),
                    ScrollStrategy::Nearest,
                );
                break;
            }
        }
    }
}
impl Browser {
    pub fn toggle_full(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .workspace
            .full_window
            .or_else(|| self.workspace.owner(Item::Preview))
            && id != w.window_handle().window_id()
        {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(handle) = cx.windows().into_iter().find(|h| h.window_id() == id) {
                    let _ = handle.update(cx, |_, w, cx| {
                        w.activate_window();
                        let _ = view.update(cx, |s, cx| s.toggle_full(w, cx));
                    });
                }
            });
            return;
        }
        if !self.full {
            if self.preview_entry().is_none() {
                return;
            }
            self.inspector_dir = Some(self.source_tab().path.clone());
            self.restore_full = !w.is_fullscreen();
            self.focus.focus(w, cx);
        } else {
            if let Some((k, _)) = &self.tools.inspect
                && self.workspace.active_here(w, Item::Tool(*k))
            {
                self.tools.focus(*k, w, cx)
            } else {
                self.preview_focus.focus(w, cx);
            }
        }
        if self.restore_full {
            w.toggle_fullscreen()
        }
        self.strip_visible = false;
        self.full = !self.full;
        self.workspace.full_window = self.full.then(|| w.window_handle().window_id());
        cx.notify()
    }
    pub(crate) fn preview_index(&self) -> usize {
        let t = self.source_tab();
        self.pinned
            .as_ref()
            .and_then(|p| t.ids.iter().position(|&id| t.data[id].path == p.path))
            .or_else(|| self.peek.as_ref().map(|(j, _)| *j))
            .or(t.cursor)
            .unwrap_or(0)
    }
    pub(crate) fn show_index(&mut self, j: usize, cx: &mut Context<Self>) {
        if self.code.is_some() || j >= self.source_tab().ids.len() {
            return;
        }
        if self.pinned.is_some() {
            self.pinned = Some(self.source_tab().entry(j).clone())
        } else {
            self.panes[self.workspace.follow.unwrap_or(self.active)]
                .tab_mut()
                .pick(j, false, false)
        }
        cx.notify()
    }
    pub fn cycle(&mut self, step: isize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((cursor, n)) = self.tools.result_position() {
            if n > 0 {
                self.show_result(
                    (cursor as isize + step).rem_euclid(n as isize) as usize,
                    w,
                    cx,
                );
            }
            return;
        }
        let n = self.source_tab().ids.len();
        if n == 0 {
            return;
        }
        let current = self.preview_index();
        let media = self
            .pinned
            .as_ref()
            .or_else(|| self.source_tab().previewed(&self.peek))
            .is_some_and(|e| thumbs::format(&e.ext).is_some());
        for k in 1..=n {
            let j = (current as isize + step * k as isize).rem_euclid(n as isize) as usize;
            if !media || thumbs::format(&self.source_tab().entry(j).ext).is_some() {
                self.show_index(j, cx);
                return;
            }
        }
    }
    fn carousel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let (current, n) = self
            .tools
            .result_position()
            .unwrap_or_else(|| (self.preview_index(), self.source_tab().ids.len()));
        let count = ((f32::from(content_bounds(w).size.width) - units(100.)) / units(72.)) as usize;
        let start = current
            .saturating_sub(count / 2)
            .min(n.saturating_sub(count));
        let arrow = |step: isize, name| {
            button(name)
                .child(icon(name, 18., palette().text))
                .on_activate(cx.listener(move |s, _, w, cx| s.cycle(step, w, cx)))
        };
        row()
            .absolute()
            .bottom(dp(48.))
            .w_full()
            .justify_center()
            .child(
                row()
                    .occlude()
                    .rounded(dp(7.))
                    .bg(rgba(0x16191af5))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .p_1()
                    .gap_1()
                    .child(arrow(-1, "chevron-left"))
                    .child(
                        self.viewport(
                            Surface::Carousel,
                            None,
                            row()
                                .gap_1()
                                .children((start..(start + count).min(n)).map(|j| {
                                    let result = self.tools.result_entry(j);
                                    let e = result
                                        .as_ref()
                                        .unwrap_or_else(|| self.source_tab().entry(j));
                                    let visual = self
                                        .thumbs
                                        .tile(e, self.archives.member(&e.path))
                                        .map(|im| {
                                            img(im)
                                                .size_full()
                                                .object_fit(ObjectFit::Contain)
                                                .into_any_element()
                                        })
                                        .unwrap_or_else(|| self.file_icon(e, 28.));
                                    let title = e.name.clone();
                                    row()
                                        .id(("carousel", j))
                                        .tooltip(move |w, cx| {
                                            gpui::component::tooltip::Tooltip::new(title.clone())
                                                .build(w, cx)
                                        })
                                        .w(dp(68.))
                                        .h(dp(58.))
                                        .justify_center()
                                        .rounded(dp(4.))
                                        .border_2()
                                        .border_color(if j == current {
                                            rgb(self.accent())
                                        } else {
                                            rgb(palette().bar)
                                        })
                                        .hover(|d| d.bg(rgb(palette().hover)))
                                        .child(visual)
                                        .on_activate(cx.listener(move |s, _, w, cx| {
                                            if s.tools.inspect.is_some() {
                                                s.show_result(j, w, cx)
                                            } else {
                                                s.show_index(j, cx)
                                            }
                                        }))
                                })),
                            cx,
                        ),
                    )
                    .child(arrow(1, "chevron-right")),
            )
    }
}

impl Browser {
    fn text_point(&self, at: Point<Pixels>, w: &Window) -> text::Position {
        let Some(doc) = self.text.document() else {
            return (0, 0);
        };
        let h = self.text.scroll.0.borrow().base_handle.clone();
        let (size, line_height, gutter) = self.fonts().preview_metrics();
        let origin = h.bounds().origin + h.offset();
        let i =
            ((f32::from(at.y - origin.y) / units(line_height)) as usize).min(doc.lines.len() - 1);
        let content = &doc.lines[i].content;
        let mut run = w.text_style().to_run(content.len());
        run.font = self.fonts().mono_font(w);
        let line = w
            .text_system()
            .shape_line(content.clone().into(), dp(size), &[run], None);
        (i, line.closest_index_for_x(at.x - origin.x - dp(gutter)))
    }
}
impl Browser {
    fn git_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let t = self.tab();
        let repo = t.git.as_ref();
        let mut panel = col()
            .w(px(
                (f32::from(content_bounds(w).size.width) - 40.).min(units(810.))
            ))
            .h(px(
                (f32::from(content_bounds(w).size.height) - 54.).min(units(565.))
            ))
            .bg(effects::menu(palette().side))
            .border_1()
            .border_color(rgb(palette().line))
            .shadow_lg()
            .rounded(dp(8.))
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                strip()
                    .px_3()
                    .gap_2()
                    .child(icon("source-branch", 17., 0x86d6ad))
                    .child(div().child(repo.map_or("Git".into(), |g| g.branch.clone())))
                    .child(
                        small(
                            repo.map_or(String::new(), |g| format!("{}   {}", g.upstream, g.ahead)),
                        )
                        .flex_1(),
                    )
                    .child(
                        button("git-refresh")
                            .child(icon("refresh-cw", 15., palette().text))
                            .on_activate(
                                cx.listener(|s, _, _, cx| s.refresh_git(s.active, true, cx)),
                            ),
                    )
                    .child(
                        button("close-git")
                            .child(icon("x", 15., palette().text))
                            .on_activate(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            )
            .child(
                navigation().gap_1().px_2().children(
                    ["Changes", "File history", "History", "Worktrees"]
                        .into_iter()
                        .enumerate()
                        .map(|(page, name)| {
                            let enabled = page != 1 || t.inspected().is_some();
                            view_tab(
                                ("git-page", page),
                                name,
                                ["source-commit", "file-text", "history", "source-branch"][page],
                                self.git_page == page,
                            )
                            .h_full()
                            .when(!enabled, |d| d.opacity(0.4))
                            .when(enabled, |d| {
                                d.on_activate(cx.listener(move |s, _, _, cx| {
                                    s.git_page = page;
                                    s.refresh_git(s.active, true, cx);
                                    cx.notify()
                                }))
                            })
                        }),
                ),
            );
        let mut body = col()
            .id(("git-scroll", self.git_page))
            .track_scroll(&self.scrolls.git[self.git_page])
            .p_2()
            .flex_1()
            .overflow_y_scroll();
        if self.git_wait {
            body = body.child(small("Reading repository…"))
        } else if let Some(g) = repo {
            let line = |j: usize| {
                row()
                    .id(("git-row", j))
                    .px_2()
                    .h(dp(32.))
                    .flex_shrink_0()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(palette().line))
                    .hover(|d| d.bg(rgb(palette().hover)))
            };
            match self.git_page {
                0 => {
                    if g.changes.is_empty() {
                        body = body.child(small("Working tree clean").p_2())
                    }
                    for (j, (p, state)) in g.changes.iter().take(1000).enumerate() {
                        let dst = p.clone();
                        body = body.child(
                            line(j)
                                .cursor_pointer()
                                .child(
                                    small(state.label())
                                        .text_color(rgb(state.color()))
                                        .w(dp(130.)),
                                )
                                .child(div().flex_1().truncate().child(
                                    p.strip_prefix(&g.root).unwrap_or(p).display().to_string(),
                                ))
                                .on_activate(cx.listener(move |s, _, w, cx| {
                                    s.dismiss(w, cx);
                                    if let Some(parent) = dst.parent() {
                                        s.go(parent.to_owned(), true, cx);
                                        s.tab_mut().selection = HashSet::from([dst.clone()]);
                                    }
                                })),
                        );
                    }
                    if g.changes.len() > 1000 {
                        body = body.child(small("Showing the first 1,000 changes"))
                    }
                }
                1 | 2 => {
                    if let Some(p) = &g.scope {
                        body = body.child(small(p.display().to_string()).p_2())
                    }
                    if g.history_failed {
                        body = body.child(small("Could not read history. Refresh to retry.").p_2())
                    } else if g.history.is_empty() {
                        body = body.child(
                            small(if g.scope.is_some() {
                                "No commits for this path"
                            } else {
                                "No commits yet"
                            })
                            .p_2(),
                        )
                    }
                    for (j, commit) in g.history.iter().enumerate() {
                        let id = commit.id.clone();
                        body = body.child(
                            line(j)
                                .cursor_pointer()
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new("Copy full commit ID")
                                        .build(w, cx)
                                })
                                .child(
                                    small(commit.short.clone())
                                        .font(self.fonts().mono_font(w))
                                        .text_color(rgb(0x87c5ef))
                                        .w(dp(82.)),
                                )
                                .child(div().truncate().flex_1().child(commit.title.clone()))
                                .child(small(commit.author.clone()).w(dp(124.)))
                                .child(small(commit.when.clone()).w(dp(110.)))
                                .on_activate(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(id.clone()))
                                }),
                        );
                    }
                }
                _ => {
                    for (j, (path, branch)) in g.worktrees.iter().enumerate() {
                        let dst = path.clone();
                        body = body.child(
                            line(j)
                                .cursor_pointer()
                                .map(|d| folder_actions(d, cx.weak_entity(), path.clone(), None))
                                .child(icon("source-repository", 15., palette().soft))
                                .child(div().w(dp(156.)).truncate().child(branch.clone()))
                                .child(small(path.display().to_string()).flex_1())
                                .on_activate(cx.listener(move |s, _, w, cx| {
                                    s.dismiss(w, cx);
                                    s.new_tab(dst.clone(), cx)
                                })),
                        );
                    }
                }
            }
            panel = panel
                .child(self.viewport(
                    Surface::Git(self.git_page),
                    Some(&self.scrolls.git[self.git_page]),
                    body,
                    cx,
                ))
                .child(
                    footer()
                        .px_3()
                        .child(small(g.summary()).truncate().flex_1())
                        .child(folder_actions(
                            small(g.root.display().to_string()).max_w(dp(270.)),
                            cx.weak_entity(),
                            g.root.clone(),
                            None,
                        )),
                );
            return div()
                .absolute()
                .inset_0()
                .occlude()
                .map(|d| effects::overlay(d, 0))
                .flex()
                .items_center()
                .justify_center()
                .child(panel);
        } else {
            body = body.child(small("No Git repository available here").p_2())
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .map(|d| effects::overlay(d, 0))
            .flex()
            .items_center()
            .justify_center()
            .child(panel.child(self.viewport(
                Surface::Git(self.git_page),
                Some(&self.scrolls.git[self.git_page]),
                body,
                cx,
            )))
    }
}

impl Browser {
    pub fn edit_undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if ed.working || self.busy {
            return;
        }
        if redo {
            if let Some(op) = ed.redo.pop() {
                ed.edits.push(op)
            } else {
                return;
            }
        } else if let Some(op) = ed.edits.pop() {
            ed.redo.push(op)
        } else {
            return;
        }
        self.render_edit(cx)
    }
    pub fn edit_as(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if self.busy {
            return;
        }
        ed.saving_as = true;
        ed.discard = false;
        ed.error.clear();
        let name = format!(
            "{} - edited.{}",
            ed.entry
                .path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy(),
            ed.entry.ext
        );
        ed.filename.update(cx, |input, cx| {
            input.set_value(name, w, cx);
            input.focus(w, cx);
            input.select_all(w, cx)
        });
        cx.notify()
    }
    pub fn browse_image(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(ed) = self.editor.as_ref().filter(|ed| ed.saving_as) {
            let base = ed
                .entry
                .path
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(home);
            self.choose_save_path(ed.filename.clone(), &base, w, cx);
        }
    }
    fn edit_surface(&self, w: &Window, cx: &Context<Self>) -> Div {
        use editor::{Edit, Tool};
        let ed = self.editor.as_ref().unwrap();
        let mut header = strip()
            .pl(px(units(8.) + chrome::space(w, cx, true)))
            .pr(px(units(8.) + chrome::space(w, cx, false)))
            .gap_2()
            .child(
                button("edit-close")
                    .child(icon("x", 15., palette().text))
                    .on_activate(cx.listener(|s, _, w, cx| s.end_edit(w, cx))),
            )
            .child(chrome::drag_area(
                small(ed.entry.name.clone()).flex_1(),
                w,
                cx,
            ));
        if ed.discard {
            header = header
                .child(small("Discard unsaved edits?"))
                .child(
                    button("keep")
                        .w_auto()
                        .px_2()
                        .child("Keep editing")
                        .on_activate(cx.listener(|s, _, _, cx| {
                            s.editor.as_mut().unwrap().discard = false;
                            cx.notify()
                        })),
                )
                .child(
                    button("discard")
                        .w_auto()
                        .px_2()
                        .text_color(rgb(0xff9088))
                        .child("Discard")
                        .on_release(cx.listener(|s, _, w, cx| s.end_edit(w, cx))),
                );
        } else {
            if ed.saving_as {
                header = header
                    .child(
                        div()
                            .w(dp(320.))
                            .min_w_0()
                            .child(Input::new(&ed.filename).appearance(false)),
                    )
                    .child(
                        button("image-browse")
                            .child(icon("folder-open", 16., palette().text))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new(
                                    "Choose destination    Ctrl+O",
                                )
                                .build(w, cx)
                            })
                            .on_activate(cx.listener(|s, _, w, cx| s.browse_image(w, cx))),
                    )
            }
            header = header
                .child(
                    button("save")
                        .w_auto()
                        .px_3()
                        .gap_2()
                        .bg(rgb(self.accent()))
                        .child(icon("content-save", 14., 0xffffff))
                        .child(if ed.saving_as { "Save copy" } else { "Save" })
                        .on_activate(cx.listener(|s, _, w, cx| s.save_edit(w, cx))),
                )
                .when(!ed.saving_as, |d| {
                    d.child(
                        button("save-as")
                            .w_auto()
                            .px_2()
                            .child("Save as…")
                            .on_activate(cx.listener(|s, _, w, cx| s.edit_as(w, cx))),
                    )
                });
        }
        let mut tools = row()
            .h(dp(42.))
            .flex_shrink_0()
            .bg(rgb(palette().side))
            .px_2()
            .gap_1()
            .children(
                [
                    (Tool::Crop, "crop", "Crop"),
                    (Tool::Pen, "draw", "Draw"),
                    (Tool::Line, "vector-line", "Line"),
                    (Tool::Text, "format-text", "Text"),
                ]
                .map(|(tool, glyph, title)| {
                    button(glyph)
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(title).build(w, cx)
                        })
                        .when(ed.tool == tool, |d| d.bg(rgb(self.accent())))
                        .child(icon(glyph, 17., palette().text))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            let ed = s.editor.as_mut().unwrap();
                            ed.tool = tool;
                            ed.drag.clear();
                            ed.saving_as = false;
                            ed.discard = false;
                            if tool == Tool::Text {
                                ed.input.update(cx, |input, cx| {
                                    input.set_value("", w, cx);
                                    input.set_placeholder("Text to place…", w, cx);
                                    input.focus(w, cx)
                                })
                            } else {
                                s.focus.focus(w, cx)
                            }
                            cx.notify()
                        }))
                }),
            )
            .child(div().w(px(1.)).h(dp(19.)).bg(rgb(palette().line)).mx_1());
        if ed.tool == Tool::Text && !ed.saving_as {
            tools = tools.child(
                div()
                    .w(dp(150.))
                    .child(Input::new(&ed.input).appearance(false)),
            )
        }
        if ed.tool != Tool::Crop {
            tools = tools
                .children(
                    [0xff685b, 0xffcd4a, 0x41c6ff, 0x65deab, 0xffffff, 0x161616]
                        .into_iter()
                        .enumerate()
                        .map(|(i, c)| {
                            button(("ink", i))
                                .size(dp(18.))
                                .rounded_full()
                                .bg(rgb(c))
                                .when(ed.color == c, |d| d.border_2().border_color(rgb(0xb6bfce)))
                                .on_activate(cx.listener(move |s, _, _, cx| {
                                    s.editor.as_mut().unwrap().color = c;
                                    cx.notify()
                                }))
                        }),
                )
                .children([2., 5., 10.].into_iter().enumerate().map(|(i, weight)| {
                    button(("weight", i))
                        .w(dp(19.))
                        .when(ed.weight == weight, |d| d.bg(self.tint()))
                        .child(
                            div()
                                .rounded_full()
                                .bg(rgb(palette().text))
                                .size(px(weight + 1.)),
                        )
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            s.editor.as_mut().unwrap().weight = weight;
                            cx.notify()
                        }))
                }));
        }
        tools = tools.child(div().flex_1()).children(
            [
                (false, "undo", ed.edits.is_empty()),
                (true, "redo", ed.redo.is_empty()),
            ]
            .map(|(redo, glyph, off)| {
                button(glyph)
                    .when(off, |d| d.opacity(0.32))
                    .child(icon(glyph, 17., palette().text))
                    .on_activate(cx.listener(move |s, _, _, cx| s.edit_undo(redo, cx)))
            }),
        );
        let (a, b) = ed.size;
        let width = f32::from(content_bounds(w).size.width);
        let height = f32::from(content_bounds(w).size.height) - units(117.);
        let scale = ((width - 44.) / a as f32).min((height - 38.) / b as f32);
        let (iw, ih) = (a as f32 * scale, b as f32 * scale);
        let left = (width - iw) * 0.5;
        let top = (height - ih) * 0.5;
        let origin = content_bounds(w).origin;
        let position = move |at: Point<Pixels>| {
            let at = at - origin;
            (
                ((f32::from(at.x) - left) / iw).clamp(0., 1.),
                ((f32::from(at.y) - 77. - top) / ih).clamp(0., 1.),
            )
        };
        let mut stage = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(0x101213));
        if let Some(frame) = ed.frame.clone() {
            let points = ed.drag.clone();
            let tool = ed.tool;
            let ink = ed.color;
            let weight = ed.weight;
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(iw))
                    .h(px(ih))
                    .overflow_hidden()
                    .cursor(CursorStyle::Crosshair)
                    .child(img(frame).size_full())
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |area, _, w, _| {
                                if points.len() < 2 {
                                    return;
                                }
                                let p = |(x, y): editor::Pos| {
                                    area.origin + point(px(x * iw), px(y * ih))
                                };
                                let start = points[0];
                                let end = *points.last().unwrap();
                                let mut path = PathBuilder::stroke(px(if tool == Tool::Crop {
                                    1.5
                                } else {
                                    (weight * iw.max(ih) / 1000.).max(1.6)
                                }));
                                path.move_to(p(start));
                                match tool {
                                    Tool::Crop => {
                                        path.line_to(p((end.0, start.1)));
                                        path.line_to(p(end));
                                        path.line_to(p((start.0, end.1)));
                                        path.line_to(p(start))
                                    }
                                    Tool::Pen => {
                                        for pt in points.iter().skip(1) {
                                            path.line_to(p(*pt))
                                        }
                                    }
                                    _ => path.line_to(p(end)),
                                }
                                if let Ok(path) = path.build() {
                                    w.paint_path(
                                        path,
                                        rgb(if tool == Tool::Crop { 0xffffff } else { ink }),
                                    )
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            let ed = s.editor.as_mut().unwrap();
                            if ed.working || s.busy || ed.saving_as {
                                return;
                            }
                            let pos = position(e.position);
                            s.focus.focus(w, cx);
                            if ed.tool == Tool::Text {
                                let text = ed.input.read(cx).value().to_string();
                                if text.is_empty() {
                                    ed.input.update(cx, |input, cx| input.focus(w, cx));
                                    return;
                                }
                                let op = Edit::Caption(pos, text, ed.color, ed.weight);
                                s.edit_add(op, cx)
                            } else {
                                ed.drag = vec![pos];
                                cx.notify()
                            }
                        }),
                    ),
            );
        }
        let bottom =
            row()
                .h(dp(40.))
                .bg(rgb(palette().side))
                .flex_shrink_0()
                .px_2()
                .gap_1()
                .children(
                    [
                        ("Rotate", Edit::Rotate),
                        ("Mono", Edit::Gray),
                        ("Brighten", Edit::Brighten),
                        ("Contrast", Edit::Contrast),
                        ("Invert", Edit::Invert),
                    ]
                    .map(|(label, edit)| {
                        button(label).w_auto().px_2().child(label).on_activate(
                            cx.listener(move |s, _, _, cx| s.edit_add(edit.clone(), cx)),
                        )
                    }),
                )
                .child(div().flex_1())
                .child(
                    small(if self.busy {
                        "Saving…".into()
                    } else if ed.working {
                        "Rendering…".into()
                    } else {
                        ed.error.clone()
                    })
                    .text_color(rgb(0xffad97)),
                );
        col()
            .size_full()
            .bg(rgb(palette().bg))
            .font(self.fonts().ui_font())
            .text_size(text_dp(12.5))
            .text_color(rgb(palette().text))
            .track_focus(&self.focus)
            .child(header)
            .child(tools)
            .child(stage)
            .child(bottom)
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                let ed = s.editor.as_mut().unwrap();
                if !ed.drag.is_empty() && e.pressed_button == Some(MouseButton::Left) {
                    if ed.tool != Tool::Pen {
                        ed.drag.truncate(1)
                    }
                    ed.drag.push(position(e.position));
                    cx.notify()
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseUpEvent, _, cx| {
                    let ed = s.editor.as_mut().unwrap();
                    if ed.drag.is_empty() {
                        return;
                    }
                    let mut points = std::mem::take(&mut ed.drag);
                    let a = points[0];
                    let b = position(e.position);
                    let op = if ed.tool == Tool::Crop {
                        if (a.0 - b.0).abs() * iw < 3. || (a.1 - b.1).abs() * ih < 3. {
                            cx.notify();
                            return;
                        }
                        Edit::Crop(a, b)
                    } else {
                        if ed.tool == Tool::Line {
                            points.truncate(1)
                        }
                        points.push(b);
                        Edit::Stroke(points, ed.color, ed.weight)
                    };
                    s.edit_add(op, cx)
                }),
            )
    }
}

#[derive(Clone)]
struct FieldDrag(usize, &'static str);
impl Render for FieldDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(palette().bar))
            .px_3()
            .py_1()
            .text_color(rgb(palette().text))
            .child(self.1)
    }
}

// Fit inside the Name column even when it has been moved or narrowed.
fn mount_usage(name: Div, v: &storage::Volume, room: f32, scale: f32, selected: bool) -> Div {
    let Some(used) = v.fraction() else {
        return name;
    };
    if room < units(270.) {
        return name.relative().h_full().child(
            div()
                .absolute()
                .bottom(px(1.))
                .left(dp(20. * scale + 12.))
                .right(dp(12.))
                .child(meter(used, v.color(), 2.)),
        );
    }
    name.child(div().flex_1())
        .child(
            div()
                .flex_shrink_0()
                .w(px((room * 0.15).min(units(100.))))
                .child(meter(used, v.color(), 4.)),
        )
        .when(room >= units(420.), |d| {
            d.when_some(v.available(), |d, free| {
                d.child(
                    small(free)
                        .flex_shrink_0()
                        .w(dp(92.))
                        .pr_2()
                        .text_right()
                        .when(selected, |d| d.text_color(rgb(0xffffff))),
                )
            })
        })
}

fn meter(fraction: f32, color: u32, height: f32) -> Div {
    div()
        .w_full()
        .h(dp(height))
        .flex_shrink_0()
        .bg(rgb(palette().meter))
        .rounded(px(2.))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0., 1.)))
                .bg(rgb(color)),
        )
}
impl Browser {
    fn volume_row(
        &self,
        idx: usize,
        v: &storage::Volume,
        side: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let target = v.clone();
        let menu = v.clone();
        let action = v.clone();
        let caption = if v.store.is_some() {
            format!("{}  {}\n{}", v.fs, v.model, v.state())
        } else if v.application.is_some() {
            format!("{}  {}  {}", v.name, v.kind(), v.state())
        } else {
            format!(
                "{}   {}   {}   {}   {}",
                v.state(),
                v.device,
                v.model,
                v.fs,
                v.capacity()
            )
        };
        let indexing = v
            .index_target
            .as_deref()
            .and_then(|t| self.mount_jobs.iter().find(|j| j.target.key == t.key))
            .filter(|j| j.phase.running() || j.phase == catalog::manual::Phase::Paused);
        let caption = if let Some(job) = indexing {
            format!(
                "{}\n{}  {} items",
                caption,
                if job.phase == catalog::manual::Phase::Paused {
                    "Index paused"
                } else {
                    "Indexing"
                },
                job.stats.items
            )
        } else {
            caption
        };
        let active = !side && idx == self.highlight;
        let fg = if active { 0xe1f4fd } else { palette().soft };
        let info = div()
            .flex_1()
            .truncate()
            .when(side, |d| d.text_size(text_dp(12.)))
            .child(v.name.clone());
        let mut r = row()
            .id((if side { "drive" } else { "volume" }, idx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.active = s.local_pane(w);
                    s.volume_context(ev.position, menu.clone(), w, cx)
                }),
            )
            .when_some(v.path.as_ref(), |d, path| {
                let tab = path.clone();
                let d = d.on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.active = s.local_pane(w);
                        s.dismiss(w, cx);
                        s.new_tab(tab.clone(), cx)
                    }),
                );
                if v.application.is_some() {
                    d
                } else {
                    drag::target(
                        d,
                        cx.weak_entity(),
                        Destination::Folder(path.clone()),
                        self.tint(),
                    )
                }
            })
            .gap_2()
            .px_2()
            .when(side, |r| r.pl(dp(SIDEBAR_INDENT)).gap_1())
            .rounded(dp(3.))
            .cursor_pointer()
            .flex_shrink_0()
            .h(dp(28.))
            .relative()
            .when(active, |d| {
                d.bg(rgb(self.accent())).text_color(rgb(0xffffff))
            })
            .hover(|d| d.bg(rgb(palette().hover)))
            .when(
                side && self.tab().path != std::path::Path::new("/")
                    && v.path.as_ref() == Some(&self.tab().path),
                |d| d.bg(self.tint()),
            )
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(caption.clone()).build(w, cx)
            })
            .child(
                row()
                    .flex_shrink_0()
                    .when(side, |d| d.mr_1())
                    .relative()
                    .child(volume_icon(v, if side { 19. } else { 16. }))
                    .when_some(indexing, |d, job| {
                        d.child(
                            div()
                                .absolute()
                                .right(dp(-2.))
                                .bottom(dp(-1.))
                                .size(dp(7.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(palette().side))
                                .bg(rgb(if job.phase == catalog::manual::Phase::Paused {
                                    0xe5a752
                                } else {
                                    self.accent()
                                })),
                        )
                    }),
            )
            .child(info)
            .on_activate(cx.listener(move |s, event: &ClickEvent, w, cx| {
                if event.is_right_click() {
                    return;
                }
                cx.stop_propagation();
                s.active = s.local_pane(w);
                s.open_volume(&target, w, cx)
            }));
        if v.application.is_some() {
            return r.when(!side, |d| {
                d.child(small(v.kind()).text_color(rgb(fg)).w(dp(86.)))
                    .child(
                        small(v.state())
                            .text_color(rgb(fg))
                            .text_ellipsis_start()
                            .w(relative(0.45)),
                    )
                    .child(icon("chevron-right", 14., fg))
            });
        }
        if side && v.store.is_some() {
            if let Some(f) = v.fraction() {
                r = r.child(
                    div()
                        .absolute()
                        .bottom(px(1.))
                        .left(dp(SIDEBAR_LABEL))
                        .right(dp(9.))
                        .child(meter(f, v.color(), 2.)),
                );
            }
        } else if side {
            let summary = v
                .free
                .map_or_else(
                    || {
                        if v.total > 0 {
                            bytes(v.total)
                        } else {
                            String::new()
                        }
                    },
                    |f| bytes(f),
                )
                .replace(".0 ", " ");
            r = r
                .child(small(summary).text_size(text_dp(11.)))
                .when_some(v.fraction(), |d, f| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(1.))
                            .left(dp(SIDEBAR_LABEL))
                            .right(dp(9.))
                            .child(meter(f, v.color(), 2.)),
                    )
                });
        } else {
            r = r
                .child(small(v.state()).w(relative(0.22)).text_color(rgb(fg)))
                .child(small(v.fs.clone()).w(dp(62.)).text_color(rgb(fg)))
                .child(
                    div()
                        .w(relative(0.13))
                        .when_some(v.fraction(), |d, f| d.child(meter(f, v.color(), 4.))),
                )
                .child(
                    small(v.capacity())
                        .w(dp(159.))
                        .text_right()
                        .text_color(rgb(fg)),
                );
        }
        let mut end = row().justify_end().flex_shrink_0();
        if !side {
            end = end.w(dp(78.))
        }
        if v.store.is_some() && v.path.is_none() {
            return r.child(end.child(icon("link", 14., fg)));
        }
        let actionable = v.detachable() || v.mountable();
        if actionable {
            let (glyph, txt) = if v.path.is_some() {
                ("eject", "Unmount")
            } else {
                ("plus", "Mount")
            };
            end = end.child(
                button((if side { "mount-side" } else { "mount-action" }, idx))
                    .w_auto()
                    .px_1()
                    .gap_1()
                    .child(icon(glyph, 15., fg))
                    .when(!side, |d| d.child(txt))
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(txt).build(w, cx))
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.volume_action(&action, w, cx)
                    })),
            );
        }
        r.when(!side || actionable, |r| r.child(end))
    }
}
impl Browser {
    fn copy_panel(&self, t: &transfer::Transfer, w: &Window, cx: &Context<Self>) -> Div {
        let (title, detail, fraction) = t.status();
        let error = t.outcome.is_some();
        let color = if error { 0xff947d } else { 0x59c3e8 };
        let mut panel = col()
            .absolute()
            .right(dp(12.))
            .bottom(dp(36.))
            .w(px((f32::from(content_bounds(w).size.width) - 24.).min(390.)))
            .bg(rgb(palette().side))
            .rounded(dp(6.))
            .shadow_lg()
            .border_1()
            .border_color(rgb(palette().line))
            .occlude()
            .px_3()
            .pb_2()
            .gap_1();
        let mut header = row()
            .h(dp(31.))
            .gap_2()
            .child(icon("copy", 15., color))
            .child(div().flex_1().truncate().child(if error {
                format!("{} stopped", t.action)
            } else {
                title.clone()
            }));
        if !error {
            header = header.child(
                button("collapse-copy")
                    .child(icon(
                        if t.collapsed { "plus" } else { "minus" },
                        15.,
                        palette().soft,
                    ))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        if let Some(t) = &mut s.transfer {
                            t.collapsed = !t.collapsed;
                            cx.notify()
                        }
                    })),
            );
        }
        header = header.child(
            button("stop-copy")
                .child(icon("x", 14., palette().soft))
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(if error {
                        "Dismiss"
                    } else {
                        "Cancel operation"
                    })
                    .build(w, cx)
                })
                .on_activate(cx.listener(|s, _, _, cx| {
                    if let Some(t) = &s.transfer {
                        if t.outcome.is_some() {
                            s.transfer = None
                        } else {
                            t.cancel()
                        }
                    }
                    cx.notify()
                })),
        );
        panel = panel.child(header);
        if error {
            return panel.child(div().text_color(rgb(color)).child(title));
        }
        if !t.collapsed {
            let rates = t.rates.clone();
            let peak = rates.iter().copied().fold(1f32, f32::max);
            panel = panel
                .child(small(t.destination.clone()))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            let mut line = PathBuilder::stroke(px(1.6));
                            let step =
                                f32::from(bounds.size.width) / (rates.len().max(2) - 1) as f32;
                            for (i, rate) in rates.iter().enumerate() {
                                let at = bounds.origin
                                    + point(
                                        px(i as f32 * step),
                                        px(2.
                                            + (1. - rate / peak)
                                                * (f32::from(bounds.size.height) - 4.)),
                                    );
                                if i == 0 {
                                    line.move_to(at)
                                } else {
                                    line.line_to(at)
                                }
                            }
                            if rates.len() > 1
                                && let Ok(path) = line.build()
                            {
                                w.paint_path(path, rgb(color))
                            }
                        },
                    )
                    .w_full()
                    .h(dp(45.))
                    .bg(rgb(palette().plot())),
                )
                .child(small(detail).text_color(rgb(palette().text)));
        }
        panel.child(meter(fraction, color, 5.))
    }
}

impl Browser {
    fn with_prompts(&self, root: Div, cx: &Context<Self>) -> Div {
        let Some(pending) = &self.pending else {
            return self.with_program_prompt(root, cx);
        };
        let r = &pending.review;
        let p = palette();
        let warning = if p.light { 0x9d3429 } else { 0xffaa85 };
        let permanent = matches!(pending.operation, Operation::Remove(_));
        let clearing = matches!(&pending.operation, Operation::Remove(req) if req.clear);
        let title = if r.blocked {
            format!("{} blocked", r.action)
        } else if clearing {
            format!(
                "Permanently delete {} {} from Trash?",
                r.count,
                if r.count == 1 { "item" } else { "items" }
            )
        } else if r.count > 1 {
            format!("{} {} items?", r.action, r.count)
        } else {
            format!("{} “{}”?", r.action, label(&r.source))
        };
        let path_row = |glyph, path: &std::path::Path| {
            let display = path.display().to_string();
            row()
                .gap_2()
                .child(icon(glyph, 15., p.soft))
                .child(div().flex_1().truncate().child(display.clone()))
                .id(glyph)
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(display.clone()).build(w, cx)
                })
        };
        let panel = col()
            .w(dp(480.))
            .max_w(relative(0.94))
            .rounded_md()
            .overflow_hidden()
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.side))
            .text_color(rgb(p.text))
            .child(
                row()
                    .h(dp(38.))
                    .px_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .child(icon(
                        if permanent { "trash-2" } else { "shield-lock" },
                        16.,
                        warning,
                    ))
                    .child(div().flex_1().truncate().child(title)),
            )
            .child(
                col()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .child(div().text_color(rgb(warning)).child(r.reason))
                    .when(
                        !permanent || r.blocked || (!clearing && r.count == 1),
                        |d| d.child(path_row("folder", &r.source)),
                    )
                    .when_some(r.target.as_deref(), |d, path| {
                        d.child(path_row("arrow-right", path))
                    }),
            )
            .child(
                row()
                    .h(dp(38.))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .justify_end()
                    .px_2()
                    .gap_2()
                    .child(
                        button("cancel-risk")
                            .w_auto()
                            .px_3()
                            .child(if r.blocked { "Close" } else { "Cancel" })
                            .on_activate(cx.listener(|s, _, _, cx| s.answer_review(false, cx))),
                    )
                    .when(!r.blocked, |d| {
                        d.child(
                            button("approve-risk")
                                .w_auto()
                                .px_3()
                                .text_color(rgb(warning))
                                .child(if pending.authorize {
                                    "Authorize"
                                } else {
                                    r.action
                                })
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new("Confirm    Ctrl+Enter")
                                        .build(w, cx)
                                })
                                .on_release(cx.listener(|s, _, _, cx| s.answer_review(true, cx))),
                        )
                    }),
            );
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000055))
                .child(panel),
        )
    }
}
