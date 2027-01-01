//! Derive fixed, safe status labels from the last lines already parsed by
//! the terminal. Never forward arbitrary tool output or password prompts.
use std::time::{Duration, Instant};

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Stage {
    pub label: &'static str,
    pub percent: Option<u8>,
}
impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)?;
        if let Some(pct) = self.percent {
            write!(f, " · {pct}%")?;
        }
        Ok(())
    }
}
pub struct Setup {
    installer: bool,
    last: Option<Instant>,
    pub stage: Option<Stage>,
    finished: bool,
}
impl Setup {
    pub fn new(installer: bool) -> Self {
        Self {
            installer,
            last: None,
            stage: installer.then_some(Stage {
                label: "Starting installer",
                percent: None,
            }),
            finished: false,
        }
    }
    pub fn update(&mut self, screen: &vt100::Screen) -> bool {
        if self.finished
            || self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
        {
            return false;
        }
        self.last = Some(Instant::now());
        let row = screen.cursor_position().0;
        let text = screen.contents_between(row.saturating_sub(3), 0, row, screen.size().1.get());
        self.observe(&text)
    }
    fn observe(&mut self, text: &str) -> bool {
        let before = self.stage;
        for line in text.lines().rev() {
            let line = line.to_ascii_lowercase();
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let any = |terms: &[&str]| terms.iter().any(|t| line.contains(t));
            let percent = percentage(line);
            let label = if self.installer && any(&["[sudo]", "password", "[y/n]", "[y/n/"]) {
                "Waiting for input"
            } else if any(&[
                "downloading",
                "retrieving packages",
                "resuming...",
                "fetching",
            ]) {
                if line.contains("proton") {
                    "Downloading Proton"
                } else if any(&["runtime", "sniper", "soldier", "scout"]) {
                    "Downloading runtime"
                } else {
                    "Downloading"
                }
            } else if any(&["extracting", "unpacking", "decompressing"]) {
                "Unpacking"
            } else if any(&[
                "verifying",
                "checking package",
                "checking keys",
                "checking integrity",
                "sha256 is ok",
                "sha512 is ok",
            ]) {
                "Verifying"
            } else if any(&[
                "installing",
                "setting up",
                "applying partial update",
                "restoring runtime",
                "processing package",
                "upgrading",
            ]) {
                "Installing"
            } else if self.installer && percent.is_some() {
                if any(&["/s", " mib", " kib", " kb", " mb"]) {
                    "Downloading"
                } else {
                    "Installing"
                }
            } else if !self.installer
                && any(&[
                    "protonfixes",
                    "wineserver:",
                    "wine:",
                    "launching game",
                    "pressure-vessel",
                    "proton: upgrading",
                    "steam-runtime-launcher-service",
                ])
            {
                // Don't keep interpreting the Windows program's own output.
                self.finished = true;
                self.stage = None;
                break;
            } else if !self.installer
                && any(&[
                    "is up to date",
                    "mtree is ok",
                    "using umu",
                    "using ge-proton",
                    "using proton",
                ])
            {
                self.stage = None;
                break;
            } else {
                continue;
            };
            self.stage = Some(Stage { label, percent });
            break;
        }
        before != self.stage
    }
}
fn percentage(line: &str) -> Option<u8> {
    let (s, _) = line.rsplit_once('%')?;
    let text = s
        .trim_end()
        .rsplit(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()?;
    let n = text.parse::<f32>().ok()?;
    (n <= 100.).then_some(n as u8)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phases_do_not_guess_percentages_or_echo_prompts() {
        let mut s = Setup::new(true);
        assert!(s.observe(" [sudo] password for sample: "));
        assert_eq!(s.stage.unwrap().to_string(), "Waiting for input");
        assert!(s.observe(":: Retrieving packages...\n wine  23 MiB 3 MiB/s [###] 54%"));
        assert_eq!(s.stage.unwrap().to_string(), "Downloading · 54%");
        assert!(!s.observe("irrelevant"));
        assert!(s.observe("checking package integrity [###] 100%"));
        assert_eq!(s.stage.unwrap().label, "Verifying");
        assert_eq!(percentage("999%"), None);
        let mut s = Setup::new(false);
        assert!(s.observe("INFO: Downloading GE-Proton9-8.tar.gz..."));
        assert_eq!(s.stage.unwrap().to_string(), "Downloading Proton");
        assert!(s.observe("INFO: Extracting proton ..."));
        assert!(s.observe("INFO: Downloading sniper (1.0)..."));
        assert_eq!(s.stage.unwrap().label, "Downloading runtime");
        assert!(s.observe("INFO: Using UMU-Proton"));
        assert!(s.stage.is_none());
    }
}
