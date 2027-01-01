//! Suggestions come from local aliases, configured cloud accounts, known
//! mounts and the desktop network browser. Never enumerate addresses or
//! try logging into a discovered machine.
use super::*;
use std::io::Read;
#[derive(Clone, Debug)]
pub struct Suggestion {
    pub address: Address,
    pub source: &'static str,
}
fn add(items: &mut Vec<Suggestion>, protocol: Protocol, host: &str, source: &'static str) {
    if items.len() < 128
        && let Ok(address) = Address::read(host, protocol)
        && !items.iter().any(|old| old.address.uri == address.uri)
    {
        items.push(Suggestion { address, source });
    }
}

fn aliases(input: &str, items: &mut Vec<Suggestion>) {
    for line in input.lines() {
        let line = line.trim_start();
        let Some(tag) = line.get(..4) else { continue };
        if !tag.eq_ignore_ascii_case("host") || !line[4..].starts_with([' ', '=', '\t']) {
            continue;
        }
        let names = line[4..].trim_start_matches([' ', '=', '\t']);
        for item in names
            .split('#')
            .next()
            .unwrap_or_default()
            .split_whitespace()
        {
            let name = item.trim_matches('"');
            if !name.contains(['*', '?', '!', ':', '/', '@', '%']) {
                add(items, Protocol::Ssh, name, "SSH config");
            }
        }
    }
}
pub fn local() -> Vec<Suggestion> {
    let mut items = Vec::new();
    let path = crate::files::home().join(".ssh/config");
    if let Ok(f) = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        && f.metadata().is_ok_and(|m| m.is_file())
    {
        let mut raw = String::new();
        if f.take(256 << 10).read_to_string(&mut raw).is_ok() {
            aliases(&raw, &mut items)
        }
    }
    if let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") {
        for line in mounts.lines() {
            let Some((_, right)) = line.split_once(" - ") else {
                continue;
            };
            let mut it = right.split_whitespace();
            let (Some(kind), Some(source)) = (it.next(), it.next()) else {
                continue;
            };
            if source.starts_with("newfm-") {
                continue;
            }
            let source = crate::storage::decoded(source);
            match kind {
                "cifs" | "smb3" | "smbfs" if source.starts_with("//") => {
                    add(&mut items, Protocol::Smb, &source, "Mounted")
                }
                "nfs" | "nfs4" => add(&mut items, Protocol::Nfs, &source, "Mounted"),
                "fuse.sshfs" => add(
                    &mut items,
                    Protocol::Ssh,
                    source.strip_suffix(':').unwrap_or(&source),
                    "Mounted",
                ),
                _ => {}
            }
        }
    }
    // These are display suggestions, not connection attempts.
    items
}

fn desktop(input: &str, items: &mut Vec<Suggestion>) {
    for line in input.lines() {
        let Some(raw) = line
            .split_once("standard::target-uri=")
            .map(|(_, s)| s.trim())
        else {
            continue;
        };
        let uri = raw.split(", ").next().unwrap_or(raw);
        if uri.starts_with("smb://") && uri.trim_end_matches('/').matches('/').count() == 2 {
            // Share browsers advertise the server; the user still chooses a share.
            let name = uri.trim_end_matches('/');
            if let Ok(mut address) = Address::read(&format!("{name}/share"), Protocol::Smb) {
                address.uri = format!("{name}/");
                address.folder = "/".into();
                if !items.iter().any(|s| s.address.uri == address.uri) && items.len() < 128 {
                    items.push(Suggestion {
                        address,
                        source: "Network",
                    })
                }
            }
        } else if uri.contains("://") {
            add(items, Protocol::Smb, uri, "Network")
        }
    }
}
pub fn advertised() -> Vec<Suggestion> {
    let mut items = Vec::new();
    if let Ok(remotes) = crate::system::query(
        "rclone",
        &["listremotes", "--ask-password=false"],
        3,
        128 << 10,
        &[0],
    ) {
        for remote in remotes.lines().take(64).filter(|v| v.ends_with(':')) {
            add(&mut items, Protocol::Cloud, remote, "rclone")
        }
    }
    if let Ok(entries) = crate::system::query(
        "gio",
        &["list", "-a", "standard::target-uri", "network:///"],
        4,
        512 << 10,
        &[0],
    ) {
        desktop(&entries, &mut items)
    }
    items
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suggestions_only_use_safe_concrete_names() {
        let mut names = vec![];
        aliases(
            "Host one two !x *.example -option\n  HostName unrelated\nHost = two # three\n  HOST=studio\nMatch exec \"true\"",
            &mut names,
        );
        assert_eq!(
            names
                .iter()
                .map(|i| i.address.host.as_str())
                .collect::<Vec<_>>(),
            ["one", "two", "studio"]
        );
        desktop(
            "server\t0\t(shortcut)\tstandard::target-uri=smb://nas/\nshare\tstandard::target-uri=davs://desk/photos\nx\tstandard::target-uri=file:///tmp\nx\tstandard::target-uri=smb://guest:pw@nas/photos",
            &mut names,
        );
        assert_eq!(names.len(), 5);
        assert_eq!(names[3].address.uri, "smb://nas/");
        assert_eq!(names[4].address.uri, "davs://desk/photos");
    }
}
