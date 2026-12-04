//! The client handles are `Send` and `Sync`, and the future of every client
//! and mock call is `Send`, so they can be shared and spawned on a
//! multi-threaded runtime, of tokio or of another executor. The future of
//! every client call is `Sync` as well, as a caller that boxes one as
//! `dyn Future + Send + Sync` needs. Each check is a type bound: if a type
//! or a future loses `Send` or `Sync`, this file no longer compiles. The
//! futures are only built inside closures that never run.

use qapi::{
    commands::QueryStatus,
    qga::commands::{GuestPing, GuestShutdown},
};
use qapi_protocol::{
    ClientOptions, Error, Qmp, QmpDriver, QmpEvents, async_io, blocking,
    qga::Qga,
    server::{QgaSession, QmpReader, QmpSession, QmpWriter},
};
use serde_json::Value;
use std::{
    os::fd::OwnedFd,
    panic::{RefUnwindSafe, UnwindSafe},
    path::Path,
    time::Duration,
};
use tokio::net::{UnixListener, UnixStream};

fn send_sync<T: Send + Sync>() {}

fn unwind_safe<T: UnwindSafe + RefUnwindSafe>() {}

fn send<T: Send>(_: T) {}

/// The check of a client call's future.
fn send_and_sync<T: Send + Sync>(_: T) {}

/// A value of any type, for the closures that are only type-checked.
fn any<T>() -> T {
    unreachable!("the closures are never called")
}

#[test]
fn handles_are_send_and_sync() {
    send_sync::<Qmp>();
    send_sync::<QmpEvents>();
    send_sync::<Qga>();
    send_sync::<blocking::Qmp>();
    send_sync::<blocking::Qga>();
    send_sync::<Error>();
    send_sync::<QmpSession>();
    send_sync::<QmpReader>();
    send_sync::<QmpWriter>();
    send_sync::<QgaSession>();
}

/// The guest agent handles stay unwind safe, whatever socket they hold: a
/// type that loses an auto trait breaks the callers that relied on it. The
/// async QMP handles hold tokio's channels and are unwind safe when those
/// are, which the oldest tokio that this crate builds with does not offer.
#[test]
fn guest_agent_handles_are_unwind_safe() {
    unwind_safe::<Qga>();
    unwind_safe::<blocking::Qga>();
}

#[test]
fn qmp_futures_are_send_and_sync() {
    let _: fn() = || {
        let path: &Path = any();
        send_and_sync(Qmp::new(path));
        send_and_sync(Qmp::connect_with_options(
            path,
            ClientOptions::default(),
        ));
        send_and_sync(Qmp::from_stream(any::<UnixStream>()));
        send_and_sync(Qmp::from_stream_with_options(
            any::<UnixStream>(),
            ClientOptions::default(),
        ));

        let qmp: &Qmp = any();
        let status = QueryStatus::default();
        let timeout = Duration::from_secs(1);
        send_and_sync(qmp.closed());
        send_and_sync(qmp.shutdown());
        send_and_sync(qmp.execute(&status));
        send_and_sync(qmp.execute_with_timeout(&status, timeout));
        send_and_sync(qmp.execute_oob(&status));
        send_and_sync(qmp.execute_oob_with_timeout(&status, timeout));
        send_and_sync(qmp.execute_raw::<Value>("query-status", Value::Null));
        send_and_sync(qmp.execute_raw_with_timeout::<Value>(
            "query-status",
            Value::Null,
            timeout,
        ));
        send_and_sync(
            qmp.execute_raw_oob::<Value>("query-status", Value::Null),
        );
        send_and_sync(qmp.execute_raw_oob_with_timeout::<Value>(
            "query-status",
            Value::Null,
            timeout,
        ));
        send_and_sync(qmp.execute_raw_with_fds::<Value>(
            "getfd",
            Value::Null,
            any::<Vec<OwnedFd>>(),
        ));
        send_and_sync(qmp.execute_raw_with_fds_and_timeout::<Value>(
            "getfd",
            Value::Null,
            any::<Vec<OwnedFd>>(),
            timeout,
        ));
        send_and_sync(qmp.getfd("fd", any::<OwnedFd>()));

        send_and_sync(any::<&mut QmpEvents>().recv());
    };
}

#[test]
fn qga_futures_are_send_and_sync() {
    let _: fn() = || {
        let path: &Path = any();
        send_and_sync(Qga::new(path));
        send_and_sync(Qga::connect_with_options(
            path,
            ClientOptions::default(),
        ));
        send_and_sync(Qga::from_stream(any::<UnixStream>()));
        send_and_sync(Qga::from_stream_with_options(
            any::<UnixStream>(),
            ClientOptions::default(),
        ));

        let qga: &mut Qga = any();
        send_and_sync(qga.execute(&GuestPing::default()));
        send_and_sync(
            qga.execute_with_reply_limit(&GuestPing::default(), 1024),
        );
        send_and_sync(qga.execute_raw::<Value>("guest-ping", Value::Null));
        send_and_sync(qga.send_no_response(&GuestShutdown::default()));
    };
}

/// The socket of the `async-io` feature.
type AsyncIoSocket = ::async_io::Async<std::os::unix::net::UnixStream>;

#[test]
fn async_io_futures_are_send_and_sync() {
    let _: fn() = || {
        let path: &Path = any();
        send_and_sync(async_io::connect(path, ClientOptions::default()));
        send_and_sync(async_io::connect_qga(path, ClientOptions::default()));
        send_and_sync(Qmp::handshake(
            any::<AsyncIoSocket>(),
            ClientOptions::default(),
        ));
        send_and_sync(Qga::handshake(
            any::<AsyncIoSocket>(),
            ClientOptions::default(),
        ));
        // The driver is a future that an executor of any runtime can run
        // on another thread, alone or after it was spawned. One task polls
        // it, so it is not `Sync`.
        send(any::<QmpDriver>());
    };
}

#[test]
fn handshake_futures_are_send_and_sync() {
    let _: fn() = || {
        send_and_sync(Qmp::handshake(
            any::<UnixStream>(),
            ClientOptions::default(),
        ));
        send_and_sync(Qga::handshake(
            any::<UnixStream>(),
            ClientOptions::default(),
        ));
    };
}

#[test]
fn mock_futures_are_send() {
    let _: fn() = || {
        send(QmpSession::accept(any::<&UnixListener>()));
        let session: &mut QmpSession = any();
        send(session.send_greeting(11, 1, 0));
        send(session.negotiate());
        send(session.recv_command());
        send(session.recv_command_full());
        send(session.send_return(Value::Null));
        send(session.send_return_with_id(Value::Null, None));
        send(session.send_error("GenericError", "failed"));
        send(session.send_event("STOP", Value::Null));

        let reader: &mut QmpReader = any();
        send(reader.recv_command_full());
        let writer: &mut QmpWriter = any();
        send(writer.send_return_with_id(Value::Null, None));
        send(writer.send_event("STOP", Value::Null));

        send(QgaSession::accept(any::<&UnixListener>()));
        let session: &mut QgaSession = any();
        send(session.handle_sync());
        send(session.recv_command());
        send(session.send_return(Value::Null));
        send(session.send_error("GenericError", "failed"));
    };
}
