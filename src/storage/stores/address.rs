//! Turn the user's address into a closed choice of transports. Never save
//! passwords, URI queries or mount options. Do not treat a host as a command.
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Protocol {
    #[default]
    Ssh,
    Smb,
    Davs,
    Sftp,
    Nfs,
    Dav,
    Ftp,
    Ftps,
    Afp,
    Cloud,
}
use Protocol::*;
impl Protocol {
    pub const ALL: [Self; 10] = [Ssh, Smb, Davs, Sftp, Nfs, Cloud, Dav, Ftps, Ftp, Afp];
    pub fn scheme(self) -> &'static str {
        match self {
            Ssh => "ssh",
            Smb => "smb",
            Davs => "davs",
            Sftp => "sftp",
            Nfs => "nfs",
            Dav => "dav",
            Ftp => "ftp",
            Ftps => "ftps",
            Afp => "afp",
            Cloud => "rclone",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Ssh => "SSH",
            Smb => "Windows share",
            Davs => "WebDAV",
            Sftp => "SFTP",
            Nfs => "NFS",
            Dav => "WebDAV (HTTP)",
            Ftp => "FTP",
            Ftps => "FTPS",
            Afp => "Apple share",
            Cloud => "Cloud",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Ssh => "terminal",
            Smb => "folder-network",
            Nfs => "hard-drive",
            Cloud | Davs | Dav => "globe",
            _ => "server",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Ssh => "user@host, SSH alias or ssh://host:2222/folder",
            Smb => "smb://server/share or \\\\server\\share",
            Davs => "https://server/remote.php/dav/files/user",
            Sftp => "sftp://user@host:2222/folder",
            Nfs => "nfs://server/export",
            Dav => "http://server/path",
            Ftp => "ftp://user@host/folder",
            Ftps => "ftps://user@host/folder",
            Afp => "afp://server/share",
            Cloud => "Configured rclone remote, e.g. Drive:Photos",
        }
    }
    pub fn managed(self) -> bool {
        matches!(self, Ssh | Cloud)
    }
    pub fn shell(self) -> bool {
        matches!(self, Ssh | Sftp)
    }
    pub fn plain(self) -> bool {
        matches!(self, Dav | Ftp)
    }
    fn parse(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "ssh" | "sshfs" => Ssh,
            "sftp" => Sftp,
            "smb" | "cifs" | "smb3" => Smb,
            "nfs" | "nfs4" => Nfs,
            "afp" => Afp,
            "davs" | "webdavs" | "https" => Davs,
            "dav" | "webdav" | "http" => Dav,
            "ftp" => Ftp,
            "ftps" => Ftps,
            "rclone" => Cloud,
            _ => bail!("Choose a supported connection type"),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Address {
    pub protocol: Protocol,
    pub uri: String,
    pub host: String,
    pub user: String,
    pub port: Option<u16>,
    pub folder: String,
}

fn decode(text: &str) -> Result<String> {
    let decoded = percent_decode_str(text)
        .decode_utf8()
        .context("Use a UTF-8 address")?;
    ensure!(
        !decoded.chars().any(char::is_control),
        "Remove control characters"
    );
    Ok(decoded.into_owned())
}
fn part(s: &str) -> bool {
    !s.starts_with('-')
        && s.len() <= 255
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '$'))
}

impl Address {
    pub fn read(text: &str, preferred: Protocol) -> Result<Self> {
        let text = text.trim();
        ensure!(!text.is_empty(), "Enter a server address");
        ensure!(
            text.len() <= 2048 && !text.chars().any(char::is_control),
            "Check the server address"
        );
        let (proto, mut rest) = if let Some(t) = text
            .strip_prefix("\\\\")
            .or_else(|| text.strip_prefix("//"))
        {
            (Smb, t.replace('\\', "/"))
        } else if let Some((s, t)) = text.split_once("://") {
            (Protocol::parse(s)?, t.to_owned())
        } else {
            (preferred, text.to_owned())
        };
        if proto == Cloud
            && let Some((alias, path)) = rest.split_once(':')
        {
            ensure!(!alias.contains('/'), "Enter a configured cloud remote");
            rest = format!("{alias}/{}", path.trim_start_matches('/'));
        } else if matches!(proto, Ssh | Nfs)
            && let Some((host, path)) = rest.split_once(":/")
            && !host.contains('/')
        {
            rest = format!("{host}/{path}");
        }
        ensure!(
            !rest.contains(['?', '#', '\\']),
            "Use a plain server and folder address without links or query parameters"
        );
        let mut url = Url::parse(&format!("{}://{rest}", proto.scheme()))
            .context("Check the server address and port")?;
        ensure!(
            url.password().is_none(),
            "Remove the password from this address. Use the password field instead."
        );
        let host = decode(url.host_str().context("Enter a server name")?)?;
        let ipv6 = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .is_some_and(|h| h.parse::<std::net::Ipv6Addr>().is_ok());
        let user = decode(url.username())?;
        ensure!(
            !host.is_empty()
                && !matches!(host.as_str(), "." | "..")
                && (part(&host) || ipv6 || proto == Cloud && part(&host.replace(' ', "_"))),
            "Check the server name"
        );
        ensure!(
            part(&user)
                || (!proto.shell()
                    && !user.starts_with('-')
                    && user.len() <= 255
                    && user
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._@$; -+".contains(c))),
            "Check the account name"
        );
        let mut folder = decode(url.path())?;
        ensure!(
            folder.is_empty() || folder.starts_with('/'),
            "Use an absolute folder path"
        );
        ensure!(
            !folder.split('/').any(|c| matches!(c, "." | "..")),
            "Use a direct folder path"
        );
        while folder.len() > 1 && folder.ends_with('/') {
            folder.pop();
        }
        if proto == Cloud {
            ensure!(
                user.is_empty() && url.port().is_none() && !ipv6,
                "Use a configured rclone remote"
            );
        }
        if proto == Smb {
            ensure!(folder.len() > 1, "Enter a share, such as //server/photos")
        }
        if proto == Nfs {
            ensure!(
                user.is_empty() && !folder.is_empty(),
                "Enter the path exported by the NFS server"
            )
        }
        ensure!(url.port() != Some(0), "Port must be between 1 and 65535");
        if proto != Ssh && folder.is_empty() {
            folder = "/".into();
        }
        url.set_path(&folder.replace('%', "%25"));
        Ok(Self {
            protocol: proto,
            uri: url.to_string(),
            host,
            user,
            port: url.port(),
            folder,
        })
    }
    pub fn name(&self) -> String {
        if matches!(self.protocol, Ssh | Sftp | Cloud) {
            return self.host.clone();
        }
        self.folder
            .split('/')
            .rfind(|s| !s.is_empty())
            .unwrap_or(&self.host)
            .to_owned()
    }
    pub fn caption(&self) -> String {
        let host = if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        };
        let port = self.port.map_or_else(String::new, |p| format!(":{p}"));
        format!("{host}{port}{}", self.folder)
    }
    pub fn key(&self) -> String {
        blake3::hash(self.uri.as_bytes()).to_hex()[..32].to_owned()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_urls_and_unc_preserve_remote_paths() {
        for (input, prefer, kind, host, folder) in [
            ("dev-laptop", Ssh, Ssh, "dev-laptop", ""),
            ("ssh://alice@dev-laptop:2222/", Smb, Ssh, "dev-laptop", "/"),
            (
                "alice@dev-laptop:/Test Folder",
                Ssh,
                Ssh,
                "dev-laptop",
                "/Test Folder",
            ),
            (
                "ssh://a@[2001:db8::1]:2234/notes",
                Smb,
                Ssh,
                "[2001:db8::1]",
                "/notes",
            ),
            (r"\\NAS\Public\June", Ssh, Smb, "NAS", "/Public/June"),
            ("//NAS/Media", Smb, Smb, "NAS", "/Media"),
            (
                "https://cloud/part%20one/folder",
                Ssh,
                Davs,
                "cloud",
                "/part one/folder",
            ),
            ("sftp://host/50%25", Ssh, Sftp, "host", "/50%"),
            ("nas:/pool", Nfs, Nfs, "nas", "/pool"),
            ("Drive:Images", Cloud, Cloud, "Drive", "/Images"),
            ("ftp://server", Ssh, Ftp, "server", "/"),
        ] {
            let a = Address::read(input, prefer).unwrap();
            assert_eq!(
                (a.protocol, a.host.as_str(), a.folder.as_str()),
                (kind, host, folder),
                "{input}"
            );
            assert_eq!(Address::read(&a.uri, kind).unwrap(), a);
        }
        assert_ne!(
            Address::read("desk", Ssh).unwrap().key(),
            Address::read("desk/", Ssh).unwrap().key()
        );
    }
    #[test]
    fn connections_cannot_inject_options_or_persist_a_secret() {
        for v in [
            "-F",
            "-oProxyCommand=x",
            "ssh://-i@host",
            "ssh://host;id",
            "user:pw@dev",
            "http://user:pw@nas/share",
            "smb://server",
            "sftp://h/a?token=password",
            "ssh://%2dflag",
            "ssh://host/line%0aend",
            "ssh://a%40b@host",
            "file:///etc",
            "ftp://h:0/",
            "ssh://user@evil host",
        ] {
            assert!(Address::read(v, Ssh).is_err(), "{v}");
        }
    }
}
