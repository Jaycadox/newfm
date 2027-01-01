//! One-use, same-account sockets carry the workspace directly between
//! processes. No session file, command line of paths or replay on startup.
//! A detached worker owns the transaction until the new window replies.
use super::*;
mod handles;
use std::{
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::Stdio,
};
const MAX_STATE: usize = 16 << 20;
const WAIT: Duration = Duration::from_secs(30);
const ACK: u8 = 0x5a;
// An older client can still transfer a workspace. Never accept its normal
// acknowledgement when it would silently drop a terminal.
const ACK_TERMINALS: u8 = 0x5b;
// A v2 workspace can contain an unsaved document. An older process may
// ignore unknown fields, so only accept an explicit v2 acknowledgement.
const ACK_WORKSPACE: u8 = 0x5c;
impl Expected {
    fn ack(&self) -> u8 {
        if self.workspace_v2 {
            ACK_WORKSPACE
        } else if self.handles > 0 {
            ACK_TERMINALS
        } else {
            ACK
        }
    }
}
const WRONG_RELEASE: u8 = 0x51;
const UNKNOWN_WORKSPACE: u8 = 0x52;
#[cfg(feature = "live-update")]
const MODULE: &[u8] = b"\x01module-v1";
#[cfg(feature = "live-update")]
const ACTIVATE: &[u8] = b"\x01activate-v1";

#[derive(Serialize, Deserialize)]
struct Expected {
    revision: String,
    format: Format,
    installed: bool,
    #[serde(default)]
    handles: usize,
    #[serde(default)]
    workspace_v2: bool,
}
pub struct Resume {
    socket: UnixStream,
    pub data: Vec<u8>,
    pub installed: bool,
    pub handles: Vec<OwnedFd>,
    ack: u8,
}
fn send(s: &mut UnixStream, bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_STATE,
        "The workspace is too large to restore safely"
    );
    s.write_all(&(bytes.len() as u32).to_le_bytes())?;
    s.write_all(bytes)?;
    Ok(())
}
fn read(s: &mut UnixStream, max: usize) -> Result<Vec<u8>> {
    let mut buf = [0u8; 4];
    s.read_exact(&mut buf)?;
    let len = u32::from_le_bytes(buf) as usize;
    ensure!(len <= max, "Unexpected update request");
    let mut bytes = vec![0; len];
    s.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn connection() -> Result<UnixStream> {
    let s = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    ensure!(
        rustix::net::sockopt::socket_peercred(&s)?.uid == rustix::process::geteuid(),
        "Invalid session owner"
    );
    s.set_read_timeout(Some(WAIT))?;
    s.set_write_timeout(Some(WAIT))?;
    Ok(s)
}
fn parent() -> Result<(UnixStream, Stdio)> {
    let (s, other) = UnixStream::pair()?;
    s.set_write_timeout(Some(WAIT))?;
    s.set_read_timeout(Some(WAIT))?;
    Ok((s, Stdio::from(OwnedFd::from(other))))
}
impl Resume {
    pub fn receive() -> Result<Self> {
        let mut socket = connection()?;
        let expected: Expected = serde_json::from_slice(&read(&mut socket, 4096)?)?;
        let data = read(&mut socket, MAX_STATE)?;
        let handles = handles::receive(&socket, expected.handles)?;
        if expected.revision != REVISION || expected.format != Format::current() {
            let _ = socket.write_all(&[WRONG_RELEASE]);
            bail!("The new executable did not match the release");
        }
        Ok(Self {
            socket,
            data,
            installed: expected.installed,
            ack: expected.ack(),
            handles,
        })
    }
    pub(crate) fn incompatible(&self) {
        let _ = (&self.socket).write_all(&[UNKNOWN_WORKSPACE]);
    }
    pub fn ready(mut self) -> bool {
        let ok = self.socket.write_all(&[self.ack]).is_ok();
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        ok
    }
}

const STAGED: &[u8] = b"\x01staged-v1";

/// The worker owns the installation lock, rollback and temporary files.
/// Closing the socket before supplying a workspace discards the staged
/// files. No browser input or terminal output is paused while staging.
pub(crate) struct Prepared {
    socket: UnixStream,
    #[cfg(feature = "live-update")]
    module: Option<crate::runtime::Module>,
}

pub(crate) fn prepare(action: &Action, ticket: &Ticket, live: bool) -> Result<Prepared> {
    let (mut socket, input) = parent()?;
    crate::worker::submit("--newfm-install-worker", "stage-v1", input)?;
    send(&mut socket, &serde_json::to_vec(&(action, ticket, live))?)?;
    socket.set_read_timeout(Some(Duration::from_secs(180)))?;
    let message = read(&mut socket, 8192).context("The installer stopped unexpectedly")?;
    #[cfg(feature = "live-update")]
    if let Some(runtime) = message.strip_prefix(MODULE) {
        ensure!(live, "Unexpected display handoff");
        let files = handles::receive(&socket, 2)?;
        let revision = match action {
            Action::Install => REVISION.to_owned(),
            Action::Apply(item) => item.revision.clone(),
        };
        let module = if crate::runtime::compatibility().is_some_and(|id| id == runtime) {
            crate::runtime::Module::load(files, revision)
                .map_err(|err| eprintln!("NewFM display handoff: {err:#}"))
                .ok()
        } else {
            None
        };
        return Ok(Prepared { socket, module });
    }
    ensure!(message == STAGED, "{}", String::from_utf8_lossy(&message));
    Ok(Prepared {
        socket,
        #[cfg(feature = "live-update")]
        module: None,
    })
}

impl Prepared {
    #[cfg(feature = "live-update")]
    pub(crate) fn can_retain(&self) -> bool {
        self.module.is_some()
    }

    /// Returns true only after the original display accepted the update.
    pub(crate) fn replace(
        self,
        state: Vec<u8>,
        handles: Vec<OwnedFd>,
        #[cfg(feature = "live-update")] display: Option<
            async_channel::Sender<crate::runtime::Swap>,
        >,
    ) -> Result<bool> {
        let mut socket = self.socket;
        #[cfg(not(feature = "live-update"))]
        let retain = false;
        #[cfg(feature = "live-update")]
        let retain = display.is_some() && self.module.is_some();
        send(&mut socket, &serde_json::to_vec(&(handles.len(), retain))?)?;
        send(&mut socket, &state)?;
        handles::send(&socket, &handles)?;
        let message = read(&mut socket, 8192).context("The installer stopped unexpectedly")?;
        let retained = false;
        #[cfg(feature = "live-update")]
        let (message, retained) = if message == ACTIVATE {
            let (module, display) = self
                .module
                .zip(display)
                .context("Unexpected display handoff")?;
            let ok = module
                .deliver(&display, state, handles)
                .unwrap_or_else(|err| {
                    eprintln!("NewFM display handoff: {err:#}");
                    false
                });
            socket.write_all(&[if ok { ACK_WORKSPACE } else { UNKNOWN_WORKSPACE }])?;
            (read(&mut socket, 8192)?, ok)
        } else {
            (message, retained)
        };
        ensure!(message.is_empty(), "{}", String::from_utf8_lossy(&message));
        Ok(retained)
    }
}

fn serve(socket: &mut UnixStream) -> Result<()> {
    let (action, ticket, _live): (Action, Ticket, bool) =
        serde_json::from_slice(&read(socket, 4096)?)?;
    let staged = install::stage(&action, Some(&ticket))?;
    #[cfg(feature = "live-update")]
    let offered = if _live && let Ok(files) = staged.module() {
        let fingerprint = crate::runtime::compatibility().context("No display runtime")?;
        send(socket, &[MODULE, &fingerprint].concat())?;
        handles::send(socket, &files)?;
        true
    } else {
        false
    };
    #[cfg(not(feature = "live-update"))]
    let offered = false;
    if !offered {
        send(socket, STAGED)?;
    }
    let (count, _retain): (usize, bool) = serde_json::from_slice(&read(socket, 128)?)?;
    let state = read(socket, MAX_STATE)?;
    ensure!(!state.is_empty(), "The update needs a workspace");
    let handles = handles::receive(socket, count)?;
    activate(
        &action,
        staged,
        &state,
        &handles,
        #[cfg(feature = "live-update")]
        (offered && _retain).then_some(socket),
    )
}

fn installation_error(error: anyhow::Error) -> anyhow::Error {
    match error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::raw_os_error)
    {
        Some(libc::EDQUOT) => {
            anyhow::anyhow!("Your storage quota is full. Free some space and try again.")
        }
        Some(libc::ENOSPC) => anyhow::anyhow!(
            "There isn’t enough space for the new version. Free some space and try again."
        ),
        _ => error,
    }
}

pub fn worker() -> Result<()> {
    let mut socket = connection()?;
    let result = serve(&mut socket).map_err(installation_error);
    if let Err(e) = &result {
        let _ = send(
            &mut socket,
            format!("{e:#}")
                .chars()
                .take(1500)
                .collect::<String>()
                .as_bytes(),
        );
    } else {
        let _ = send(&mut socket, &[]);
    }
    result
}
pub fn run(
    action: &Action,
    ticket: Option<&Ticket>,
    state: &[u8],
    handles: &[OwnedFd],
) -> Result<()> {
    activate(
        action,
        install::stage(action, ticket)?,
        state,
        handles,
        #[cfg(feature = "live-update")]
        None,
    )
}

fn activate(
    action: &Action,
    mut staged: install::Pending,
    state: &[u8],
    handles: &[OwnedFd],
    #[cfg(feature = "live-update")] proposal: Option<&mut UnixStream>,
) -> Result<()> {
    let expected = Expected {
        format: staged.format,
        revision: staged.revision.clone(),
        installed: matches!(action, Action::Install),
        handles: handles.len(),
        workspace_v2: !state.is_empty(),
    };
    let result = (|| -> Result<()> {
        staged.activate()?;
        #[cfg(feature = "live-update")]
        if let Some(socket) = proposal {
            send(socket, ACTIVATE)?;
            let mut reply = [0];
            socket
                .read_exact(&mut reply)
                .context("The display stopped before confirming the update")?;
            match reply[0] {
                ACK_WORKSPACE => return Ok(()),
                UNKNOWN_WORKSPACE => {} // Keep the rollback and ordinary process fallback.
                _ => bail!("Unexpected display acknowledgement"),
            }
        }
        let (mut socket, input) = parent()?;
        let mut cmd = crate::service::host_command(&staged.executable);
        cmd.arg("--newfm-restore-v1")
            .current_dir("/")
            .stdin(input)
            .stdout(Stdio::null());
        // Keep the installed process independent of a one-line installer's
        // temporary shell and inherited output pipes.
        if state.is_empty() {
            cmd.stderr(Stdio::null());
            crate::worker::independent(&mut cmd);
        }
        let mut child = cmd.spawn().context(
            "Couldn’t start the replacement. Check execute permissions and available libraries.",
        )?;
        // Command retains the configured stdin. Drop that last parent-side
        // copy now so an early exit (including a version mismatch) produces
        // EOF immediately instead of keeping the UI dimmed until timeout.
        drop(cmd);
        let result = (|| -> Result<()> {
            send(&mut socket, &serde_json::to_vec(&expected)?)?;
            send(&mut socket, state)?;
            handles::send(&socket, handles)?;
            let mut reply = [0u8; 1];
            if socket.read_exact(&mut reply).is_err() {
                bail!("The new window didn’t open. Your original files and workspace are intact.");
            }
            match reply[0] {
                code if code == expected.ack() => Ok(()),
                ACK | ACK_TERMINALS => bail!(
                    "This build can’t restore the full workspace. Your original window is still open."
                ),
                WRONG_RELEASE => {
                    staged.discard_download();
                    bail!("The release changed. Check for updates again.")
                }
                UNKNOWN_WORKSPACE => bail!(
                    "This build couldn’t restore the open tabs. Your original workspace is still open."
                ),
                _ => bail!("Could not verify the new window"),
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })();
    if let Err(err) = result {
        staged.rollback()?;
        return Err(err.context(match action {
            Action::Install => "Installation rolled back",
            Action::Apply(_) => "Update rolled back",
        }));
    }
    staged.commit();
    Ok(())
}

pub(crate) fn restoring() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--newfm-restore-v1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_quota_and_disk_limits_through_nested_context() {
        for (code, hint) in [(libc::EDQUOT, "quota"), (libc::ENOSPC, "space")] {
            let error = anyhow::Error::new(io::Error::from_raw_os_error(code)).context("staging");
            assert!(installation_error(error).to_string().contains(hint));
        }
        let unrelated = anyhow::anyhow!("Unexpected receipt");
        assert_eq!(
            installation_error(unrelated).to_string(),
            "Unexpected receipt"
        );
    }

    #[test]
    fn recognise_older_workspaces_without_losing_new_state() {
        let mut request: Expected =
            serde_json::from_str(r#"{"revision":"abc","format":"Native","installed":true}"#)
                .unwrap();
        assert_eq!(request.ack(), ACK);
        request.handles = 1;
        assert_eq!(request.ack(), ACK_TERMINALS);
        request.workspace_v2 = true;
        let roundtrip: Expected =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(roundtrip.ack(), ACK_WORKSPACE);
        request.handles = 0;
        assert_eq!(request.ack(), ACK_WORKSPACE);
    }
}
