//! A persistent grant is a pair of systemd units, never a root GUI, stored
//! password, group change or exception to sudo/Polkit policy. PID 1 opens
//! the approved counter files. The reader is a sandboxed per-user process.
use super::*;
use crate::{
    meter_reader::{self, MAX, SOCKET, valid_id},
    monitor::power,
    system,
};
use std::{
    io::Read,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
    },
};

#[cfg(any(not(feature = "ui-test"), test))]
const INSTALL: &str = include_str!("meter/install.sh");
const UNITS: &str = "/etc/systemd/system";
const READER: &str = "meter-reader";
const PROGRAM: &str = "meter-program";
fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}
fn address(id: u32) -> PathBuf {
    format!("/run/newfm-power-{id}.sock").into()
}
fn location(id: u32) -> PathBuf {
    format!("/run/user/{id}/newfm-prewarm/{READER}").into()
}
fn marker(id: u32) -> String {
    format!("# NewFM read-only package energy v1 for uid {id}")
}
fn eligible() -> bool {
    if uid() == 0
        || runtime().join(READER) != location(uid())
        || !Path::new("/run/systemd/system").is_dir()
    {
        return false;
    }
    static RECENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RECENT.get_or_init(|| {
        let Some(bin) = system::trusted("systemctl") else {
            return false;
        };
        let Ok(result) = host_command(&bin)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
        else {
            return false;
        };
        let stdout = String::from_utf8_lossy(&result.stdout);
        stdout
            .split_whitespace()
            .nth(1)
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n >= 253)
    })
}
fn config(id: u32, ids: &[String]) -> Result<(String, String)> {
    ensure!(id > 0 && id < u32::MAX, "Choose a normal user account");
    ensure!(
        (1..=MAX).contains(&ids.len()),
        "No CPU package counters available"
    );
    let mut files = String::new();
    for (n, key) in ids.iter().enumerate() {
        ensure!(
            valid_id(key) && !ids[..n].contains(key),
            "Unsupported CPU energy meter"
        );
        let escaped = key.replace(':', r"\x3a");
        let fd = key.replace(':', "_");
        files.push_str(&format!(
            "OpenFile=/sys/class/powercap/{escaped}/energy_uj:{fd}:read-only\n"
        ));
    }
    let label = marker(id);
    let reader = location(id);
    let reader = reader.display();
    let addr = address(id);
    let addr = addr.display();
    let arg = meter_reader::ARG;
    let service = format!(
        "{label}
[Unit]
Description=NewFM CPU power reader for user {id}
BindsTo=newfm-power-{id}.socket
After=newfm-power-{id}.socket
ConditionPathIsSymbolicLink={reader}

[Service]
Type=exec
User={id}
ExecStart={reader} {arg}
{files}NoNewPrivileges=yes
CapabilityBoundingSet=
PrivateNetwork=yes
PrivateDevices=yes
ProtectSystem=strict
ProtectHome=read-only
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_UNIX
RestrictSUIDSGID=yes
RestrictNamespaces=yes
LockPersonality=yes
UMask=0077
TasksMax=8
MemoryMax=64M"
    );
    let socket = format!(
        "{label}
[Unit]
Description=NewFM CPU power socket for user {id}

[Socket]
ListenStream={addr}
SocketUser={id}
SocketMode=0600
FileDescriptorName={SOCKET}
RemoveOnStop=yes
Backlog=8

[Install]
WantedBy=sockets.target"
    );
    Ok((service, socket))
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    #[default]
    Unavailable,
    Available,
    Granted,
    Repair,
}
impl Status {
    pub fn granted(self) -> bool {
        matches!(self, Self::Granted | Self::Repair)
    }
}

fn managed_file(id: u32, ext: &str) -> Option<String> {
    let path = Path::new(UNITS).join(format!("newfm-power-{id}.{ext}"));
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.len() > 16384 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    (text.lines().next() == Some(&marker(id))).then_some(text)
}

#[cfg(feature = "ui-test")]
fn fixture() -> Option<PathBuf> {
    env::var_os("NEWFM_TEST_METER").map(|_| runtime().join("fixture-power"))
}
pub(super) fn status() -> Status {
    #[cfg(feature = "ui-test")]
    if let Some(path) = fixture() {
        return if fs::read(&path).is_ok_and(|data| data == b"broken") {
            Status::Repair
        } else if path.is_file() {
            Status::Granted
        } else {
            Status::Available
        };
    }
    let id = uid();
    let service = managed_file(id, "service");
    let socket = managed_file(id, "socket");
    let installed = service.is_some() || socket.is_some();
    if !installed && !eligible() {
        return Status::Unavailable;
    }
    let ids = power::restricted_ids();
    if installed {
        if let Ok((a, b)) = config(id, &ids)
            && service.as_ref().is_some_and(|v| v.trim_end() == a)
            && socket.as_ref().is_some_and(|v| v.trim_end() == b)
            && socket_ready(id)
            && (!active() || reader_ready(&runtime()))
        {
            Status::Granted
        } else {
            Status::Repair
        }
    } else if ids.is_empty() {
        Status::Unavailable
    } else {
        Status::Available
    }
}

fn socket_ready(id: u32) -> bool {
    fs::symlink_metadata(address(id))
        .is_ok_and(|m| m.file_type().is_socket() && m.uid() == id && m.mode() & 0o777 == 0o600)
}
fn reader_ready(dir: &Path) -> bool {
    fs::read_link(dir.join(READER)).is_ok_and(|p| p == Path::new(PROGRAM))
        && fs::symlink_metadata(dir.join(PROGRAM))
            .is_ok_and(|m| m.is_file() && m.uid() == uid() && m.mode() & 0o7777 == 0o700)
}

// A system service resolves its executable before it drops privileges.
// Even PID 1 cannot follow a user's private FUSE mount. Stage a private
// executable on the session filesystem, retaining the symlink required by
// existing v1 units. Both names are replaced atomically on upgrades.
fn stage_reader(dir: &Path, bin: &Path) -> Result<()> {
    let link = dir.join(READER);
    let dst = dir.join(PROGRAM);
    if let Ok(meta) = fs::symlink_metadata(&link) {
        ensure!(meta.is_symlink(), "Meter location in use");
    }
    if let Ok(meta) = fs::symlink_metadata(&dst) {
        ensure!(
            meta.is_file() && meta.uid() == uid(),
            "Meter program location in use"
        );
    }
    let src = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(bin)?;
    let meta = src.metadata()?;
    ensure!(
        meta.is_file()
            && (meta.uid() == 0 || meta.uid() == uid())
            && meta.mode() & 0o022 == 0
            && meta.mode() & 0o111 != 0
            && (1..=crate::update::MAX_ASSET).contains(&meta.len()),
        "Cannot read the CPU power helper from this installation"
    );
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    let n = std::io::copy(&mut src.take(meta.len() + 1), file.as_file_mut())?;
    ensure!(
        n == meta.len(),
        "The CPU power helper changed during installation"
    );
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    ensure!(
        rustix::fs::access(file.path(), rustix::fs::Access::EXEC_OK).is_ok(),
        "Cannot run the CPU power reader in the session directory"
    );
    drop(file.persist(&dst)?);
    let tmp = tempfile::tempdir_in(dir)?;
    let next = tmp.path().join(READER);
    std::os::unix::fs::symlink(PROGRAM, &next)?;
    fs::rename(next, link)?;
    Ok(())
}
fn publish() -> Result<()> {
    let id = uid();
    if id == 0 || runtime().join(READER) != location(id) {
        return Ok(());
    }
    let exe = if crate::activation::image_file().is_some() {
        env::current_exe()?
    } else {
        crate::worker::current_exe()?
    };
    let small = exe.with_file_name("newfm-launch");
    let bin = if small.is_file() { small } else { exe };
    stage_reader(&runtime(), &bin)
}
pub(super) fn missing_reader() -> bool {
    socket_ready(uid()) && !reader_ready(&runtime())
}
pub(super) fn unpublish() {
    let dir = runtime();
    let link = dir.join(READER);
    if link == location(uid()) && link.is_symlink() {
        let staged = reader_ready(&dir);
        let _ = fs::remove_file(link);
        if staged {
            let _ = fs::remove_file(dir.join(PROGRAM));
        }
    }
}
pub(super) fn refresh() {
    if managed_file(uid(), "service").is_some() {
        if let Err(err) = publish() {
            eprintln!("NewFM CPU power reader: {err:#}");
        }
    } else {
        unpublish();
    }
}
pub(super) fn change(action: Action) -> Result<()> {
    let grant = action != Action::RevokePower;
    #[cfg(feature = "ui-test")]
    {
        let path = fixture().context("Real administrator permissions are disabled in UI tests")?;
        if grant {
            write(&path, b"test meter", 0o600)?
        } else {
            fs::remove_file(path)?
        }
        Ok(())
    }
    #[cfg(not(feature = "ui-test"))]
    {
        let id = uid();
        ensure!(id > 0, "Administrator accounts do not need a power grant");
        let ids = power::restricted_ids();
        let repair = action == Action::RepairPower;
        let (service, socket) = if grant {
            ensure!(active(), "Enable the background service first");
            ensure!(eligible(), "Requires systemd 253 or newer");
            let units = config(id, &ids)?;
            publish()?;
            if repair && status() == Status::Granted && probe(id, &ids) {
                return Ok(());
            }
            units
        } else {
            ensure!(status().granted(), "No CPU power grant found");
            Default::default()
        };
        let plan = system::plan("sh", true)?;
        let mut cmd = host_command(&plan.program);
        cmd.args(plan.args)
            .args([
                "-c",
                INSTALL,
                "newfm-power",
                if repair {
                    "repair"
                } else if grant {
                    "grant"
                } else {
                    "revoke"
                },
                &id.to_string(),
                &service,
                &socket,
            ])
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (result, _, errors) =
            crate::helper::capture(&mut cmd, Duration::from_secs(180), 65536)?;
        if !result.success() {
            if matches!(result.code(), Some(126 | 127)) {
                bail!("Administrator approval was declined or unavailable")
            }
            let err = String::from_utf8_lossy(&errors);
            bail!(
                "Could not change CPU power access. {}",
                err.lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(160)
                    .collect::<String>()
            )
        }
        if grant {
            ensure!(
                status() == Status::Granted && probe(id, &ids),
                "The CPU power reader didn’t return a sample. Check the service log and try Repair."
            );
        } else {
            unpublish();
            ensure!(!status().granted(), "Could not revoke CPU power access");
        }
        Ok(())
    }
}

fn decode(data: &str, ids: &[&str]) -> Option<Vec<u64>> {
    if ids.is_empty() || ids.len() > MAX || !data.ends_with('\n') {
        return None;
    }
    let mut readings = std::collections::HashMap::with_capacity(ids.len());
    for line in data.lines() {
        let (key, value) = line.split_once(' ')?;
        if !valid_id(key)
            || readings.len() >= ids.len()
            || !value.bytes().all(|b| b.is_ascii_digit())
            || readings.insert(key, value.parse::<u64>().ok()?).is_some()
        {
            return None;
        }
    }
    if ids.len() != readings.len() {
        return None;
    }
    ids.iter().map(|id| readings.remove(*id)).collect()
}
pub(crate) fn sample(ids: &[&str]) -> Option<Vec<u64>> {
    if ids.is_empty() || ids.len() > MAX || !ids.iter().all(|id| valid_id(id)) {
        return None;
    }
    #[cfg(feature = "ui-test")]
    if let Some(path) = fixture() {
        if !path.is_file() {
            return None;
        }
        return read(&runtime().join("fixture-reader"), ids);
    }
    let addr = address(uid());
    if runtime().join(READER) != location(uid())
        || !socket_ready(uid())
        || !active()
        || !reader_ready(&runtime())
    {
        return None;
    }
    read(&addr, ids)
}
#[cfg(not(feature = "ui-test"))]
fn probe(id: u32, ids: &[String]) -> bool {
    let names = ids.iter().map(String::as_str).collect::<Vec<_>>();
    read_with_timeout(&address(id), &names, Duration::from_secs(3)).is_some()
}
fn read(addr: &Path, ids: &[&str]) -> Option<Vec<u64>> {
    read_with_timeout(addr, ids, Duration::from_millis(240))
}
fn read_with_timeout(addr: &Path, ids: &[&str], timeout: Duration) -> Option<Vec<u64>> {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let fd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .ok()?;
    rustix::net::connect(&fd, &SocketAddrUnix::new(addr).ok()?).ok()?;
    let stream = UnixStream::from(fd);
    // A stalled or incomplete reader must not stop live task updates.
    // Use one deadline, including partial records and the final EOF.
    let until = std::time::Instant::now() + timeout;
    let mut data = [0; 4096];
    let mut n = 0;
    let mut stream = stream;
    while n < data.len() {
        crate::helper::ready(&stream, until).ok()?;
        match stream.read(&mut data[n..]) {
            Ok(0) => return decode(std::str::from_utf8(&data[..n]).ok()?, ids),
            Ok(len) => n += len,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units() -> (String, String) {
        config(1001, &["intel-rapl:0".into(), "amd-rapl:2".into()]).unwrap()
    }
    #[test]
    fn grants_only_known_read_only_counters_to_an_unprivileged_reader() {
        let (service, socket) = units();
        for name in [
            r"OpenFile=/sys/class/powercap/intel-rapl\x3a0/energy_uj:intel-rapl_0:read-only",
            r"OpenFile=/sys/class/powercap/amd-rapl\x3a2/energy_uj:amd-rapl_2:read-only",
            "User=1001",
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
            "ExecStart=/run/user/1001/newfm-prewarm/meter-reader --newfm-meter",
            "ProtectSystem=strict",
            "RestrictAddressFamilies=AF_UNIX",
        ] {
            assert!(service.lines().any(|l| l == name), "{name}");
        }
        assert_eq!(service.matches("OpenFile=").count(), 2);
        for name in [
            "SocketUser=1001",
            "SocketMode=0600",
            "ListenStream=/run/newfm-power-1001.sock",
            "FileDescriptorName=newfm-power",
        ] {
            assert!(socket.lines().any(|l| l == name), "{name}");
        }
        for k in [
            "intel-rapl:0:0",
            "../../file",
            "intel-rapl:0/../foo",
            "amd-rapl:0\nUser=0",
            "unknown:0",
        ] {
            assert!(config(1001, &[k.into()]).is_err());
        }
        let key = String::from("intel-rapl:0");
        assert!(config(0, std::slice::from_ref(&key)).is_err());
        assert!(config(u32::MAX, std::slice::from_ref(&key)).is_err());
        assert!(config(1001, &[]).is_err());
        assert!(config(1001, &[key.clone(), key]).is_err());
    }

    #[test]
    fn reader_survives_private_mount_removal_and_atomic_upgrades() -> Result<()> {
        let runtime = tempfile::tempdir()?;
        let mount = tempfile::tempdir()?;
        let source = mount.path().join("newfm-launch");
        let link = runtime.path().join(READER);
        write(&source, b"old", 0o755)?;
        std::os::unix::fs::symlink(&source, &link)?;
        assert!(!reader_ready(runtime.path()));
        stage_reader(runtime.path(), &source)?;
        mount.close()?;
        assert!(reader_ready(runtime.path()));
        let mut open = fs::File::open(&link)?;
        let next = runtime.path().join("replacement");
        write(&next, b"current", 0o755)?;
        stage_reader(runtime.path(), &next)?;
        let mut bytes = Vec::new();
        open.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"old");
        assert_eq!(fs::read(&link)?, b"current");
        write(&next, b"unsafe", 0o777)?;
        assert!(stage_reader(runtime.path(), &next).is_err());
        assert_eq!(fs::read(&link)?, b"current");
        fs::remove_file(runtime.path().join(PROGRAM))?;
        std::os::unix::fs::symlink(&next, runtime.path().join(PROGRAM))?;
        assert!(!reader_ready(runtime.path()));
        assert!(stage_reader(runtime.path(), &next).is_err());
        assert_eq!(fs::read(next)?, b"unsafe");
        Ok(())
    }

    #[test]
    fn read_complete_scoped_samples_in_requested_order() -> Result<()> {
        let keys = ["amd-rapl:2", "intel-rapl:0"];
        let good = "intel-rapl:0 990\namd-rapl:2 150\n";
        assert_eq!(decode(good, &keys), Some(vec![150, 990]));
        assert_eq!(decode(good, &[keys[0]; 2]), None);
        for malformed in [
            "",
            "amd-rapl:2 150\n",
            "amd-rapl:2 150\namd-rapl:2 202\n",
            "amd-rapl:2 150\nintel-rapl:1 10\n",
            "amd-rapl:2 150\nintel-rapl:0 3",
            "intel-rapl:0 4\namd-rapl:2 +3\n",
            "intel-rapl:0 1\namd-rapl:2 2\namd-rapl:3 3\n",
        ] {
            assert!(decode(malformed, &keys).is_none(), "{malformed:?}")
        }
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("meter");
        let sock = std::os::unix::net::UnixListener::bind(&path)?;
        let send = std::thread::spawn(move || {
            let (mut stream, _) = sock.accept().unwrap();
            stream.write_all(&good.as_bytes()[..7]).unwrap();
            stream.write_all(&good.as_bytes()[7..]).unwrap();
        });
        assert_eq!(read(&path, &keys), Some(vec![150, 990]));
        send.join().unwrap();
        Ok(())
    }

    #[test]
    fn installer_respects_foreign_files_and_rolls_back_failed_activation() -> Result<()> {
        // Even a machine with systemd and an administrator session only
        // touches this private directory and our inert manager.
        let work = tempfile::tempdir()?;
        let root = work.path();
        let mock = root.join("manager");
        let script = INSTALL
            .replace("cd /etc/systemd/system", "cd \"$MOCK_UNITS\"")
            .replace("systemctl --system --no-ask-password", "\"$MOCK_MANAGER\"");
        assert!(!script.contains("/etc/") && !script.contains("systemctl"));
        write(
            &mock,
            b"#!/bin/sh\nprintf '%s\\n' \"$*\" >>calls\n[ \"$1\" != enable ] || [ ! -f fail ]\n",
            0o700,
        )?;
        let installed = root.join("newfm-power-1001.service");
        let listener = root.join("newfm-power-1001.socket");
        let (service, socket) = units();
        let run = |mode: &str| -> Result<bool> {
            Ok(Command::new("/bin/sh")
                .env_clear()
                .env("MOCK_UNITS", root)
                .env("MOCK_MANAGER", &mock)
                .args(["-c", &script, "mock", mode, "1001", &service, &socket])
                .current_dir(root)
                .output()?
                .status
                .success())
        };
        fs::write(root.join("fail"), [])?;
        assert!(!run("grant")?);
        assert!(!installed.exists() && !listener.exists());
        fs::remove_file(root.join("fail"))?;
        assert!(run("grant")?);
        assert_eq!(fs::read_to_string(&installed)?.trim_end(), service);
        assert_eq!(fs::read_to_string(&listener)?.trim_end(), socket);
        assert!(!run("grant")?);
        // A failed AppImage activation needs only a socket restart, not
        // a revoke or a unit rewrite. Preserve the installed inode.
        let ino = installed.metadata()?.ino();
        assert!(run("repair")?);
        assert_eq!(installed.metadata()?.ino(), ino);
        assert!(
            fs::read_to_string(root.join("calls"))?
                .contains("reset-failed newfm-power-1001.service newfm-power-1001.socket")
        );
        // If the set of counters changed, a failed repair must restore
        // the old permission scope, including a partially missing pair.
        let old = format!("{service}\n# previous generation\n");
        fs::write(&installed, &old)?;
        fs::write(root.join("fail"), [])?;
        assert!(!run("repair")?);
        assert_eq!(fs::read_to_string(&installed)?, old);
        assert_eq!(fs::read_to_string(&listener)?.trim_end(), socket);
        fs::remove_file(root.join("fail"))?;
        fs::remove_file(&listener)?;
        assert!(run("repair")?);
        assert_eq!(fs::read_to_string(&installed)?.trim_end(), service);
        assert_eq!(fs::read_to_string(&listener)?.trim_end(), socket);
        assert!(run("revoke")?);
        assert!(!installed.exists() && !listener.exists());
        let log = fs::read_to_string(root.join("calls"))?;
        assert!(log.contains("enable --now newfm-power-1001.socket"));
        assert!(log.contains("disable --now newfm-power-1001.socket"));
        assert!(log.contains("stop newfm-power-1001.service"));
        fs::write(&installed, b"existing unit")?;
        std::os::unix::fs::symlink(&installed, &listener)?;
        assert!(!run("grant")? && !run("repair")? && !run("revoke")?);
        assert_eq!(fs::read(&installed)?, b"existing unit");
        fs::write(&installed, &service)?;
        assert!(!run("revoke")? && listener.is_symlink());
        assert_eq!(fs::read_to_string(root.join("calls"))?, log);
        Ok(())
    }

    #[test]
    fn generated_socket_and_service_parse_offline() -> Result<()> {
        if !system::trusted("systemd-analyze").is_some_and(|p| {
            Command::new(p).arg("--version").output().is_ok_and(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<usize>().ok())
                    .is_some_and(|v| v >= 253)
            })
        }) {
            return Ok(());
        }
        let wd = tempfile::tempdir()?;
        let (service, socket) = units();
        let executable = location(1001);
        fs::write(
            wd.path().join("newfm-power-1001.service"),
            service.replace(executable.to_str().unwrap(), "/usr/bin/true"),
        )?;
        fs::write(wd.path().join("newfm-power-1001.socket"), socket)?;
        let result = Command::new(system::trusted("systemd-analyze").unwrap())
            .current_dir(wd.path())
            .args([
                "verify",
                "--man=no",
                "--recursive-errors=no",
                "newfm-power-1001.service",
                "newfm-power-1001.socket",
            ])
            .output()?;
        let errors = String::from_utf8_lossy(&result.stderr);
        assert!(
            result.status.success() && !errors.contains("newfm-power-1001"),
            "{errors}"
        );
        Ok(())
    }
}
