//! Literal host tool invocations shared by the system managers. Privileged
//! transactions authenticate through a graphical agent or cached credentials.
//! An installer's raw terminal can never request credentials through NewFM.
use crate::{
    Browser, helper,
    runner::{self, Plan},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

pub fn command(program: &str) -> Result<Command> {
    let bin = runner::executable(program).with_context(|| format!("{program} is unavailable"))?;
    let mut cmd = Command::new(bin);
    Browser::host_environment(&mut cmd);
    cmd.env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .env("NO_COLOR", "1")
        .env("PAGER", "cat")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null());
    Ok(cmd)
}
pub fn read(program: &str, args: &[&str]) -> Result<String> {
    query(program, args, 8, 16 << 20, &[0])
}
pub fn query(
    program: &str,
    args: &[&str],
    seconds: u64,
    limit: usize,
    ok: &[i32],
) -> Result<String> {
    let mut cmd = command(program)?;
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (status, data, errors) = helper::capture(&mut cmd, Duration::from_secs(seconds), limit)
        .with_context(|| format!("{program} · query did not finish"))?;
    if !status.code().is_some_and(|n| ok.contains(&n)) {
        let message = String::from_utf8_lossy(if errors.is_empty() { &data } else { &errors });
        let detail = message
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        bail!(
            "{program} · {status}  {}",
            detail.chars().take(260).collect::<String>()
        )
    }
    Ok(String::from_utf8(data)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && !name.starts_with(['-', '.'])
        && !name.contains("..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+~_@:%.-".contains(&c))
}
pub fn trusted(bin: &str) -> Option<PathBuf> {
    if !safe_name(bin) {
        return None;
    }
    [
        "/usr/bin",
        "/usr/sbin",
        "/bin",
        "/sbin",
        "/run/current-system/sw/bin",
    ]
    .iter()
    .map(|d| Path::new(d).join(bin))
    .find(|p| p.is_file() && crate::doctor::executable(p))
}
pub fn plan(bin: &str, root: bool) -> Result<Plan> {
    ensure!(safe_name(bin), "Invalid program name");
    if !root {
        return Ok(Plan::new(
            runner::executable(bin).with_context(|| format!("Install {bin} first"))?,
        ));
    }
    let path = trusted(bin).with_context(|| format!("Missing system executable · {bin}"))?;
    if rustix::process::geteuid().is_root() {
        return Ok(Plan::new(path));
    }
    let mut result = if let Some(agent) = trusted("pkexec") {
        let mut command = Plan::new(agent);
        command.arg("--disable-internal-agent");
        command
    } else if let Some(sudo) = trusted("sudo") {
        let mut command = Plan::new(sudo);
        let askpass =
            std::env::var_os("SUDO_ASKPASS").is_some_and(|bin| Path::new(&bin).is_absolute());
        command.args([if askpass { "-A" } else { "-n" }, "--"]);
        command
    } else {
        let mut command =
            Plan::new(trusted("doas").context("Administrator approval is unavailable")?);
        command.args(["-n", "--"]);
        command
    };
    result.arg(path);
    Ok(result)
}
#[test]
fn system_program_names_are_literal() {
    for name in [
        "-o",
        "../danger",
        "alpha*",
        "\n",
        "alpha;command",
        "foo/bar",
        "",
    ] {
        assert!(!safe_name(name))
    }
    for name in [
        "pkg:amd64",
        "unit@instance.service",
        "org.gnome.Clock",
        "foo-git",
        "libstdc++6",
    ] {
        assert!(safe_name(name))
    }
}
