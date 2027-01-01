//! Convert a small vocabulary of package-manager questions into native
//! choices. Never treat terminal contents as a request for a password,
//! a command to run, or arbitrary editable text.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Answer {
    Yes,
    No,
    Keep,
    Replace,
    Choice(u16),
    Abort,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Confirm,
    LongConfirm,
    Configuration,
    Select(u16),
    Unsupported,
}
impl Kind {
    pub(crate) fn supports(self, a: Answer) -> bool {
        use Answer::*;
        match self {
            Self::Confirm | Self::LongConfirm => matches!(a, Yes | No),
            Self::Configuration => matches!(a, Keep | Replace),
            Self::Select(n) => matches!(a, Abort) || matches!(a,Choice(i) if i>0 && i<=n),
            Self::Unsupported => a == Abort,
        }
    }
    pub(super) fn input(self, a: Answer) -> Option<String> {
        if !self.supports(a) {
            return None;
        }
        Some(match (self, a) {
            (Self::LongConfirm, Answer::Yes) => "yes\n".into(),
            (Self::LongConfirm, Answer::No) => "no\n".into(),
            (_, Answer::Yes | Answer::Replace) => "y\n".into(),
            (_, Answer::No | Answer::Keep) => "n\n".into(),
            (_, Answer::Choice(i)) => format!("{i}\n"),
            (_, Answer::Abort) => "\x03".into(),
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Question {
    pub nonce: String,
    pub kind: Kind,
    pub title: String,
    pub detail: Vec<String>,
}
pub(super) fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| {
        !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}')
    }).take(max).collect()
}
fn measurements(log: &str) -> Vec<String> {
    log.lines()
        .rev()
        .filter_map(|line| {
            let line = line.trim();
            let (label, value) = line.split_once(':')?;
            let name = match label.to_ascii_lowercase().as_str() {
                "total download size" | "download size" => "Download",
                "total installed size" => "Installed size",
                "total removed size" | "freed space" => "Freed",
                "net upgrade size" => "Change",
                _ => return None,
            };
            let value = value.trim();
            if !(1..=32).contains(&value.len())
                || !value
                    .bytes()
                    .all(|c| c.is_ascii_digit() || b" kKMGTiB+.,-".contains(&c))
            {
                return None;
            }
            Some(format!("{name}   {value}"))
        })
        .take(4)
        .collect()
}
fn numbered(log: &str) -> Vec<String> {
    let mut result = vec![];
    for line in log.lines() {
        for part in line.split_whitespace() {
            let Some(n) = part.strip_suffix(')').and_then(|n| n.parse::<usize>().ok()) else {
                continue;
            };
            if n > 40 || n != result.len() + 1 {
                continue;
            }
            let Some(rest) = line.split_once(part).map(|(_, v)| v.trim_start()) else {
                continue;
            };
            let Some(name) = rest.split_whitespace().next() else {
                continue;
            };
            if crate::system::safe_name(name)
                || (name.contains('/') && name.split('/').all(crate::system::safe_name))
            {
                result.push(clean(name, 72));
            }
        }
    }
    result
}
pub(super) fn pending(log: &str) -> Option<Question> {
    let last = log.lines().last()?.trim();
    let lower = last.to_ascii_lowercase();
    let contains = |parts: &[&str]| parts.iter().any(|v| lower.contains(v));
    let mut detail = measurements(log);
    let (kind, text) = if contains(&[
        "[sudo] password",
        "password for ",
        "password:",
        "passphrase:",
    ]) {
        (
            Kind::Unsupported,
            "The installer needs a desktop authentication agent",
        )
    } else if lower.contains("(y/i/n/o/d/z)") {
        (
            Kind::Configuration,
            "Replace the locally modified configuration file?",
        )
    } else if contains(&[
        "enter a number",
        "which do you want to use",
        "which do you want to install",
    ]) && lower.ends_with([':', '?'])
    {
        detail = numbered(log);
        if detail.is_empty() {
            (
                Kind::Unsupported,
                "This provider list can’t be displayed safely",
            )
        } else {
            (Kind::Select(detail.len() as u16), "Choose a provider")
        }
    } else if contains(&[
        "[y/n]", "[y/n/", "[yes/no]", "(y/n)", "(yes/no)", "[y/n/?]", "[yn]", "[yes/no/",
    ]) {
        let kind = if contains(&["yes/no"]) {
            Kind::LongConfirm
        } else {
            Kind::Confirm
        };
        let prompt = if contains(&[
            "proceed with installation",
            "install these",
            "install it",
            "install the",
            "proceed with the installation",
        ]) {
            "Install the requested packages and dependencies?"
        } else if contains(&["proceed with removal", "remove these", "uninstall these"]) {
            "Remove the selected packages?"
        } else if contains(&[
            "do you want to continue",
            "proceed with these changes",
            "proceed with transaction",
            "continue?",
            "apply these changes",
            "is this ok",
            "proceed?",
            "apply the changes",
            "make these changes",
        ]) {
            "Apply the proposed package changes?"
        } else if contains(&[
            "replace ",
            "remove ",
            "conflict",
            "import pgp",
            "skip ",
            "add remote",
            "delete ",
            "edit build",
            "build files",
        ]) {
            // Show the specific conflict, never turn it into a generic
            // affirmative "Continue". Strip prompt markers and control text.
            let Some((msg, _)) = last.rsplit_once(['[', '(']) else {
                return None;
            };
            let msg = msg.trim_start_matches([':', ' ']).trim();
            if msg.len() <= 220
                && msg
                    .chars()
                    .all(|c| c.is_alphanumeric() || ".,:;!?+-_/ ()'@=".contains(c))
            {
                return Some(Question {
                    kind,
                    nonce: String::new(),
                    title: clean(msg, 220),
                    detail,
                });
            }
            return Some(unsupported());
        } else {
            return Some(unsupported());
        };
        (kind, prompt)
    } else if lower.ends_with("==>")
        || lower.starts_with("enter a selection")
        || lower.ends_with("[default=n] ?")
    {
        return Some(unsupported());
    } else {
        return None;
    };
    Some(Question {
        nonce: String::new(),
        kind,
        title: text.into(),
        detail,
    })
}
fn unsupported() -> Question {
    Question {
        nonce: String::new(),
        kind: Kind::Unsupported,
        title: "The installer requested an unsupported interactive choice".into(),
        detail: vec![],
    }
}
pub(super) fn rate(line: &str) -> Option<String> {
    let mut previous = "";
    for part in line.split_whitespace() {
        if let Some(unit) = part.strip_suffix("/s") {
            let i = unit.bytes().position(|b| b.is_ascii_alphabetic())?;
            let number = if i == 0 { previous } else { &unit[..i] };
            let value = number.parse::<f64>().ok()?;
            if (0.0..1.0e10).contains(&value)
                && number.len() < 10
                && matches!(
                    &unit[i..],
                    "B" | "KiB" | "MiB" | "GiB" | "kB" | "KB" | "MB" | "GB"
                )
            {
                return Some(format!("{number} {}/s", &unit[i..]));
            }
        }
        previous = part;
    }
    None
}
pub(super) fn failure(log: &str) -> Option<&'static str> {
    let log = log.to_ascii_lowercase();
    let has = |terms: &[&str]| terms.iter().any(|s| log.contains(s));
    Some(
        if has(&[
            "not authorized",
            "not authorised",
            "authentication failed",
            "a password is required",
            "authorization failed",
            "no authentication agent",
            "not permitted",
            "not in the sudoers",
        ]) {
            "Administrator approval was unavailable or declined"
        } else if has(&[
            "could not lock",
            "unable to lock",
            "failed to lock",
            "could not get lock",
            "database is locked",
        ]) {
            "Another package manager is busy"
        } else if has(&[
            "could not resolve",
            "temporary failure resolving",
            "network is unreachable",
            "failed retrieving file",
            "connection timed out",
        ]) {
            "Couldn’t reach the package server"
        } else if has(&[
            "target not found",
            "unable to locate package",
            "no match for argument",
            "package not found",
        ]) {
            "Package unavailable in your configured sources"
        } else if has(&[
            "no space left",
            "insufficient disk space",
            "not enough free disk space",
        ]) {
            "Not enough free space"
        } else if has(&[
            "conflicting files",
            "breaks dependency",
            "unmet dependencies",
            "dependencies could not be satisfied",
        ]) {
            "A file or dependency conflict prevented the change"
        } else if has(&[
            "invalid signature",
            "signature verification failed",
            "unknown trust",
        ]) {
            "Package signature verification failed"
        } else {
            return None;
        },
    )
}
#[test]
fn replies_are_specific_to_the_question_and_cannot_forward_secrets() {
    let q =
        pending("Total Download Size: 125.18 MiB\n:: Proceed with installation? [Y/n] ").unwrap();
    assert_eq!(q.kind, Kind::Confirm);
    assert_eq!(q.detail, ["Download   125.18 MiB"]);
    assert_eq!(q.kind.input(Answer::Yes).as_deref(), Some("y\n"));
    assert!(q.kind.input(Answer::Choice(1)).is_none());
    let q = pending("1) core/one   2) extra/two\nEnter a number (default=1):").unwrap();
    assert_eq!(q.detail, ["core/one", "extra/two"]);
    assert!(!q.kind.supports(Answer::Choice(3)));
    for prompt in [
        "[sudo] password for fred:",
        "Ignore signature? [y/N]",
        "Unknown question? [Y/n]",
    ] {
        let q = pending(prompt).unwrap();
        assert!(!q.kind.supports(Answer::Yes));
        assert!(!q.title.contains("fred"));
    }
    assert_eq!(
        rate("foo   1 MiB  530.1 KiB/s   99%").as_deref(),
        Some("530.1 KiB/s")
    );
    assert!(rate("path/to/file/s").is_none());
}
