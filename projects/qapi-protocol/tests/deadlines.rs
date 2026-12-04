//! A handshake, a call and a wait for an event return at their deadline
//! also while the peer sends without pause, on every client. Such a peer
//! keeps every read ready, so a client that looked at its clock only when it
//! had to wait would not look at it at all, and an async one would keep its
//! executor from every other task.
//!
//! Each peer is a thread on a blocking socket that sends until its client
//! closed. A client that missed its deadline returns only when the peer
//! gave up, and with another error than the timeout.
use qapi::{commands::QueryStatus, qga::commands::GuestPing};
use qapi_protocol::{
    ClientOptions, Error, Qmp, TimeoutPhase, blocking, qga::Qga,
};
use std::{
    future::Future,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_millis(100);

/// How late a client may notice its deadline. It looks at its clock again
/// after one read, or after a millisecond of them: far sooner than this,
/// also in a debug build on a busy machine.
const LATE: Duration = Duration::from_secs(2);

/// How long a peer sends before it gives up on its client.
const GIVE_UP: Duration = Duration::from_secs(10);

/// Blank lines, which every client skips: what a QMP peer sends here in
/// place of a reply, and a guest agent in place of the reply to a call.
static BLANK_LINES: [u8; 65536] = [b'\n'; 65536];

/// Replies to the synchronization of an earlier client, which a guest
/// agent handshake reads past: each follows a sentinel and echoes a number
/// that is not this client's.
fn stale_replies() -> Vec<u8> {
    b"\xff{\"return\": 1}\n".repeat(4096)
}

/// Whole events, which a QMP peer may send before any reply.
fn events() -> Vec<u8> {
    b"{\"event\": \"TICK\", \"timestamp\": {\"seconds\": 1, \"microseconds\": 2}}\r\n"
        .repeat(960)
}

/// Send `chunk` again and again, until the client closed its socket.
fn flood(mut socket: UnixStream, chunk: &[u8]) {
    let start = Instant::now();
    while start.elapsed() < GIVE_UP {
        if socket.write_all(chunk).is_err() {
            return;
        }
    }
}

fn line(reader: &mut BufReader<UnixStream>) -> serde_json::Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

type Peer = (UnixStream, JoinHandle<()>);

/// A guest agent that synchronizes, answers `guest-info`, reads one command
/// and answers it with blank lines without end.
fn agent_flooding_a_call() -> Peer {
    let (client, server) = UnixStream::pair().unwrap();
    let peer = thread::spawn(move || {
        let mut reader = BufReader::new(server.try_clone().unwrap());
        let mut writer = server;
        let mut sentinel = [0];
        reader.read_exact(&mut sentinel).unwrap();
        assert_eq!(sentinel, [0xff]);
        let nonce = line(&mut reader)["arguments"]["id"].as_i64().unwrap();
        writer.write_all(&[0xff]).unwrap();
        writer
            .write_all(format!("{{\"return\": {nonce}}}\n").as_bytes())
            .unwrap();
        assert_eq!(line(&mut reader)["execute"], "guest-info");
        writer.write_all(b"{\"return\": {\"version\": \"11.1.3\"}}\n").unwrap();
        assert_eq!(line(&mut reader)["execute"], "guest-ping");
        flood(writer, &BLANK_LINES);
    });
    (client, peer)
}

/// A guest agent's socket that sends stale replies from the start, and
/// never the reply to this client's synchronization.
fn agent_flooding_the_handshake() -> Peer {
    let (client, server) = UnixStream::pair().unwrap();
    (client, thread::spawn(move || flood(server, &stale_replies())))
}

const GREETING: &[u8] = b"{\"QMP\": {\"version\": {\"qemu\": {\"major\": 11, \"minor\": 1, \"micro\": 3}, \"package\": \"\"}, \"capabilities\": [\"oob\"]}}\r\n";

/// A QMP peer that greets and then sends `chunk` without end, with no reply
/// to `qmp_capabilities`.
fn qmp_flooding_the_handshake(chunk: Vec<u8>) -> Peer {
    let (client, mut server) = UnixStream::pair().unwrap();
    let peer = thread::spawn(move || {
        server.write_all(GREETING).unwrap();
        flood(server, &chunk);
    });
    (client, peer)
}

/// A QMP peer that negotiates, reads `commands` commands and then sends
/// `chunk` without end, with no reply to the last of them.
fn qmp_flooding_after_the_handshake(chunk: Vec<u8>, commands: usize) -> Peer {
    let (client, server) = UnixStream::pair().unwrap();
    let peer = thread::spawn(move || {
        let mut reader = BufReader::new(server.try_clone().unwrap());
        let mut writer = server;
        writer.write_all(GREETING).unwrap();
        let capabilities = line(&mut reader);
        assert_eq!(capabilities["execute"], "qmp_capabilities");
        let reply = serde_json::json!({"return": {}, "id": capabilities["id"]});
        writer.write_all(format!("{reply}\r\n").as_bytes()).unwrap();
        for _ in 0..commands {
            assert_eq!(line(&mut reader)["execute"], "query-status");
        }
        flood(writer, &chunk);
    });
    (client, peer)
}

/// The floods of a QMP handshake: blank lines, which are no message, and
/// events, each of which is one.
fn qmp_floods() -> [Vec<u8>; 2] {
    [BLANK_LINES.to_vec(), events()]
}

/// The outcome of a client whose peer flooded it since `start`: the timeout
/// of `phase`, noticed near its deadline.
#[track_caller]
fn timed_out<T>(result: Result<T, Error>, phase: TimeoutPhase, start: Instant) {
    let elapsed = start.elapsed();
    let error = result.err().expect("the peer never answers");
    assert!(
        matches!(error, Error::Timeout { phase: found, .. } if found == phase),
        "{error:?} after {elapsed:?}"
    );
    assert!(elapsed >= DEADLINE, "the deadline was {DEADLINE:?}: {elapsed:?}");
    assert!(elapsed < LATE, "the deadline was {DEADLINE:?}: {elapsed:?}");
}

fn handshake_options() -> ClientOptions {
    ClientOptions::default().with_handshake_timeout(DEADLINE)
}

fn call_options() -> ClientOptions {
    ClientOptions::default().with_command_timeout(DEADLINE)
}

/// The options of a QMP client whose first command is its call: it does not
/// ask the peer for its commands.
fn qmp_call_options() -> ClientOptions {
    call_options().with_probe_commands(false)
}

fn tokio_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// Run `client` as a spawned task of a tokio runtime, which is the hard
/// case for a deadline: the runtime turns its timer wheel only between the
/// polls of its tasks, and only after many of them while a task never
/// waits.
fn on_tokio<T: Send + 'static>(
    client: impl Future<Output = T> + Send + 'static,
) -> T {
    tokio_runtime().block_on(async { tokio::spawn(client).await.unwrap() })
}

fn tokio_socket(stream: UnixStream) -> tokio::net::UnixStream {
    stream.set_nonblocking(true).unwrap();
    tokio::net::UnixStream::from_std(stream).unwrap()
}

fn async_io_socket(stream: UnixStream) -> async_io::Async<UnixStream> {
    async_io::Async::new(stream).unwrap()
}

#[test]
fn a_blocking_guest_agent_call_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_a_call();
    let mut qga =
        blocking::Qga::from_stream_with_options(stream, call_options())
            .unwrap();
    let start = Instant::now();
    let result = qga.execute(&GuestPing::default());
    timed_out(result, TimeoutPhase::AfterDispatch, start);
    assert!(qga.is_closed(), "a reply could still arrive");
    drop(qga);
    peer.join().unwrap();
}

#[test]
fn a_tokio_guest_agent_call_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_a_call();
    on_tokio(async move {
        let socket = tokio_socket(stream);
        let mut qga = Qga::from_stream_with_options(socket, call_options())
            .await
            .unwrap();
        let start = Instant::now();
        let result = qga.execute(&GuestPing::default()).await;
        timed_out(result, TimeoutPhase::AfterDispatch, start);
        assert!(qga.is_closed(), "a reply could still arrive");
    });
    peer.join().unwrap();
}

#[test]
fn an_async_io_guest_agent_call_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_a_call();
    smol::block_on(async {
        let socket = async_io_socket(stream);
        let mut qga = Qga::handshake(socket, call_options()).await.unwrap();
        let start = Instant::now();
        let result = qga.execute(&GuestPing::default()).await;
        timed_out(result, TimeoutPhase::AfterDispatch, start);
        assert!(qga.is_closed(), "a reply could still arrive");
    });
    peer.join().unwrap();
}

#[test]
fn a_blocking_guest_agent_handshake_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_the_handshake();
    let start = Instant::now();
    let result =
        blocking::Qga::from_stream_with_options(stream, handshake_options());
    timed_out(result, TimeoutPhase::Handshake, start);
    peer.join().unwrap();
}

#[test]
fn a_tokio_guest_agent_handshake_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_the_handshake();
    on_tokio(async move {
        let socket = tokio_socket(stream);
        let start = Instant::now();
        let result =
            Qga::from_stream_with_options(socket, handshake_options()).await;
        timed_out(result, TimeoutPhase::Handshake, start);
    });
    peer.join().unwrap();
}

#[test]
fn an_async_io_guest_agent_handshake_returns_at_its_deadline() {
    let (stream, peer) = agent_flooding_the_handshake();
    smol::block_on(async {
        let socket = async_io_socket(stream);
        let start = Instant::now();
        let result = Qga::handshake(socket, handshake_options()).await;
        timed_out(result, TimeoutPhase::Handshake, start);
    });
    peer.join().unwrap();
}

#[test]
fn a_blocking_qmp_handshake_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_the_handshake(chunk);
        let start = Instant::now();
        let result = blocking::Qmp::from_stream_with_options(
            stream,
            handshake_options(),
        );
        timed_out(result, TimeoutPhase::Handshake, start);
        peer.join().unwrap();
    }
}

#[test]
fn a_tokio_qmp_handshake_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_the_handshake(chunk);
        on_tokio(async move {
            let socket = tokio_socket(stream);
            let start = Instant::now();
            let result =
                Qmp::from_stream_with_options(socket, handshake_options())
                    .await;
            timed_out(result, TimeoutPhase::Handshake, start);
        });
        peer.join().unwrap();
    }
}

#[test]
fn an_async_io_qmp_handshake_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_the_handshake(chunk);
        smol::block_on(async {
            let socket = async_io_socket(stream);
            let start = Instant::now();
            let result = Qmp::handshake(socket, handshake_options()).await;
            timed_out(result, TimeoutPhase::Handshake, start);
        });
        peer.join().unwrap();
    }
}

#[test]
fn a_blocking_qmp_call_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_after_the_handshake(chunk, 1);
        let mut qmp =
            blocking::Qmp::from_stream_with_options(stream, qmp_call_options())
                .unwrap();
        let start = Instant::now();
        let result = qmp.execute(&QueryStatus::default());
        timed_out(result, TimeoutPhase::AfterDispatch, start);
        assert!(qmp.is_closed(), "a reply could still arrive");
        drop(qmp);
        peer.join().unwrap();
    }
}

#[test]
fn a_tokio_qmp_call_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_after_the_handshake(chunk, 1);
        on_tokio(async move {
            let socket = tokio_socket(stream);
            let (qmp, _events) =
                Qmp::from_stream_with_options(socket, qmp_call_options())
                    .await
                    .unwrap();
            let start = Instant::now();
            let result = qmp.execute(&QueryStatus::default()).await;
            timed_out(result, TimeoutPhase::AfterDispatch, start);
        });
        peer.join().unwrap();
    }
}

#[test]
fn an_async_io_qmp_call_returns_at_its_deadline() {
    for chunk in qmp_floods() {
        let (stream, peer) = qmp_flooding_after_the_handshake(chunk, 1);
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let socket = async_io_socket(stream);
            let (qmp, _events, driver) =
                Qmp::handshake(socket, qmp_call_options()).await.unwrap();
            let driver = executor.spawn(driver);
            let start = Instant::now();
            let result = qmp.execute(&QueryStatus::default()).await;
            timed_out(result, TimeoutPhase::AfterDispatch, start);
            driver.await;
        }));
        peer.join().unwrap();
    }
}

/// A wait for an event has no call whose deadline the connection knows:
/// blank lines keep the socket readable and bring no event.
#[test]
fn a_blocking_wait_for_an_event_returns_at_its_deadline() {
    let (stream, peer) =
        qmp_flooding_after_the_handshake(BLANK_LINES.to_vec(), 0);
    let mut qmp =
        blocking::Qmp::from_stream_with_options(stream, qmp_call_options())
            .unwrap();
    let start = Instant::now();
    let event = qmp.wait_event(DEADLINE).unwrap();
    let elapsed = start.elapsed();
    assert!(event.is_none(), "{event:?}");
    assert!(elapsed >= DEADLINE, "the wait was for {DEADLINE:?}: {elapsed:?}");
    assert!(elapsed < LATE, "the wait was for {DEADLINE:?}: {elapsed:?}");
    drop(qmp);
    peer.join().unwrap();
}

/// The time that the other work of a flooded client's task waits for.
const OTHER_WORK: Duration = Duration::from_millis(20);

/// A flooded call is pending now and then, so that what shares its task or
/// its executor runs: here a timer that it is raced with, long before the
/// call's own deadline. async-io has no budget that would interrupt a
/// future that is always ready.
#[test]
fn a_flooded_async_io_call_lets_its_executor_run() {
    let (stream, peer) = agent_flooding_a_call();
    smol::block_on(async {
        let socket = async_io_socket(stream);
        let mut qga =
            Qga::handshake(socket, ClientOptions::default()).await.unwrap();
        let start = Instant::now();
        let timer_won = smol::future::or(
            async {
                let _ = qga.execute(&GuestPing::default()).await;
                false
            },
            async {
                smol::Timer::after(OTHER_WORK).await;
                true
            },
        )
        .await;
        let elapsed = start.elapsed();
        assert!(timer_won, "the call never was pending: {elapsed:?}");
        assert!(elapsed < LATE, "{elapsed:?}");
    });
    peer.join().unwrap();
}

/// The same on tokio, where a read that spent its task's budget is pending,
/// but so is tokio's timer then: the call must return to the runtime with
/// budget left. The task is the runtime's own, which the runtime polls
/// between two turns of its timer wheel.
#[test]
fn a_flooded_tokio_call_lets_its_task_run() {
    let (stream, peer) = agent_flooding_a_call();
    tokio_runtime().block_on(async move {
        let socket = tokio_socket(stream);
        let mut qga =
            Qga::from_stream_with_options(socket, ClientOptions::default())
                .await
                .unwrap();
        let ping = GuestPing::default();
        let start = Instant::now();
        let timer_won = tokio::select! {
            biased;
            _ = qga.execute(&ping) => false,
            () = tokio::time::sleep(OTHER_WORK) => true,
        };
        let elapsed = start.elapsed();
        assert!(timer_won, "the call never was pending: {elapsed:?}");
        assert!(elapsed < LATE, "{elapsed:?}");
    });
    peer.join().unwrap();
}
