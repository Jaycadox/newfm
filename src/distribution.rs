//! Package browsers use local, bounded queries. Nothing here executes the
//! returned transaction plan. Mutations run only in reviewed workers.
use crate::{
    runner::{self, Plan},
    system,
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, path::Path};
mod alpm;
mod appstream;
mod browse;
mod catalog;
pub mod files;
mod flatpak;
mod parse;
mod plans;
mod updates;
pub use catalog::{details, load};
pub use plans::{action_plan, install_packages, local_backend, local_plan, review_plan};
#[derive(
    Debug, PartialEq, Eq, Clone, Copy, Default, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Source {
    #[default]
    Pacman,
    Aur,
    Apt,
    Dnf,
    Xbps,
    Zypper,
    Apk,
    Flatpak,
    FlatpakUser,
    Snap,
    Brew,
    Portage,
    Nix,
    Ostree,
    Guix,
}
use Source::*;
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Hash)]
pub enum Page {
    Discover,
    #[default]
    Installed,
    Updates,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Remove,
    Upgrade,
    All,
    Refresh,
    Reinstall,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Remove => "Remove",
            Self::Upgrade => "Update",
            Self::All => "Update all",
            Self::Refresh => "Refresh metadata",
            Self::Reinstall => "Reinstall",
        }
    }
}
impl Source {
    pub const ALL: &'static [Self] = &[
        Ostree,
        Pacman,
        Aur,
        Apt,
        Dnf,
        Xbps,
        Zypper,
        Apk,
        Portage,
        Flatpak,
        FlatpakUser,
        Snap,
        Nix,
        Guix,
        Brew,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Pacman => "pacman",
            Aur => "AUR",
            Apt => "APT",
            Dnf => "DNF",
            Xbps => "XBPS",
            Zypper => "Zypper",
            Apk => "APK",
            Flatpak => "Flatpak (system)",
            FlatpakUser => "Flatpak (user)",
            Snap => "Snap",
            Brew => "Homebrew",
            Portage => "Portage",
            Nix => "Nix",
            Ostree => "rpm-ostree",
            Guix => "Guix",
        }
    }
    pub fn detect() -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .filter(|s| s.available())
            .collect()
    }
    pub fn command_name(self) -> &'static str {
        match self {
            Pacman | Aur => "pacman",
            Apt => "apt",
            Dnf => "dnf",
            Xbps => "xbps-query",
            Zypper => "zypper",
            Apk => "apk",
            Flatpak | FlatpakUser => "flatpak",
            Snap => "snap",
            Brew => "brew",
            Portage => "emerge",
            Nix => "nix",
            Ostree => "rpm-ostree",
            Guix => "guix",
        }
    }
    pub(crate) fn available(self) -> bool {
        if runner::executable(self.command_name()).is_none() {
            return false;
        }
        if self == Dnf && Path::new("/run/ostree-booted").exists() {
            return false;
        }
        true
    }
    pub fn explicit_search(self) -> bool {
        matches!(self, Aur | Snap | Portage | Nix | Ostree | Guix)
    }
    pub fn offers_refresh(self) -> bool {
        matches!(
            self,
            Apt | Dnf | Xbps | Zypper | Apk | Brew | Portage | Guix
        )
    }
    pub fn scope(self) -> &'static str {
        if self == FlatpakUser {
            "--user"
        } else {
            "--system"
        }
    }
    fn aur_helper() -> Result<&'static str> {
        ["paru", "yay"]
            .into_iter()
            .find(|v| runner::executable(v).is_some())
            .context("Install paru or yay for AUR builds and update checks")
    }
    pub fn can_reinstall(self) -> bool {
        matches!(self, Pacman | Apt | Dnf | Zypper | Apk | Brew)
    }
    pub fn remote(self, page: Page) -> bool {
        match page {
            Page::Installed => false,
            Page::Discover => matches!(
                self,
                Aur | Snap | Nix | Ostree | Guix | Flatpak | FlatpakUser | Brew
            ),
            Page::Updates => matches!(
                self,
                Aur | Flatpak | FlatpakUser | Snap | Ostree | Brew | Nix | Guix
            ),
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub name: Box<str>,
    pub version: Box<str>,
    pub summary: Box<str>,
    pub repo: Box<str>,
    pub installed: bool,
    pub new: Box<str>,
    pub branch: Box<str>,
}
impl Package {
    fn new(name: &str, version: &str, summary: &str, repo: &str, installed: bool) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            summary: summary
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(512)
                .collect::<String>()
                .into_boxed_str(),
            repo: repo.into(),
            installed,
            ..Default::default()
        }
    }
    pub fn actions(&self, source: Source, page: Page) -> Vec<Action> {
        if page == Page::Updates {
            return if matches!(source, Portage | Ostree | Nix | Guix) {
                vec![]
            } else {
                vec![Action::Upgrade]
            };
        }
        if !self.installed {
            return vec![Action::Install];
        }
        let mut actions = vec![];
        if source.can_reinstall() {
            actions.push(Action::Reinstall)
        }
        if source != Ostree || self.repo.as_ref() == "layered" {
            actions.push(Action::Remove)
        }
        actions
    }
    fn flatpak_ref(&self) -> Result<String> {
        if self.branch.is_empty() {
            return Ok(self.name.to_string());
        }
        ensure!(system::safe_name(&self.branch), "Unsupported branch");
        Ok(format!("{}//{}", self.name, self.branch))
    }
    pub fn version_label(&self) -> String {
        if self.new.is_empty() {
            self.version.to_string()
        } else if self.version.is_empty() {
            self.new.to_string()
        } else {
            format!("{} → {}", self.version, self.new)
        }
    }
    pub fn information(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}",
            self.name,
            self.version_label(),
            self.repo,
            self.summary
        )
    }
}
pub fn valid(source: Source, name: &str) -> bool {
    if source == Portage {
        return name.split_once('/').is_some_and(|(category, name)| {
            system::safe_name(category) && system::safe_name(name)
        });
    }
    system::safe_name(name) && !name.contains('%') && !name.contains("::") && !name.contains("://")
}
#[derive(Default)]
pub struct Inventory {
    pub groups: Vec<updates::Group>,
    pub rows: Vec<Package>,
    pub cards: appstream::Matches,
    pub note: String,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Section {
    #[default]
    All,
    Apps,
    Development,
    Graphics,
    Media,
    Office,
    Internet,
    Utilities,
    Games,
}
impl Section {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Apps,
        Self::Development,
        Self::Graphics,
        Self::Media,
        Self::Office,
        Self::Internet,
        Self::Utilities,
        Self::Games,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Apps => "Apps",
            Self::Development => "Development",
            Self::Graphics => "Graphics",
            Self::Media => "Media",
            Self::Office => "Office",
            Self::Internet => "Internet",
            Self::Utilities => "Utilities",
            Self::Games => "Games",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Self::Development => "file-code",
            Self::Graphics => "image",
            Self::Media => "film",
            Self::Office => "file-text",
            Self::Internet => "server",
            Self::Utilities => "tools",
            Self::Games => "application",
            _ => "layers",
        }
    }
}
pub fn category(name: &str) -> Section {
    use Section::*;
    let s = name.rsplit(['.', '/']).next().unwrap_or(name);
    match s {
        "code"
        | "codium"
        | "zed"
        | "neovim"
        | "vim"
        | "emacs"
        | "kate"
        | "helix"
        | "geany"
        | "geany-plugins"
        | "qtcreator"
        | "pycharm-community-edition"
        | "intellij-idea-community-edition"
        | "godot"
        | "android-studio"
        | "builder"
        | "wezterm"
        | "alacritty"
        | "ghostty"
        | "kitty"
        | "konsole"
        | "sublime-text"
        | "vscode"
        | "visual-studio-code-bin" => Development,
        "gimp" | "inkscape" | "krita" | "darktable" | "blender" | "freecad" | "digikam"
        | "rawtherapee" | "scribus" | "photoflare" | "librecad" | "pinta" | "gwenview"
        | "viewnior" | "shotwell" | "aseprite" | "imagemagick" => Graphics,
        "vlc" | "mpv" | "kdenlive" | "ffmpeg" | "handbrake" | "obs-studio" | "obs" | "audacity"
        | "shotcut" | "pitivi" | "ardour" | "strawberry" | "spotify" | "rhythmbox" | "jellyfin"
        | "elisa" | "easyeffects" | "celluloid" | "bitwig-studio" => Media,
        "libreoffice"
        | "libreoffice-fresh"
        | "libreoffice-still"
        | "libreoffice-writer"
        | "libreoffice-calc"
        | "libreoffice-impress"
        | "onlyoffice"
        | "okular"
        | "evince"
        | "zathura"
        | "obsidian"
        | "joplin"
        | "gnumeric"
        | "calibre"
        | "abiword"
        | "xournalpp"
        | "zotero"
        | "thunderbird" => Office,
        "firefox"
        | "firefox-esr"
        | "chromium"
        | "falkon"
        | "brave"
        | "brave-browser"
        | "brave-bin"
        | "vivaldi"
        | "librewolf"
        | "telegram-desktop"
        | "discord"
        | "signal-desktop"
        | "element-desktop"
        | "filezilla"
        | "qbittorrent"
        | "transmission-gtk"
        | "torbrowser-launcher"
        | "remmina"
        | "hexchat"
        | "fractal"
        | "chrome"
        | "web"
        | "vesktop" => Internet,
        "steam" | "lutris" | "wine" | "bottles" | "prismlauncher" | "heroic" | "retroarch"
        | "dolphin-emu" | "supertuxkart" | "0ad" | "minetest" | "luanti" | "wesnoth" | "openra"
        | "warzone2100" | "openmw" | "gamescope" | "mangohud" => Games,
        "keepassxc" | "bitwarden" | "gparted" | "gnome-disk-utility" | "btop" | "htop"
        | "syncthing" | "nautilus" | "dolphin" | "thunar" | "nemo" | "ark" | "file-roller"
        | "timeshift" | "kcalc" | "gnome-calculator" | "flameshot" | "virt-manager"
        | "wireshark" | "wireshark-qt" | "spectacle" | "baobab" | "filelight" | "bleachbit"
        | "kdeconnect" | "localsend" => Utilities,
        _ => All,
    }
}
fn tagged_category(tags: &str) -> Option<Section> {
    for tag in tags.split(';') {
        match tag {
            "Development" | "IDE" | "TerminalEmulator" => return Some(Section::Development),
            "Graphics" | "Photography" => return Some(Section::Graphics),
            "Audio" | "Video" | "AudioVideo" => return Some(Section::Media),
            "Office" => return Some(Section::Office),
            "Network" | "WebBrowser" => return Some(Section::Internet),
            "Game" => return Some(Section::Games),
            "Utility" | "System" | "Settings" => return Some(Section::Utilities),
            _ => {}
        }
    }
    None
}
pub fn app_category(
    name: &str,
    app: Option<&crate::apps::Application>,
    card: Option<&appstream::Card>,
) -> Section {
    if let Some(known) = app.and_then(|a| tagged_category(&a.categories)) {
        return known;
    }
    if let Some(c) = card
        && c.section != Section::Apps
    {
        return c.section;
    }
    match category(name) {
        Section::All if app.is_some() || card.is_some() => Section::Apps,
        known => known,
    }
}
pub fn filter_apps(
    list: &Inventory,
    section: Section,
    text: &str,
    apps_first: bool,
    apps: &crate::apps::Database,
) -> Vec<usize> {
    let rows = &list.rows;
    let q = text.trim().to_lowercase();
    if q.is_empty() && section == Section::All && !apps_first {
        return (0..rows.len()).collect();
    }
    let words = q.split_ascii_whitespace().collect::<Vec<_>>();
    let mut matches = Vec::new();
    let mut matcher = nucleo_matcher::Matcher::new(nucleo_matcher::Config::DEFAULT);
    let pattern = nucleo_matcher::pattern::Pattern::parse(
        &q,
        nucleo_matcher::pattern::CaseMatching::Ignore,
        nucleo_matcher::pattern::Normalization::Smart,
    );
    let mut buf = vec![];
    let mut group = 0;
    for (i, p) in rows.iter().enumerate() {
        while list.groups.get(group).is_some_and(|g| i >= g.rows.end) {
            group += 1;
        }
        let folded;
        let name = if p.name.bytes().any(|c| c.is_ascii_uppercase()) {
            folded = p.name.to_ascii_lowercase();
            folded.as_str()
        } else {
            p.name.as_ref()
        };
        let app = apps.lookup(name);
        let card = list.cards.get(&i).map(AsRef::as_ref);
        let cat = if section != Section::All || q.is_empty() {
            app_category(name, app, card)
        } else {
            Section::All
        };
        if section != Section::All
            && (if section == Section::Apps {
                cat == Section::All
            } else {
                cat != section
            })
        {
            continue;
        }
        let score = if q.is_empty() {
            if apps_first && cat != Section::All {
                2
            } else {
                1
            }
        } else if name == q {
            100_000
        } else if app.is_some_and(|a| a.name.to_lowercase().contains(&q))
            || card.is_some_and(|a| a.name.to_lowercase().contains(&q))
        {
            85_000
        } else if name.starts_with(&q) {
            80_000 - name.len().min(1000) as u32
        } else if name.contains(&q) {
            60_000 - name.len().min(1000) as u32
        } else if let Some(score) =
            pattern.score(nucleo_matcher::Utf32Str::new(name, &mut buf), &mut matcher)
        {
            20_000 + score.min(35_000)
        } else if card.is_some_and(|c| {
            let lower = c.summary.to_lowercase();
            words.iter().all(|t| lower.contains(t) || name.contains(t))
        }) {
            1400
        } else if !p.summary.is_empty() && {
            let lower = p.summary.to_lowercase();
            words.iter().all(|t| lower.contains(t) || name.contains(t))
        } {
            1000
        } else {
            continue;
        };
        matches.push((
            apps_first && !p.installed,
            group,
            std::cmp::Reverse(score),
            i,
        ))
    }
    matches.sort_unstable();
    matches.into_iter().map(|(_, _, _, i)| i).collect()
}

#[test]
#[ignore = "read-only host package inventory"]
fn native_package_cost() {
    let apps = crate::apps::catalogue(false);
    for source in Source::detect() {
        for page in [Page::Installed, Page::Discover] {
            if page == Page::Discover && (source.explicit_search() || source.remote(page)) {
                continue;
            }
            let now = std::time::Instant::now();
            let inv = load(source, page, "", false)
                .unwrap_or_else(|e| panic!("{source:?} {page:?} · {e:#}"));
            let read = now.elapsed();
            let mut samples = [std::time::Duration::ZERO; 11];
            let mut hits = 0;
            for t in &mut samples {
                let start = std::time::Instant::now();
                hits = filter_apps(&inv, Section::All, "frfx", true, &apps).len();
                *t = start.elapsed();
            }
            samples.sort();
            eprintln!(
                "{source:?} {page:?} · {} packages in {read:?} · {} matches in {:?} · {}",
                inv.rows.len(),
                hits,
                samples[5],
                inv.note
            );
            if source == Source::Pacman {
                let candidate = inv
                    .rows
                    .iter()
                    .find(|p| p.name.as_ref() == "pacman")
                    .unwrap();
                assert!(details(source, candidate).unwrap().contains("Name"));
                if page == Page::Installed {
                    let start = std::time::Instant::now();
                    let (_, owners) =
                        files::owner(Path::new("/usr/bin/pacman"), &[source]).unwrap();
                    assert_eq!(owners, ["pacman"]);
                    assert_eq!(files::owner_rows(source, &owners, &inv).len(), 1);
                    let ownership = start.elapsed();
                    let start = std::time::Instant::now();
                    let manifest = files::Manifest::load(source, candidate).unwrap();
                    let listing = start.elapsed();
                    let start = std::time::Instant::now();
                    let rows = manifest.browse("/", "BIN/PaCmAn", || true);
                    assert!(
                        rows.iter()
                            .any(|&i| manifest.item_path(i) == Some("/usr/bin/pacman"))
                    );
                    eprintln!(
                        "Owned by pacman in {ownership:?} · {} paths in {listing:?} · filter {:?}",
                        manifest.len(),
                        start.elapsed()
                    );
                }
                if page == Page::Discover {
                    assert_eq!(
                        inv.rows[filter_apps(&inv, Section::All, "firefox", true, &apps)[0]]
                            .name
                            .as_ref(),
                        "firefox"
                    );
                }
            }
        }
    }
}
