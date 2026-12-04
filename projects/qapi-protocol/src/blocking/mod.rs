//! Blocking QMP and guest agent clients, for code without an async runtime:
//! a command-line tool, a test, or one thread of a synchronous program.
//! Enabled by the `blocking` feature.
//!
//! [`Qmp`] and [`Qga`] follow the same protocol rules as the async clients,
//! on a socket of the standard library. They start no thread and no
//! runtime: a call does its I/O on the calling thread, and returns once its
//! reply arrived or its deadline passed. The names of the calls, the
//! options, the deadlines and the errors are the async clients'.
//!
//! ```no_run
//! use qapi::commands::QueryStatus;
//! use qapi_protocol::blocking::Qmp;
//! # fn main() -> qapi_protocol::Result<()> {
//! let mut qmp = Qmp::connect("/run/vm/qmp.sock")?;
//! let status = qmp.execute(&QueryStatus::default())?;
//! println!("{:?}", status.status);
//! # Ok(())
//! # }
//! ```
//!
//! A client is used through `&mut self`, by one caller at a time. To share
//! one between threads, put it in a `Mutex`; calls then wait for each
//! other, and no call can overtake another, so the QMP client has no
//! out-of-band calls.
mod qga;
mod qmp;

pub use crate::engine::qga::FILE_READ_REPLY_BYTES;
use crate::{
    ClientOptions, Error, Result, TimeoutPhase,
    engine::{Inbound, SyncLine, qga::QgaCall},
    os,
};
pub use qga::Qga;
pub use qmp::Qmp;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use std::{
    io::{self, Read},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

/// The address of the socket at `path`. On Linux, a path that begins with a
/// NUL byte names a socket in the abstract namespace, where QEMU listens
/// with `abstract=on`, as it does for the connects of the async clients.
fn address(path: &Path) -> io::Result<rustix::net::SocketAddrUnix> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Some(name) = path.as_os_str().as_bytes().strip_prefix(b"\0") {
            return Ok(rustix::net::SocketAddrUnix::new_abstract_name(name)?);
        }
    }
    Ok(rustix::net::SocketAddrUnix::new(path)?)
}

/// `time` in whole microseconds, rounded up: what a socket's timeout counts
/// in. rustix before 1.1.5 rounds a time within a microsecond of the next
/// second to a million microseconds, which the kernel refuses.
fn whole_micros(time: Duration) -> Duration {
    let whole = time.subsec_nanos().is_multiple_of(1000);
    let micros = time.as_micros() + u128::from(!whole);
    Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX))
}

/// Connect to the socket at `path`. A listener whose backlog is full, as
/// QEMU's is while its monitor serves one client and others already wait
/// for it, makes a blocking connect wait; it waits for the connect timeout
/// at most.
fn connect(path: &Path, options: &ClientOptions) -> Result<UnixStream> {
    use rustix::net::{
        AddressFamily, SocketFlags, SocketType, connect, socket_with,
        sockopt::{Timeout, set_socket_timeout},
    };
    let timed_out = || Error::Timeout { phase: TimeoutPhase::Connect };
    let deadline = crate::deadline(
        Instant::now(),
        options.connect_timeout,
        "connect_timeout",
    )?;
    let address = address(path)?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .map_err(io::Error::from)?;
    loop {
        // The wait for room in the backlog ends with EAGAIN at the socket's
        // send timeout, and a signal handler interrupts it.
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out());
        }
        set_socket_timeout(&socket, Timeout::Send, Some(whole_micros(left)))
            .map_err(io::Error::from)?;
        match connect(&socket, &address) {
            Ok(()) => break,
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => return Err(timed_out()),
            Err(error) => return Err(io::Error::from(error).into()),
        }
    }
    set_socket_timeout(&socket, Timeout::Send, None)
        .map_err(io::Error::from)?;
    Ok(UnixStream::from(socket))
}

/// Whether a read or a write found the socket not ready, or was interrupted
/// before it moved a byte: the caller waits and tries again.
fn not_ready(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

/// A connected socket in nonblocking mode and the input read from it. Each
/// operation waits in `poll`, so that a deadline bounds it and a read can
/// go on while a write waits.
struct Channel {
    socket: UnixStream,
    inbound: Inbound,
}

impl Channel {
    fn new(socket: UnixStream) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self { socket, inbound: Inbound::new() })
    }

    /// Wait for `interest` on the socket, until `until` at most when it is
    /// given: what `poll` found, which is nothing when the time came first.
    /// It also reports an error and a hangup, which the read or the write
    /// that follows then returns.
    fn wait(
        &self,
        interest: PollFlags,
        until: Option<Instant>,
    ) -> io::Result<PollFlags> {
        loop {
            // A time too long for the system call is as good as none.
            let timeout = until.and_then(|until| {
                let left = until.saturating_duration_since(Instant::now());
                Timespec::try_from(left).ok()
            });
            let mut fds = [PollFd::new(&self.socket, interest)];
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => return Ok(fds[0].revents()),
                // A signal handler ran: wait for the rest of the time.
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// One write of a prefix of `bytes`, with `fds` as SCM_RIGHTS, without
    /// waiting. `None` when the socket takes nothing now.
    fn try_send(
        &self,
        bytes: &[u8],
        fds: &[std::os::fd::OwnedFd],
    ) -> io::Result<Option<usize>> {
        match os::send(&self.socket, bytes, fds) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => Ok(Some(n)),
            Err(error) if not_ready(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// One read into the inbound space, without waiting: the count, which
    /// is zero at the end of the input, or `None` when nothing is there.
    fn try_fill(&mut self) -> io::Result<Option<usize>> {
        match (&self.socket).read(self.inbound.space()) {
            Ok(n) => {
                self.inbound.filled(n);
                Ok(Some(n))
            }
            Err(error) if not_ready(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Write a prefix of `bytes` once the socket takes one: the count, or
    /// `None` when `deadline` passes first.
    fn send(&self, bytes: &[u8], deadline: Instant) -> Result<Option<usize>> {
        loop {
            if let Some(n) = self.try_send(bytes, &[])? {
                return Ok(Some(n));
            }
            if self.wait(PollFlags::OUT, Some(deadline))?.is_empty() {
                return Ok(None);
            }
        }
    }

    /// Read into the inbound space once the socket has input: the count,
    /// which is zero at the end of the input, or `None` when `deadline`
    /// passes first.
    fn fill(&mut self, deadline: Instant) -> Result<Option<usize>> {
        loop {
            // The clock comes before every read: a peer that sends without
            // pause keeps the socket readable, and then no wait looks at it.
            if Instant::now() >= deadline {
                return Ok(None);
            }
            if let Some(n) = self.try_fill()? {
                return Ok(Some(n));
            }
            if self.wait(PollFlags::IN, Some(deadline))?.is_empty() {
                return Ok(None);
            }
        }
    }

    /// Write all of `bytes`. `false` when `deadline` passes first, perhaps
    /// after a part of them left.
    fn write_all(&self, mut bytes: &[u8], deadline: Instant) -> Result<bool> {
        while !bytes.is_empty() {
            let Some(n) = self.send(bytes, deadline)? else {
                return Ok(false);
            };
            bytes = &bytes[n..];
        }
        Ok(true)
    }

    /// Write a guest agent call's request, recording each write in the
    /// call. `false` when `deadline` passes first.
    fn write_call(
        &self,
        call: &mut QgaCall,
        deadline: Instant,
    ) -> Result<bool> {
        while !call.transmit().is_empty() {
            let Some(n) = self.send(call.transmit(), deadline)? else {
                return Ok(false);
            };
            call.advance(n);
        }
        Ok(true)
    }

    /// The next message of at most `limit` JSON bytes, or `None` when
    /// `deadline` passes first; its partial input is kept.
    fn frame(
        &mut self,
        limit: usize,
        deadline: Instant,
    ) -> Result<Option<Vec<u8>>> {
        loop {
            if let Some(frame) = self.inbound.frame(limit)? {
                return Ok(Some(frame));
            }
            match self.fill(deadline)? {
                Some(0) => return Err(self.inbound.eof()),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    /// The next line of the guest agent handshake, as
    /// [`Inbound::sync_line`] scans it, or `None` when `deadline` passes
    /// first.
    fn sync_line(
        &mut self,
        limit: usize,
        deadline: Instant,
    ) -> Result<Option<SyncLine>> {
        self.inbound.reset();
        loop {
            if let Some(line) = self.inbound.sync_line(limit) {
                return Ok(Some(line));
            }
            match self.fill(deadline)? {
                // The end of the input is unexpected inside the scan.
                Some(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "early eof",
                    )
                    .into());
                }
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_timeout_is_whole_microseconds_rounded_up() {
        for (nanos, micros) in [
            (1, 1),
            (999, 1),
            (1_000, 1),
            (1_001, 2),
            (999_999_000, 999_999),
            // The time that an older rustix turns into a refused timeout.
            (999_999_001, 1_000_000),
            (1_999_999_999, 2_000_000),
        ] {
            assert_eq!(
                whole_micros(Duration::from_nanos(nanos)),
                Duration::from_micros(micros),
                "{nanos} ns"
            );
        }
        assert_eq!(
            whole_micros(Duration::MAX),
            Duration::from_micros(u64::MAX)
        );
    }
}
