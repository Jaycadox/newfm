//! Read-only diagnostics for the draft. Never source a config, run hooks or load a service.
use anyhow::{Context, Result, ensure};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Fstab,
    Shell,
    Mkinit,
    Grub,
    GrubScript,
    Params,
    SystemUnit,
    UserUnit,
    Refind,
    RefindLinux,
    Loader,
    Entry,
    Json,
    Toml,
    Xml,
    Python,
    Ini,
    Hosts,
}
use Check::*;
impl Check {
    pub fn label(self) -> &'static str {
        match self {
            Fstab => "fstab",
            Shell => "Shell",
            Mkinit => "mkinitcpio",
            Grub | GrubScript => "GRUB",
            Params => "Kernel options",
            SystemUnit => "System unit",
            UserUnit => "User unit",
            Refind | RefindLinux => "rEFInd",
            Loader | Entry => "systemd-boot",
            Json => "JSON",
            Toml => "TOML",
            Xml => "XML",
            Python => "Python",
            Ini => "INI",
            Hosts => "Hosts",
        }
    }
    pub fn detect(path: &Path, text: &str) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_lowercase();
        let path = path.to_string_lossy();
        let ext = name.rsplit('.').next()?;
        Some(match name.as_str() {
            "fstab" => Fstab,
            "hosts" => Hosts,
            "grub" | "grub.default" => Grub,
            "grub.cfg" | "custom.cfg" => GrubScript,
            "cmdline" | "cmdline.txt" => Params,
            "refind.conf" => Refind,
            "refind_linux.conf" => RefindLinux,
            "loader.conf" => Loader,
            _ if name.starts_with("mkinitcpio.conf")
                || path.contains("/mkinitcpio.")
                || path.contains("/initcpio/")
                || name == "mkinitcpio" =>
            {
                Mkinit
            }
            _ if path.contains("/default/grub.d/") => Grub,
            _ if path.contains("/loader/entries/") && ext == "conf" => Entry,
            _ if matches!(
                ext,
                "service"
                    | "socket"
                    | "timer"
                    | "mount"
                    | "target"
                    | "path"
                    | "swap"
                    | "slice"
                    | "automount"
                    | "scope"
            ) || path.contains(".service.d/") =>
            {
                if path.contains("/systemd/user/") {
                    UserUnit
                } else {
                    SystemUnit
                }
            }
            _ => match ext {
                "sh" | "bash" | "bashrc" | "bash_profile" | "profile" => Shell,
                "json" => Json,
                "toml" => Toml,
                "xml" | "svg" => Xml,
                "py" | "pyi" => Python,
                "ini" | "desktop" => Ini,
                _ if text.starts_with("#!") && text.lines().next()?.contains("python") => Python,
                _ if text.starts_with("#!") && text.lines().next()?.ends_with("sh") => Shell,
                _ => return None,
            },
        })
    }
}
// Fixed tools and flags. In particular, Bash must not read BASH_ENV.
fn parse_with(tool: &str, args: &[&str], text: &str) -> Result<()> {
    let mut child = Command::new("/usr/bin/timeout")
        .arg("5s")
        .arg(tool)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start syntax checker")?;
    let mut input = child.stdin.take().unwrap();
    let bytes = text.as_bytes().to_owned();
    let writer = std::thread::spawn(move || input.write_all(&bytes));
    let out = child.wait_with_output()?;
    let wrote = writer
        .join()
        .map_err(|_| anyhow::anyhow!("Checker input failed"))?;
    let error = String::from_utf8_lossy(&out.stderr);
    ensure!(
        out.status.success(),
        "{}",
        if error.trim().is_empty() {
            "Checker failed or timed out"
        } else {
            error.trim()
        }
    );
    wrote?;
    Ok(())
}
fn params(s: &str) -> Result<()> {
    ensure!(
        !s.contains(['\n', '\r']),
        "Expected one line of kernel parameters"
    );
    let args = shell_words::split(s).context("Unclosed quote in kernel parameters")?;
    for arg in args {
        ensure!(
            !arg.starts_with('=') && !arg.starts_with("root==") && arg != "root=",
            "Invalid parameter {arg}"
        );
    }
    Ok(())
}
/// Verify real units against the local systemd installation. Drop-ins are
/// fragments, not standalone units. Keep the built-in checks for those.
pub fn draft(kind: Check, path: &Path, text: &str) -> Result<&'static str> {
    let status = run(kind, text)?;
    if !matches!(kind, SystemUnit | UserUnit)
        || path.extension().is_some_and(|x| x == "conf")
        || !Path::new("/usr/bin/systemd-analyze").is_file()
    {
        return Ok(status);
    }
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let unit = dir
        .path()
        .join(path.file_name().context("Missing unit name")?);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&unit)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    let scope = if kind == UserUnit {
        "--user"
    } else {
        "--system"
    };
    let mut cmd = Command::new("/usr/bin/timeout");
    crate::Browser::host_environment(&mut cmd);
    let result = cmd
        .args([
            "6s",
            "/usr/bin/systemd-analyze",
            scope,
            "--man=no",
            "--generators=no",
            "--recursive-errors=no",
            "verify",
        ])
        .arg(&unit)
        .env("SYSTEMD_COLORS", "0")
        .env("SYSTEMD_PAGER", "cat")
        .stdin(Stdio::null())
        .output()?;
    let error =
        String::from_utf8_lossy(&result.stderr).replace(&format!("{}/", dir.path().display()), "");
    ensure!(
        result.status.success() && error.trim().is_empty(),
        "{}",
        if error.trim().is_empty() {
            "systemd verification failed or timed out"
        } else {
            error.trim()
        }
    );
    Ok("systemd verification passed")
}

pub fn run(kind: Check, text: &str) -> Result<&'static str> {
    match kind {
        GrubScript => parse_with("/usr/bin/grub-script-check", &[], text)?,
        Json => {
            serde_json::from_str::<serde_json::Value>(text)?;
        }
        Toml => {
            toml::from_str::<toml::Table>(text)?;
        }
        Xml => {
            roxmltree::Document::parse(text)?;
        }
        Python => parse_with(
            "/usr/bin/python3",
            &[
                "-IS",
                "-c",
                "import ast,sys; ast.parse(sys.stdin.buffer.read().decode('utf8'),filename='draft')",
            ],
            text,
        )?,
        Shell | Mkinit | Grub => {
            parse_with("/usr/bin/bash", &["--noprofile", "--norc", "-n"], text)?;
            for (idx, line) in text.lines().enumerate() {
                let s = line.trim();
                if kind == Grub && s.starts_with("GRUB_CMDLINE_LINUX") {
                    let (_, v) = s
                        .split_once('=')
                        .context(format!("Line {} · Expected an assignment", idx + 1))?;
                    let v = shell_words::split(v)?;
                    ensure!(
                        v.len() <= 1,
                        "Line {} · Quote the kernel arguments",
                        idx + 1
                    );
                    if let Some(v) = v.first() {
                        params(v).with_context(|| format!("Line {}", idx + 1))?;
                    }
                }
                if kind == Mkinit
                    && ["HOOKS", "FILES", "BINARIES", "MODULES"]
                        .iter()
                        .any(|key| s.starts_with(&format!("{key}=")))
                {
                    ensure!(
                        s.split_once('=').unwrap().1.trim_start().starts_with('('),
                        "Line {} · Expected a Bash array",
                        idx + 1
                    );
                }
            }
        }
        Params => params(text.trim())?,
        _ => {
            let mut section = String::new();
            let mut continuation = false;
            let mut braces = 0i32;
            let mut boot = false;
            for (idx, line) in text.lines().enumerate() {
                let n = idx + 1;
                let s = line.trim();
                if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
                    continue;
                }
                let words: Vec<_> = s
                    .split_whitespace()
                    .take_while(|s| !s.starts_with('#'))
                    .collect();
                match kind {
                    Fstab => {
                        ensure!(
                            (4..=6).contains(&words.len()),
                            "Line {n} · Expected 4–6 fields. Escape spaces as \\040"
                        );
                        ensure!(
                            words[1].starts_with('/') || words[2] == "swap" || words[1] == "none",
                            "Line {n} · Mount path must be absolute"
                        );
                        ensure!(
                            words[4..].iter().all(|v| v.parse::<u32>().is_ok()),
                            "Line {n} · Dump and pass fields must be numbers"
                        );
                    }
                    Hosts => ensure!(
                        words.len() >= 2 && words[0].parse::<std::net::IpAddr>().is_ok(),
                        "Line {n} · Expected an IP address and hostname"
                    ),
                    Ini | SystemUnit | UserUnit => {
                        let prev = continuation;
                        continuation = s.ends_with('\\');
                        if prev {
                            continue;
                        }
                        if s.starts_with('[') {
                            ensure!(
                                s.ends_with(']') && s.len() > 2,
                                "Line {n} · Invalid section heading"
                            );
                            section = s[1..s.len() - 1].to_owned();
                            continue;
                        }
                        let (key, value) = s
                            .split_once('=')
                            .context(format!("Line {n} · Expected key=value"))?;
                        ensure!(!key.trim().is_empty(), "Line {n} · Empty key");
                        if kind != Ini {
                            ensure!(!section.is_empty(), "Line {n} · Missing unit section");
                            if key.trim() == "ExecStart" {
                                ensure!(
                                    section == "Service",
                                    "Line {n} · ExecStart belongs in [Service]"
                                );
                            }
                            if key.trim() == "Type" && section == "Service" {
                                ensure!(
                                    matches!(
                                        value.trim(),
                                        "" | "simple"
                                            | "exec"
                                            | "forking"
                                            | "oneshot"
                                            | "dbus"
                                            | "notify"
                                            | "notify-reload"
                                            | "idle"
                                    ),
                                    "Line {n} · Unknown service type"
                                );
                            }
                        }
                    }
                    Refind | RefindLinux => {
                        let tokens = shell_words::split(s)
                            .with_context(|| format!("Line {n} · Unmatched quote"))?;
                        if kind == RefindLinux {
                            ensure!(
                                tokens.len() == 2,
                                "Line {n} · Expected quoted label and kernel options"
                            );
                            params(&tokens[1])?;
                        } else {
                            if let Some(key) = tokens.first() {
                                match key.to_lowercase().as_str() {
                                    "timeout" | "screensaver" => ensure!(
                                        tokens.get(1).is_some_and(|v| v.parse::<i32>().is_ok()),
                                        "Line {n} · Expected a number"
                                    ),
                                    "menuentry" | "submenuentry" => ensure!(
                                        tokens.len() >= 3
                                            && tokens.last().is_some_and(|v| v == "{"),
                                        "Line {n} · Expected a menu title and opening brace"
                                    ),
                                    "options" | "add_options" => params(&tokens[1..].join(" "))
                                        .with_context(|| format!("Line {n}"))?,
                                    "loader" | "initrd" | "include" => {
                                        ensure!(tokens.len() >= 2, "Line {n} · Missing path")
                                    }
                                    _ => (),
                                }
                            }
                            for t in tokens {
                                match t.as_str() {
                                    "{" => braces += 1,
                                    "}" => braces -= 1,
                                    _ => (),
                                };
                                ensure!(braces >= 0, "Line {n} · Unexpected closing brace");
                            }
                        }
                    }
                    Loader | Entry => {
                        let (key, v) = s
                            .split_once(char::is_whitespace)
                            .context(format!("Line {n} · Expected directive and value"))?;
                        let v = v.trim();
                        if kind == Entry && matches!(key, "linux" | "efi" | "initrd" | "uki") {
                            ensure!(
                                v.starts_with('/'),
                                "Line {n} · Expected an absolute boot path"
                            );
                            boot |= key != "initrd";
                        }
                        if key == "options" {
                            params(v).with_context(|| format!("Line {n}"))?;
                        }
                        if key == "timeout" {
                            ensure!(
                                matches!(v, "menu-force" | "menu-hidden" | "menu-disabled")
                                    || v.parse::<u64>().is_ok(),
                                "Line {n} · Invalid timeout"
                            );
                        }
                    }
                    _ => unreachable!(),
                }
            }
            ensure!(braces == 0, "Unclosed menu block");
            ensure!(!continuation, "Unfinished continuation");
            ensure!(kind != Entry || boot, "Missing linux, efi or uki directive");
            ensure!(
                !matches!(kind, SystemUnit | UserUnit) || !section.is_empty(),
                "Missing unit section"
            );
            return Ok("Structure OK");
        }
    }
    Ok("Syntax OK")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detect_and_check() {
        for (path, kind, valid, bad) in [
            (
                "/etc/fstab",
                Fstab,
                "UUID=1 / ext4 defaults 0 1",
                "dev relative ext4 defaults",
            ),
            (
                "/etc/default/grub",
                Grub,
                "GRUB_CMDLINE_LINUX=\"quiet root=/dev/x\"",
                "GRUB_CMDLINE_LINUX=\"root=\"",
            ),
            (
                "/etc/mkinitcpio.conf",
                Mkinit,
                "HOOKS=(base udev)",
                "HOOKS=(base",
            ),
            ("loader/loader.conf", Loader, "timeout 4", "timeout soon"),
            (
                "/boot/loader/entries/linux.conf",
                Entry,
                "linux /vmlinuz\noptions quiet",
                "linux missing",
            ),
            (
                "refind.conf",
                Refind,
                "menuentry Linux {\n loader /vmlinuz\n}",
                "menuentry X {",
            ),
            (
                "refind_linux.conf",
                RefindLinux,
                "\"Boot\" \"root=/dev/x\"",
                "bad",
            ),
            ("/etc/kernel/cmdline", Params, "root=/dev/x quiet", "=value"),
            (
                "/etc/systemd/system/xyz.service",
                SystemUnit,
                "[Service]\nExecStart=/bin/true",
                "[Service]\nType=bad",
            ),
            (
                "/etc/systemd/user/xyz.service",
                UserUnit,
                "[Service]\nType=exec",
                "[Unit]\nExecStart=bad",
            ),
            ("x.json", Json, "{}", "{"),
            ("x.xml", Xml, "<r/>", "<r>"),
            ("x.toml", Toml, "a=2", "[]"),
            ("x.ini", Ini, "[a]\nb=2", "[bad"),
            ("hosts", Hosts, "::1 localhost", "bad localhost"),
        ] {
            assert_eq!(Check::detect(Path::new(path), valid), Some(kind));
            assert!(run(kind, valid).is_ok(), "{path}");
            assert!(run(kind, bad).is_err(), "{path}");
        }
    }
    #[test]
    fn shell_checks_do_not_run_commands() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("unexpected");
        run(Shell, &format!("touch {}\n", file.display())).unwrap();
        assert!(!file.exists());
    }
}
