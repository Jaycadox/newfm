//! Transfer open terminals through the same one-use socket as the workspace.
//! The receiving binary gets CLOEXEC descriptors. Numeric FD and PID values
//! from a serialized request are never used.
use anyhow::{Result, ensure};
use rustix::net::{
    self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use std::os::{
    fd::{AsFd, OwnedFd},
    unix::net::UnixStream,
};
use std::{
    io::{IoSlice, IoSliceMut},
    mem::MaybeUninit,
};

const MAX: usize = 128;
const MARKER: u8 = 0xf1;

pub(super) fn send(s: &UnixStream, handles: &[OwnedFd]) -> Result<()> {
    if handles.is_empty() {
        return Ok(());
    }
    ensure!(
        handles.len() <= MAX,
        "Too many terminal connections to transfer"
    );
    let fds = handles.iter().map(AsFd::as_fd).collect::<Vec<_>>();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    ensure!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
    ensure!(
        net::sendmsg(
            s,
            &[IoSlice::new(&[MARKER])],
            &mut ancillary,
            SendFlags::NOSIGNAL
        )? == 1
    );
    Ok(())
}

pub(super) fn receive(s: &UnixStream, count: usize) -> Result<Vec<OwnedFd>> {
    if count == 0 {
        return Ok(vec![]);
    }
    ensure!(count <= MAX, "Unexpected terminal count");
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let mut marker = [0];
    let msg = net::recvmsg(
        s,
        &mut [IoSliceMut::new(&mut marker)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    ensure!(
        msg.bytes == 1 && marker == [MARKER],
        "Invalid terminal handoff"
    );
    let mut received = Vec::with_capacity(count);
    for msg in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(handles) = msg {
            received.extend(handles);
        }
    }
    ensure!(received.len() == count, "Missing terminal connections");
    Ok(received)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    #[test]
    fn transfers_live_connections_and_checks_count() -> Result<()> {
        let (tx, rx) = UnixStream::pair()?;
        let (mut stream, other) = UnixStream::pair()?;
        let handles = [OwnedFd::from(other)];
        send(&tx, &handles)?;
        let fd = receive(&rx, 1)?.pop().unwrap();
        let mut imported = UnixStream::from(fd);
        stream.write_all(b"a")?;
        let mut text = [0u8];
        imported.read_exact(&mut text)?;
        assert_eq!(text, *b"a");
        send(&tx, &handles)?;
        assert!(receive(&rx, 2).is_err());
        assert!(receive(&rx, MAX + 1).is_err());
        Ok(())
    }
}
