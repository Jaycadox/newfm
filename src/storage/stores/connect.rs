//! Explicit connections only. SSHFS uses the user's OpenSSH agent/config and
//! known host keys. Other desktop protocols use a transient GVfs operation.
use super::*;
use crate::{helper, system};
use std::{os::unix::fs::DirBuilderExt, process::Command, time::Duration};
use zeroize::Zeroizing;

fn private_dir(p: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let m = fs::symlink_metadata(p)?;
    ensure!(
        m.is_dir() && m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o077 == 0,
        "Expected a private directory at {}",
        p.display()
    );
    Ok(())
}

fn mounted(run: &Path, a: &Address, table: &str, read_only: bool) -> Result<bool> {
    let mount = direct(run, &a.key());
    let name = format!("newfm-{}", a.key());
    let mut found = false;
    for line in table.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = left.split_whitespace();
        if !fields
            .nth(4)
            .is_some_and(|p| Path::new(&crate::storage::decoded(p)) == mount)
        {
            continue;
        }
        let mut r = right.split_whitespace();
        let fs = if a.protocol == Protocol::Ssh {
            "fuse.sshfs"
        } else {
            "fuse.rclone"
        };
        ensure!(
            !found && r.next() == Some(fs) && r.next() == Some(name.as_str()),
            "A different filesystem is using this location"
        );
        ensure!(
            !read_only
                || fields
                    .next()
                    .is_some_and(|opts| opts.split(',').any(|v| v == "ro")),
            "Disconnect the writable mount before opening it read only"
        );
        found = true;
    }
    Ok(found)
}

fn ssh_mount(a: &Address, dir: &Path, read_only: bool) -> Result<Command> {
    ensure!(a.protocol == Protocol::Ssh);
    let mut cmd = system::command("sshfs")
        .context("SSHFS is unavailable. SFTP can also open files over SSH.")?;
    let source = format!(
        "{}{}:{}",
        if a.user.is_empty() {
            String::new()
        } else {
            format!("{}@", a.user)
        },
        a.host,
        a.folder
    );
    let options = format!(
        "reconnect,ServerAliveInterval=15,ServerAliveCountMax=2,ConnectTimeout=9,BatchMode=yes,StrictHostKeyChecking=yes,ssh_command=ssh -oClearAllForwardings=yes -oForwardAgent=no -oPermitLocalCommand=no,nodev,nosuid,fsname=newfm-{}",
        a.key()
    );
    cmd.args(["-o", &options]);
    if read_only {
        cmd.arg("-r");
    }
    if let Some(port) = a.port {
        cmd.arg("-p").arg(port.to_string());
    }
    cmd.arg(source).arg(dir);
    Ok(cmd)
}

fn mount_direct(run: &Path, a: &Address, read_only: bool) -> Result<PathBuf> {
    let dir = direct(run, &a.key());
    let current = || fs::read_to_string("/proc/self/mountinfo");
    if mounted(run, a, &current()?, read_only)? {
        return Ok(dir);
    }
    private_dir(&run.join("newfm"))?;
    private_dir(&run.join("newfm/stores"))?;
    let lock = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.with_extension("lock"))?;
    lock.try_lock()
        .context("Another connection is in progress")?;
    if mounted(run, a, &current()?, read_only)? {
        return Ok(dir);
    }
    private_dir(&dir)?;
    ensure!(
        fs::read_dir(&dir)?.next().is_none(),
        "The mount folder already contains files"
    );
    let mut cmd = match a.protocol {
        Protocol::Ssh => ssh_mount(a, &dir, read_only)?,
        Protocol::Cloud => {
            let names = system::query(
                "rclone",
                &["listremotes", "--ask-password=false"],
                5,
                128 << 10,
                &[0],
            )?;
            ensure!(
                names
                    .lines()
                    .any(|line| line.strip_suffix(':') == Some(&a.host)),
                "Select a configured rclone remote"
            );
            let mut cmd = system::command("rclone")?;
            cmd.args([
                "mount",
                "--daemon",
                "--ask-password=false",
                "--daemon-wait",
                "15s",
                "--devname",
                &format!("newfm-{}", a.key()),
                "--dir-cache-time",
                "1m",
                "--vfs-cache-mode",
                "writes",
                "--vfs-cache-max-age",
                "10m",
            ]);
            if read_only {
                cmd.args(["--read-only", "-o", "ro"]);
            }
            cmd.arg(format!("{}:{}", a.host, a.folder.trim_start_matches('/')))
                .arg(&dir);
            cmd
        }
        _ => anyhow::bail!("Unsupported filesystem"),
    };
    let (status, err) =
        helper::diagnostics(&mut cmd, 23).context("The server did not respond in time")?;
    lock.unlock()?;
    if !status.success() {
        let note = String::from_utf8_lossy(&err);
        let detail = note
            .lines()
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect::<String>();
        let _ = fs::remove_dir(&dir);
        if a.protocol == Protocol::Ssh {
            anyhow::bail!("Check the SSH account, trusted host key and folder. {detail}");
        }
        anyhow::bail!("Cloud connection failed. {detail}")
    }
    ensure!(
        mounted(run, a, &current()?, read_only)?,
        "The filesystem did not appear at the expected mount point"
    );
    Ok(dir)
}

fn desktop(a: &Address, password: Zeroizing<String>) -> Result<PathBuf> {
    use gio::{AskPasswordFlags as Flags, MountOperationResult as Reply, glib, prelude::*};
    use std::{cell::Cell, rc::Rc};
    let file = gio::File::for_uri(&a.uri);
    let ctx = glib::MainContext::new();
    let prompted = Rc::new(Cell::new(false));
    let auth = gio::MountOperation::new();
    let asked = prompted.clone();
    let user = a.user.clone();
    auth.connect_ask_password(move |op, _, default_user, default_domain, flags| {
        if asked.replace(true) {
            op.reply(Reply::Aborted);
            return;
        }
        // No keyring changes. GIO may already have a session credential.
        op.set_password_save(gio::PasswordSave::Never);
        if user.is_empty() && password.is_empty() && flags.contains(Flags::ANONYMOUS_SUPPORTED) {
            op.set_anonymous(true)
        } else {
            if password.is_empty() && flags.contains(Flags::NEED_PASSWORD) {
                op.reply(Reply::Aborted);
                return;
            }
            let (domain, name) = user.split_once(';').unwrap_or((default_domain, &user));
            op.set_username(Some(if name.is_empty() { default_user } else { name }));
            op.set_domain(Some(domain));
            op.set_password(Some(&password));
        }
        op.reply(Reply::Handled);
    });
    let result = ctx
        .with_thread_default(|| {
            ctx.block_on(async {
                let mut mount =
                    file.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&auth));
                let mut timeout = glib::timeout_future(Duration::from_secs(22));
                std::future::poll_fn(move |cx| {
                    use std::task::Poll;
                    if let Poll::Ready(done) = mount.as_mut().poll(cx) {
                        return Poll::Ready(Some(done));
                    }
                    timeout.as_mut().poll(cx).map(|_| None)
                })
                .await
            })
        })?
        .context("Connection timed out")?;
    if let Err(e) = result
        && !e.matches(gio::IOErrorEnum::AlreadyMounted)
    {
        if prompted.get() {
            anyhow::bail!("Check the username and password for {}", a.host)
        }
        if e.matches(gio::IOErrorEnum::NotSupported) {
            anyhow::bail!(
                "{} support is missing from the desktop’s GVfs installation",
                a.protocol.title()
            )
        }
        return Err(e.into());
    }
    let path = file
        .path()
        .context("The desktop did not expose a local path. Check the GVfs FUSE bridge.")?;
    // Only load a path that really belongs to the desktop's user-space mount.
    let root = runtime()?.join("gvfs");
    let name = path
        .strip_prefix(root)
        .context("Unexpected desktop mount location")?;
    ensure!(
        name.components().all(|p| matches!(p, Component::Normal(_)))
            && name.components().next().is_some(),
        "Invalid share location"
    );
    Ok(path)
}

pub(crate) fn connect(mut store: Store, password: Zeroizing<String>) -> Result<(Store, PathBuf)> {
    let a = store.address()?;
    let run = runtime()?;
    let path = if a.protocol.managed() {
        mount_direct(&run, &a, store.read_only)?
    } else {
        let path = desktop(&a, password)?;
        store.bridge = Some(path.strip_prefix(run.join("gvfs"))?.to_owned());
        store.address()?;
        path
    };
    Ok((store, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ssh_arguments_preserve_spaces_and_empty_home_and_check_host() -> Result<()> {
        if crate::runner::executable("sshfs").is_none() {
            return Ok(());
        }
        for (address, n) in [
            ("studio", "studio:"),
            ("ssh://a@box:22/with%20spaces", "a@box:/with spaces"),
        ] {
            let a = Address::read(address, Protocol::Ssh)?;
            let cmd = ssh_mount(&a, Path::new("/runtime/user/Photos"), true)?;
            let args: Vec<_> = cmd.get_args().map(|v| v.to_string_lossy()).collect();
            assert!(args[1].contains("BatchMode=yes,StrictHostKeyChecking=yes"));
            assert_eq!(args[args.len() - 2], n);
            assert!(args.iter().any(|s| s == "-r"));
        }
        Ok(())
    }
    #[test]
    fn mount_table_must_bind_the_matching_remote_identity_and_path() -> Result<()> {
        let a = Address::read("studio", Protocol::Ssh)?;
        let run = Path::new("/run/user/9");
        let line = format!(
            "98 3 0:80 / {} rw - fuse.sshfs newfm-{} rw",
            direct(run, &a.key()).display(),
            a.key()
        );
        assert!(mounted(run, &a, &line, false)?);
        assert!(mounted(run, &a, &line, true).is_err());
        assert!(mounted(run, &a, &line.replace(" rw -", " ro -"), true)?);
        assert!(!mounted(run, &a, "", false)?);
        assert!(mounted(run, &a, &line.replace("fuse.sshfs", "ext4"), false).is_err());
        assert!(mounted(run, &a, &line.replace("newfm-", "other-"), false).is_err());
        Ok(())
    }
}
