//! A browser's comm often describes its job ("Web Content", "GPU Process")
//! rather than the browser. Use the distribution's install directory to tell
//! editions apart, then exact launcher IDs, then the generic executable name.
use super::*;

#[derive(Debug)]
pub(in crate::monitor::processes) struct Browser {
    pub title: &'static str,
    ids: &'static [&'static str],
    icon: &'static str,
}
macro_rules! browser {
    ($title:literal, $icon:literal $(,$id:literal)*) => {
        &Browser { title: $title, icon: $icon, ids: &[$($id,)* $icon] }
    }
}
fn edition(name: &str) -> Option<&'static Browser> {
    let name = name.strip_suffix("-bin").unwrap_or(name);
    Some(match name {
        "firefox-nightly"
        | "firefox-nightly-unstable"
        | "org.mozilla.firefoxnightly"
        | "org.mozilla.firefoxnightlydesktop"
        | "nightly" => browser!(
            "Firefox Nightly",
            "firefox-nightly",
            "org.mozilla.firefoxnightly",
            "org.mozilla.firefoxnightlydesktop",
            "firefox-nightly-bin"
        ),
        "firefox-developer-edition"
        | "firefox-devedition"
        | "firefox-aurora"
        | "firefox-developer"
        | "org.mozilla.firefoxdeveloperedition" => browser!(
            "Firefox Developer Edition",
            "firefox-developer-edition",
            "org.mozilla.firefoxdeveloperedition",
            "firefox-devedition"
        ),
        "firefox-esr" | "firefoxesr" => browser!("Firefox ESR", "firefox-esr"),
        "firefox-beta" => browser!("Firefox Beta", "firefox-beta"),
        "firefox" | "org.mozilla.firefox" => browser!(
            "Firefox",
            "firefox",
            "org.mozilla.firefox",
            "firefox_firefox"
        ),
        "librewolf"
        | "io.gitlab.librewolf-community"
        | "io.gitlab.librewolf-community.librewolf" => browser!(
            "LibreWolf",
            "librewolf",
            "io.gitlab.librewolf-community",
            "librewolf-bin"
        ),
        "waterfox" | "net.waterfox.waterfox" => {
            browser!("Waterfox", "waterfox", "net.waterfox.waterfox")
        }
        "floorp" | "one.ablaze.floorp" => browser!("Floorp", "floorp", "one.ablaze.floorp"),
        "zen" | "zen-browser" | "app.zen_browser.zen" => {
            browser!("Zen Browser", "zen-browser", "app.zen_browser.zen", "zen")
        }
        "zen-twilight" | "zen-browser-twilight" => {
            browser!("Zen Twilight", "zen-twilight", "zen-browser-twilight")
        }
        "mullvad-browser" => browser!("Mullvad Browser", "mullvad-browser"),
        "tor-browser" | "torbrowser" => {
            browser!("Tor Browser", "tor-browser", "torbrowser-launcher")
        }
        "chrome" | "google-chrome" | "google-chrome-stable" | "com.google.chrome" => browser!(
            "Google Chrome",
            "google-chrome",
            "com.google.chrome",
            "google-chrome-stable"
        ),
        "chrome-beta" | "google-chrome-beta" | "com.google.chrome.beta" => browser!(
            "Google Chrome Beta",
            "google-chrome-beta",
            "com.google.chrome.beta"
        ),
        "chrome-unstable" | "google-chrome-unstable" | "google-chrome-dev" => {
            browser!("Google Chrome Dev", "google-chrome-unstable")
        }
        "chromium" | "chromium-browser" | "org.chromium.chromium" => browser!(
            "Chromium",
            "chromium",
            "org.chromium.chromium",
            "chromium_chromium",
            "chromium-browser"
        ),
        "ungoogled-chromium" | "com.github.eloston.ungoogledchromium" => browser!(
            "Ungoogled Chromium",
            "ungoogled-chromium",
            "com.github.eloston.ungoogledchromium"
        ),
        "brave"
        | "brave-browser"
        | "brave-browser-stable"
        | "com.brave.browser"
        | "bravebrowser" => browser!(
            "Brave",
            "brave-browser",
            "com.brave.browser",
            "brave-browser-bin",
            "brave",
            "brave_brave"
        ),
        "brave-browser-nightly" | "brave-nightly" => {
            browser!("Brave Nightly", "brave-browser-nightly", "brave-nightly")
        }
        "brave-browser-beta" | "brave-beta" => {
            browser!("Brave Beta", "brave-browser-beta", "brave-beta")
        }
        "msedge" | "microsoft-edge" | "microsoft-edge-stable" | "com.microsoft.edge" => browser!(
            "Microsoft Edge",
            "microsoft-edge",
            "com.microsoft.edge",
            "microsoft-edge-stable"
        ),
        "msedge-beta" | "microsoft-edge-beta" => {
            browser!("Microsoft Edge Beta", "microsoft-edge-beta")
        }
        "msedge-dev" | "microsoft-edge-dev" => browser!("Microsoft Edge Dev", "microsoft-edge-dev"),
        "vivaldi" | "vivaldi-stable" | "com.vivaldi.vivaldi" => browser!(
            "Vivaldi",
            "vivaldi",
            "com.vivaldi.vivaldi",
            "vivaldi-stable"
        ),
        "vivaldi-snapshot" => browser!("Vivaldi Snapshot", "vivaldi-snapshot"),
        "helium" | "helium-browser" | "net.imput.helium" => browser!(
            "Helium Browser",
            "helium-browser",
            "net.imput.helium",
            "helium"
        ),
        "opera" | "com.opera.opera" => browser!("Opera", "opera", "com.opera.opera"),
        "opera-developer" => browser!("Opera Developer", "opera-developer"),
        _ => return None,
    })
}
pub(super) fn classify(exe: &Path) -> Option<&'static Browser> {
    let bin = exe
        .file_name()?
        .to_str()?
        .trim_end_matches(" (deleted)")
        .to_ascii_lowercase();
    let direct = edition(&bin);
    // Other Chromium embedders (notably Electron) also use crashpad.
    // A generic helper without a known directory needs an actual parent.
    if direct.is_none()
        && !bin.ends_with("_crashpad_handler")
        && !matches!(
            bin.as_str(),
            "plugin-container"
                | "chrome-sandbox"
                | "firefox-bin"
                | "crashreporter"
                | "glxtest"
                | "webapprt-stub"
        )
    {
        return None;
    }
    if let Some(dir) = exe
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    {
        let dir = dir.to_ascii_lowercase();
        if let Some(browser) = edition(&dir) {
            return Some(browser);
        }
        if dir == "browser"
            && let Some(parent) = exe.parent()?.parent()?.file_name()?.to_str()
            && let Some(browser) = edition(&parent.to_ascii_lowercase())
        {
            return Some(browser);
        }
    }
    direct
}
pub(super) fn helper(name: &str) -> bool {
    matches!(
        name,
        "Web Content"
            | "Isolated Web Co"
            | "Isolated Web Content"
            | "RDD Process"
            | "GPU Process"
            | "Utility Process"
            | "Socket Process"
            | "WebExtensions"
            | "Privileged Cont"
            | "Privileged Mozi"
            | "WebIsolated"
            | "Preallocated"
            | "File Content"
            | "Sandbox Forked"
            | "Plugin Containe"
            | "chrome_crashpad"
            | "helium_crashpad"
            | "firefox-bin"
            | "brave"
            | "chrome"
            | "chromium"
    )
}
impl Browser {
    pub(super) fn artwork(&self, apps: &crate::apps::Database) -> Option<Icon> {
        self.ids
            .iter()
            .find_map(|s| apps.lookup(s)?.icon.clone())
            .or_else(|| Icon::desktop(self.icon))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_beats_generic_exe_and_crashpad_needs_a_known_browser() {
        for (exe, name) in [
            ("/usr/lib/firefox-nightly/firefox-bin", "Firefox Nightly"),
            ("/usr/lib/firefox/firefox-bin (deleted)", "Firefox"),
            (
                "/usr/lib/firefox-developer-edition/firefox-bin",
                "Firefox Developer Edition",
            ),
            ("/app/lib/librewolf/librewolf-bin", "LibreWolf"),
            ("/opt/brave.com/brave/brave", "Brave"),
            (
                "/opt/brave.com/brave-nightly/chrome_crashpad_handler",
                "Brave Nightly",
            ),
            ("/usr/lib/chromium/chrome", "Chromium"),
            (
                "/opt/google/chrome/chrome_crashpad_handler",
                "Google Chrome",
            ),
            ("/opt/google/chrome-beta/chrome", "Google Chrome Beta"),
            (
                "/opt/helium-browser-bin/helium_crashpad_handler",
                "Helium Browser",
            ),
            ("/opt/zen-browser-bin/zen-bin", "Zen Browser"),
            ("/usr/lib/ungoogled-chromium/chromium", "Ungoogled Chromium"),
            ("/app/extra/msedge", "Microsoft Edge"),
        ] {
            assert_eq!(
                classify(Path::new(exe)).map(|b| b.title),
                Some(name),
                "{exe}"
            );
        }
        for exe in [
            "/opt/discord/chrome_crashpad_handler",
            "/opt/brave/other",
            "/opt/electron/electron",
        ] {
            assert!(classify(Path::new(exe)).is_none());
        }
    }
}
