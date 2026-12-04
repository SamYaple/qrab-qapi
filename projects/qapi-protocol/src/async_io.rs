//! The async clients on [async-io](https://docs.rs/async-io), for smol,
//! async-std and any other executor. Enabled by the `async-io` feature.
//!
//! These are the crate's [`Qmp`] and [`Qga`] on async-io's socket and
//! timers instead of tokio's, with the same calls, deadlines and errors.
//! Nothing here spawns: [`connect`] returns the connection's [`QmpDriver`]
//! for the caller to spawn on its executor or to poll next to its own work,
//! and a guest agent client needs no task.
//!
//! ```no_run
//! # async fn run(path: &std::path::Path) -> qapi_protocol::Result<()> {
//! use qapi::commands::QueryStatus;
//! use qapi_protocol::{ClientOptions, async_io};
//! let (qmp, _events, driver) =
//!     async_io::connect(path, ClientOptions::default()).await?;
//! smol::spawn(driver).detach();
//! let status = qmp.execute(&QueryStatus::default()).await?;
//! println!("{:?}", status.status);
//! # Ok(())
//! # }
//! ```
//!
//! With async-std, spawn the driver with `async_std::task::spawn(driver)`.
//! async-io's reactor runs on a thread of its own when no executor drives
//! it, so the clients work under every executor, at the cost of that
//! thread's wake-ups under one that is not built on async-io.
//!
//! A socket that is already connected, such as an inherited descriptor,
//! goes to [`Qmp::handshake`] or [`Qga::handshake`] as an
//! `async_io::Async<std::os::unix::net::UnixStream>`.
use crate::{
    ClientOptions, Qmp, QmpDriver, QmpEvents, Result, qga::Qga, socket,
};
use ::async_io::Async;
use std::{io, os::unix::net::UnixStream, path::Path, time::Instant};

/// Connect to the socket at `path` within the connect timeout. async-io
/// takes the `EAGAIN` of a connect to a busy listener for a connect in
/// progress, and then finds the socket not connected.
async fn connect_socket(
    path: &Path,
    options: &ClientOptions,
) -> Result<Async<UnixStream>> {
    options.validate(Instant::now())?;
    socket::connect(
        options.connect_timeout,
        || Async::<UnixStream>::connect(path),
        |error| error.kind() == io::ErrorKind::NotConnected,
    )
    .await
}

/// Connect to the QMP socket at `path` and handshake. The connection does
/// nothing until its [`QmpDriver`] runs: spawn it, or poll it next to the
/// calls.
pub async fn connect(
    path: impl AsRef<Path>,
    options: ClientOptions,
) -> Result<(Qmp, QmpEvents, QmpDriver)> {
    let socket = connect_socket(path.as_ref(), &options).await?;
    Qmp::handshake(socket, options).await
}

/// Connect to the guest agent socket at `path` and handshake.
pub async fn connect_qga(
    path: impl AsRef<Path>,
    options: ClientOptions,
) -> Result<Qga> {
    let socket = connect_socket(path.as_ref(), &options).await?;
    Qga::handshake(socket, options).await
}
