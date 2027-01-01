//! Text saves never operate on the bounded, lossy preview buffer.
use crate::{admin, files};
use anyhow::{Context, Result, ensure};
use gio::prelude::*;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;
const LIMIT: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Version {
    dev: u64,
    ino: u64,
    stamp: i64,
    hash: blake3::Hash,
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
enum Encoding {
    Utf8,
    Bom,
    Utf16(bool),
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Format {
    encoding: Encoding,
    crlf: bool,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Source {
    pub text: String,
    pub version: Version,
    pub format: Format,
}
fn read(path: &Path) -> Result<(Vec<u8>, Version)> {
    use rustix::fs::OFlags;
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.len() <= LIMIT,
        "Editing requires a regular file up to 8 MiB"
    );
    let mut b = Vec::with_capacity(m.len() as usize);
    (&mut f).take(LIMIT + 1).read_to_end(&mut b)?;
    ensure!(
        m.len() == b.len() as u64 && files::stamp(&m) == files::stamp(&f.metadata()?),
        "File changed while reading"
    );
    let v = Version {
        dev: m.dev(),
        ino: m.ino(),
        stamp: files::stamp(&m),
        hash: blake3::hash(&b),
    };
    Ok((b, v))
}
pub fn open(path: &Path) -> Result<Source> {
    let (bytes, version) = read(path)?;
    let (text, encoding) = if bytes.starts_with(&[255, 254]) || bytes.starts_with(&[254, 255]) {
        ensure!(bytes.len() % 2 == 0, "Incomplete UTF-16 file");
        let little = bytes[0] == 255;
        let words = bytes[2..].chunks_exact(2).map(|b| {
            if little {
                u16::from_le_bytes([b[0], b[1]])
            } else {
                u16::from_be_bytes([b[0], b[1]])
            }
        });
        (
            char::decode_utf16(words).collect::<Result<String, _>>()?,
            Encoding::Utf16(little),
        )
    } else {
        let mut s = String::from_utf8(bytes).context("Editing requires UTF-8 or UTF-16 text")?;
        let enc = if s.starts_with('\u{feff}') {
            s.remove(0);
            Encoding::Bom
        } else {
            Encoding::Utf8
        };
        (s, enc)
    };
    ensure!(!text.contains('\0'), "Binary file");
    let crlf = text.contains("\r\n");
    ensure!(
        !crlf || text.matches('\n').count() == text.matches("\r\n").count(),
        "Mixed line endings. Normalize them before editing."
    );
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    ensure!(
        !text.contains('\r'),
        "Mixed line endings. Normalize them before editing."
    );
    Ok(Source {
        text,
        version,
        format: Format { encoding, crlf },
    })
}
impl Format {
    fn encode(self, text: &str) -> Vec<u8> {
        let converted;
        let text = if self.crlf {
            converted = text.replace('\n', "\r\n");
            &converted
        } else {
            text
        };
        match self.encoding {
            Encoding::Utf8 => text.as_bytes().to_vec(),
            Encoding::Bom => [b"\xef\xbb\xbf", text.as_bytes()].concat(),
            Encoding::Utf16(le) => std::iter::once(0xfeff)
                .chain(text.encode_utf16())
                .flat_map(|v| if le { v.to_le_bytes() } else { v.to_be_bytes() })
                .collect(),
        }
    }
}

pub enum Method {
    Normal,
    Polkit,
    Sudo(Zeroizing<String>),
}
pub fn save(
    path: &Path,
    version: Option<Version>,
    format: Format,
    text: &str,
    method: Method,
) -> Result<Version> {
    let bytes = format.encode(text);
    ensure!(bytes.len() as u64 <= LIMIT, "Draft exceeds 8 MiB");
    if let Some(expected) = version {
        let file = match &method {
            Method::Polkit => admin::authorize(path)?,
            _ => gio::File::for_path(path),
        };
        let info = file.query_info(
            "etag::value",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )?;
        let (_, actual) = read(path)?;
        ensure!(
            actual == expected,
            "File changed on disk. Save a copy to keep both versions"
        );
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.nlink() == 1 && meta.mode() & 0o6000 == 0,
            "Save a separate copy of linked or special-permission files"
        );
        if let Method::Sudo(password) = method {
            sudoedit(path, &bytes, expected.hash, password)?;
        } else {
            file.replace_contents(
                &bytes,
                info.etag().as_deref(),
                false,
                gio::FileCreateFlags::NONE,
                gio::Cancellable::NONE,
            )?;
        }
    } else {
        let parent = path.parent().context("Choose a file name")?;
        // Save As promises a private, user-owned copy. Never strand it as root:0600.
        ensure!(matches!(method, Method::Normal), "Choose a writable folder");
        let mut tmp = tempfile::Builder::new()
            .prefix(".newfm-")
            .tempfile_in(parent)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path)?;
    }
    let (_, v) = read(path).context("Could not verify the saved file")?;
    ensure!(
        v.hash == blake3::hash(&bytes),
        "Saved contents could not be verified"
    );
    Ok(v)
}

// sudoedit runs this editor as the calling user. Only sudoedit writes to the
// privileged destination. The password travels through stdin only.
fn sudoedit(
    path: &Path,
    bytes: &[u8],
    expected: blake3::Hash,
    mut password: Zeroizing<String>,
) -> Result<()> {
    ensure!(
        !password.contains(['\n', '\r', '\0']),
        "Invalid password input"
    );
    let dir = tempfile::Builder::new()
        .prefix("newfm-edit-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let helper = dir.path().join("editor");
    std::os::unix::fs::symlink(crate::worker::current_exe()?, &helper)?;
    let data = dir.path().join("draft");
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&data)?
        .write_all(bytes)?;
    let mut cmd = Command::new("/usr/bin/sudo");
    crate::Browser::host_environment(&mut cmd);
    let mut child = cmd
        .args(["-S", "-k", "-p", "", "-e", "--"])
        .arg(path)
        .env(
            "SUDO_EDITOR",
            format!(
                "{} --newfm-apply {} {}",
                helper.display(),
                data.display(),
                expected
            ),
        )
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    password.push('\n');
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(password.as_bytes());
    }
    drop(password);
    ensure!(child.wait()?.success(), "sudoedit did not save this file");
    Ok(())
}
pub fn apply_copy() -> Result<()> {
    ensure!(
        rustix::process::geteuid().as_raw() != 0,
        "Editor must run without privileges"
    );
    let args = std::env::args_os().skip(2).collect::<Vec<_>>();
    let [draft, hash, temporary] = args.as_slice() else {
        anyhow::bail!("Invalid editor arguments")
    };
    let (bytes, _) = read(Path::new(draft))?;
    let (_, v) = read(Path::new(temporary))?;
    ensure!(
        v.hash.to_string() == hash.to_string_lossy(),
        "Original file changed"
    );
    let mut f = fs::OpenOptions::new()
        .write(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(temporary)?;
    let m = f.metadata()?;
    ensure!(
        m.ino() == v.ino
            && m.dev() == v.dev
            && m.nlink() == 1
            && m.uid() == rustix::process::geteuid().as_raw(),
        "Invalid temporary file"
    );
    f.set_len(0)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_document_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("script");
        for encoding in [
            Encoding::Utf8,
            Encoding::Bom,
            Encoding::Utf16(true),
            Encoding::Utf16(false),
        ] {
            let format = Format {
                encoding,
                crlf: true,
            };
            let content = format!("{}終\n", "hello 🦀\n".repeat(20000));
            fs::write(&path, format.encode(&content)).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
            let doc = open(&path).unwrap();
            assert_eq!(doc.text, content);
            save(
                &path,
                Some(doc.version),
                doc.format,
                &(content.clone() + "new"),
                Method::Normal,
            )
            .unwrap();
            assert_eq!(fs::read(&path).unwrap(), format.encode(&(content + "new")));
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o750);
        }
    }
    #[test]
    fn save_guards_and_private_copy() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("file");
        fs::write(&path, "initial").unwrap();
        let source = open(&path).unwrap();
        fs::write(&path, "changed").unwrap();
        let attempt = |p: &Path, v| save(p, v, source.format, "draft", Method::Normal);
        assert!(attempt(&path, Some(source.version)).is_err());
        assert!(attempt(&path, None).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed");
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(open(&link).is_err());
        assert!(attempt(&link, None).is_err());
        let copy = d.path().join("copy");
        attempt(&copy, None).unwrap();
        assert_eq!(copy.metadata().unwrap().mode() & 0o077, 0);
        assert_eq!(fs::read_to_string(copy).unwrap(), "draft");
        for invalid in [&b"mixed\r\nlines\n"[..], b"\xff", b"a\0b"] {
            fs::write(&path, invalid).unwrap();
            assert!(open(&path).is_err());
        }
    }
}
