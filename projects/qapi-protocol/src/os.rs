//! What every client asks of the operating system beyond reading its
//! socket.
use crate::{Error, Result};
use std::{
    io,
    os::fd::{AsFd, OwnedFd},
};

/// One `send` of a prefix of `bytes`, with `fds` as SCM_RIGHTS in the same
/// message when there are any. Like `write()`, it sends nothing unless it
/// succeeds; unlike it, it never raises SIGPIPE.
pub(crate) fn send(
    socket: impl AsFd,
    bytes: &[u8],
    fds: &[OwnedFd],
) -> io::Result<usize> {
    use rustix::net::{
        SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg,
    };
    if fds.is_empty() {
        return Ok(rustix::net::send(socket, bytes, SendFlags::NOSIGNAL)?);
    }
    let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
    let mut space = vec![
        std::mem::MaybeUninit::uninit();
        rustix::cmsg_space!(ScmRights(borrowed.len()))
    ];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(&borrowed)) {
        return Err(io::Error::other(
            "the descriptors do not fit their control message",
        ));
    }
    let iov = [io::IoSlice::new(bytes)];
    Ok(sendmsg(socket, &iov, &mut control, SendFlags::NOSIGNAL)?)
}

/// The random nonce that a guest agent handshake synchronizes with.
pub(crate) fn sync_nonce() -> Result<i64> {
    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| {
        Error::SyncNonce(error.raw_os_error().map_or_else(
            || io::Error::other(error.to_string()),
            io::Error::from_raw_os_error,
        ))
    })?;
    Ok(i64::from_ne_bytes(nonce))
}
