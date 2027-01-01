//! Download and system-operation workers live outside the browser session.
//! A one-use socket carries a reviewed argument vector, never a command line
//! or a replayable job file. Only the worker owns the installer's terminal.
mod dialogue;
mod journal;
mod process;
use crate::{activation::Tool, runner::Plan};
use anyhow::{Context, Result, ensure};
use dialogue::clean;
pub(crate) use dialogue::{Answer, Kind, Question};
pub(crate) use journal::{answer, directory, dismiss, list};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::Stdio,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum State {
    Active,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Job {
    pub id: String,
    pub origin: Tool,
    pub title: String,
    pub runtime: bool,
    #[serde(default)]
    pub cancellable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<crate::update::Release>,
    pub started: u64,
    pub updated: u64,
    pub state: State,
    pub stage: String,
    pub percent: Option<u8>,
    pub rate: Option<String>,
    pub question: Option<Question>,
}
impl Job {
    pub fn active(&self) -> bool {
        self.state == State::Active
    }
    pub fn failed(&self) -> bool {
        matches!(self.state, State::Failed | State::Interrupted)
    }
}
#[derive(Serialize, Deserialize)]
struct Request {
    origin: Tool,
    title: String,
    plan: Plan,
    runtime: Option<Console>,
    #[serde(default)]
    services: Vec<crate::doctor::Service>,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Console {
    pub rows: u16,
    pub cols: u16,
    pub connected: bool,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Input {
    Text(String),
    Resize(u16, u16),
    Terminate,
}
pub(crate) struct Link(pub UnixStream);
impl Link {
    pub fn send(&mut self, msg: &Input) -> Result<()> {
        send_packet(&mut self.0, &serde_json::to_vec(msg)?)
    }
    pub fn receive(&mut self) -> Result<Option<Vec<u8>>> {
        let data = packet(&mut self.0)?;
        Ok((!data.is_empty()).then_some(data))
    }
}
const LIMIT: usize = 512 * 1024;
fn send_packet(out: &mut impl Write, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= LIMIT, "Request too large");
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    Ok(())
}
fn packet(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= LIMIT, "Invalid message size");
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}
pub(crate) fn submit(
    origin: Tool,
    title: String,
    plan: Plan,
    runtime: Option<Console>,
) -> Result<(String, Link)> {
    submit_with_services(origin, title, plan, runtime, vec![])
}
pub(crate) fn submit_with_services(
    origin: Tool,
    title: String,
    plan: Plan,
    runtime: Option<Console>,
    services: Vec<crate::doctor::Service>,
) -> Result<(String, Link)> {
    let data = serde_json::to_vec(&Request {
        origin,
        title,
        plan,
        runtime,
        services,
    })?;
    send_request("--newfm-transfer", &data)
}
#[derive(Serialize, Deserialize)]
struct WindowsRequest {
    title: String,
    windows: crate::runner::manage::Job,
}
pub(crate) fn submit_windows(title: String, windows: crate::runner::manage::Job) -> Result<String> {
    Ok(send_request(
        "--newfm-transfer",
        &serde_json::to_vec(&WindowsRequest { title, windows })?,
    )?
    .0)
}
fn supervise_windows(id: &str, request: WindowsRequest, mut socket: UnixStream) -> Result<i32> {
    let mut record = journal::Journal::begin(id, Tool::Windows, &request.title, false, None)?;
    let cancel = directory()?.join(format!("{id}.cancel"));
    record.job.cancellable = matches!(
        request.windows,
        crate::runner::manage::Job::Install(..) | crate::runner::manage::Job::Steam { .. }
    );
    record.publish()?;
    let _ = socket.write_all(&[1]);
    drop(socket);
    let result = request.windows.run(&cancel, &mut |stage, percent, rate| {
        ensure!(!cancel.exists(), "Cancelled");
        if matches!(stage.as_str(), "Installing" | "Saving Steam options") {
            record.job.cancellable = false
        }
        record.job.stage = stage;
        record.job.percent = percent;
        record.job.rate = rate;
        record.publish()
    });
    match &result {
        Ok(detail) => record.finish(State::Completed, &clean(detail, 260)),
        Err(_) if cancel.exists() => record.finish(State::Cancelled, "Cancelled"),
        Err(e) => record.finish(State::Failed, &clean(&format!("{e:#}"), 260)),
    }
    let _ = std::fs::remove_file(cancel);
    Ok(i32::from(result.is_err()))
}
pub(crate) fn submit_update(release: &crate::update::Release) -> Result<String> {
    ensure!(release.for_this_copy(), "Invalid release for this copy");
    Ok(send_request("--newfm-download", &serde_json::to_vec(release)?)?.0)
}
fn send_request(mode: &str, data: &[u8]) -> Result<(String, Link)> {
    let id = journal::nonce()?;
    ensure!(data.len() <= LIMIT, "Installer request too large");
    let (mut local, remote) = UnixStream::pair()?;
    let mut worker = crate::worker::spawn(mode, &id, Stdio::from(OwnedFd::from(remote)))?;
    std::thread::Builder::new()
        .name("transfer-wait".into())
        .spawn(move || {
            let _ = worker.wait();
        })?;
    let timeout = Some(Duration::from_secs(10));
    local.set_write_timeout(timeout)?;
    local.set_read_timeout(timeout)?;
    send_packet(&mut local, data)?;
    let mut ack = [0];
    local
        .read_exact(&mut ack)
        .context("Couldn’t connect to the installer")?;
    ensure!(ack == [1], "The installer couldn't start");
    local.set_read_timeout(None)?;
    Ok((id, Link(local)))
}
pub(crate) fn automatic_update(release: &crate::update::Release) -> Result<bool> {
    update_job(&journal::nonce()?, release, || {})
}

fn update_job(id: &str, release: &crate::update::Release, started: impl FnOnce()) -> Result<bool> {
    let mut journal = journal::Journal::begin(
        id,
        Tool::Software,
        "NewFM update",
        false,
        Some(release.clone()),
    )?;
    started();
    let result = crate::update::download(release, id, |stage, percent, rate| {
        journal.job.stage = stage;
        journal.job.percent = percent;
        journal.job.rate = rate;
        journal.publish()
    });
    match &result {
        Ok(true) => journal.finish(State::Completed, "Ready to apply in Settings"),
        Ok(false) => journal.finish(State::Cancelled, "Download cancelled"),
        Err(e) => journal.finish(State::Failed, &clean(&format!("{e:#}"), 260)),
    }
    result
}

pub(crate) fn supervise(id: &str, updating: bool) -> Result<i32> {
    ensure!(journal::valid(id));
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let peer = rustix::net::sockopt::socket_peercred(&socket)?;
    ensure!(peer.uid == rustix::process::geteuid());
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    let data = packet(&mut socket)?;
    if updating {
        let release: crate::update::Release = serde_json::from_slice(&data)?;
        ensure!(release.for_this_copy(), "Invalid release for this copy");
        let outcome = update_job(id, &release, || {
            let _ = socket.write_all(&[1]);
            drop(socket);
        });
        if matches!(outcome, Ok(true)) {
            // A manual download may finish after the last window closed.
            let _ = crate::update::automatic::wake(true);
        }
        return Ok(i32::from(outcome.is_err()));
    }
    let request: Request = match serde_json::from_slice(&data) {
        Ok(normal) => normal,
        Err(_) => return supervise_windows(id, serde_json::from_slice(&data)?, socket),
    };
    ensure!(matches!(
        request.origin,
        Tool::Software | Tool::Services | Tool::Windows | Tool::Remote
    ));
    ensure!(
        request.services.is_empty()
            || (request.origin == Tool::Software
                && request.services.len() <= 3
                && request.services.windows(2).all(|p| p[0] < p[1]))
    );
    ensure!(request.plan.program.is_absolute() && request.plan.cwd.is_absolute());
    ensure!(request.runtime.is_none() || request.origin == Tool::Windows);
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut journal = journal::Journal::begin(
        id,
        request.origin,
        &request.title,
        request.runtime.is_some(),
        None,
    )?;
    // A lost UI after submission never cancels a confirmed transaction.
    let _ = socket.write_all(&[1]);
    let result = process::run(request, &mut journal, &mut socket);
    let code = match result {
        Ok(code) => code,
        Err(_) => {
            journal.finish(State::Failed, "Couldn’t start the installer or program");
            1
        }
    };
    let _ = send_packet(&mut socket, &[]);
    let _ = socket.write_all(&code.to_le_bytes());
    Ok(i32::try_from(code).unwrap_or(1))
}

#[test]
fn frames_are_bounded_and_preserve_literal_arguments() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let mut plan = Plan::new("/bin/false");
    plan.arg(OsString::from_vec(vec![b' ', 255, b'&']));
    let mut data = vec![];
    send_packet(&mut data, &serde_json::to_vec(&plan).unwrap()).unwrap();
    let restored: Plan = serde_json::from_slice(&packet(&mut &data[..]).unwrap()).unwrap();
    assert_eq!(plan.args, restored.args);
    assert!(packet(&mut &u32::MAX.to_le_bytes()[..]).is_err());
}
