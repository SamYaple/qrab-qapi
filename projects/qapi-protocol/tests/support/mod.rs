#![allow(dead_code)]
use qapi_protocol::{
    ClientOptions, Qmp, QmpEvents,
    qga::Qga,
    server::{QgaSession, QmpSession},
};
use tokio::net::UnixStream;

pub async fn qmp(options: ClientOptions) -> (Qmp, QmpEvents, QmpSession) {
    qmp_version(options, (11, 1, 3)).await
}

pub async fn qmp_version(
    options: ClientOptions,
    version: (u32, u32, u32),
) -> (Qmp, QmpEvents, QmpSession) {
    let (client, server) = UnixStream::pair().unwrap();
    let mut peer = QmpSession::from_stream(server);
    let (client, ()) =
        tokio::join!(Qmp::from_stream_with_options(client, options), async {
            peer.send_greeting(version.0, version.1, version.2).await.unwrap();
            peer.negotiate().await.unwrap();
        });
    let (client, events) = client.unwrap();
    (client, events, peer)
}

pub async fn qga(options: ClientOptions) -> (Qga, QgaSession) {
    qga_version(options, "11.1.3").await
}

pub async fn qga_version(
    options: ClientOptions,
    version: &str,
) -> (Qga, QgaSession) {
    let (client, server) = UnixStream::pair().unwrap();
    let mut peer = QgaSession::from_stream(server);
    let (client, ()) = tokio::join!(
        Qga::from_stream_with_options(client, options),
        async {
            peer.handle_sync().await.unwrap();
            assert_eq!(peer.recv_command().await.unwrap().0, "guest-info");
            peer.send_return(serde_json::json!({"version": version, "supported_commands": []}))
            .await
            .unwrap();
        }
    );
    (client.unwrap(), peer)
}

pub type RawReader = tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>;
pub type RawWriter = tokio::net::unix::OwnedWriteHalf;

pub async fn write(writer: &mut RawWriter, value: serde_json::Value) {
    use tokio::io::AsyncWriteExt;
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.extend_from_slice(b"\r\n");
    writer.write_all(&bytes).await.unwrap();
}
pub async fn read(reader: &mut RawReader) -> serde_json::Value {
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}
pub fn greeting() -> serde_json::Value {
    serde_json::json!({"QMP": {"version": {"qemu": {"major": 11, "minor": 1, "micro": 3}, "package": "test"}, "capabilities": ["oob"]}})
}
/// The error reply of a peer without `query-commands`, after which the
/// client checks calls against the release alone.
pub fn probe_refusal(id: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({"error": {"class": "CommandNotFound", "desc": "The command query-commands has not been found"}, "id": id})
}
pub async fn raw_qmp(
    options: ClientOptions,
) -> (Qmp, QmpEvents, RawReader, RawWriter) {
    let (client, peer) = UnixStream::pair().unwrap();
    let (read_half, mut writer) = peer.into_split();
    let mut reader = tokio::io::BufReader::new(read_half);
    let probe = options.probe_commands;
    let (client, ()) =
        tokio::join!(Qmp::from_stream_with_options(client, options), async {
            write(&mut writer, greeting()).await;
            let caps = read(&mut reader).await;
            write(
                &mut writer,
                serde_json::json!({"return": {}, "id": caps["id"]}),
            )
            .await;
            if probe {
                let query = read(&mut reader).await;
                assert_eq!(query["execute"], "query-commands");
                write(&mut writer, probe_refusal(&query["id"])).await;
            }
        });
    let (client, events) = client.unwrap();
    (client, events, reader, writer)
}

/// A peer for a client that does not run on tokio: `script` gets the peer's
/// end of a socket pair on a thread with a tokio runtime of its own, and
/// the client's end comes back with the thread. Join the thread to see the
/// script's assertions.
pub fn peer<F, Fut>(
    script: F,
) -> (std::os::unix::net::UnixStream, std::thread::JoinHandle<()>)
where
    F: FnOnce(UnixStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            server.set_nonblocking(true).unwrap();
            script(UnixStream::from_std(server).unwrap()).await;
        });
    });
    (client, thread)
}

/// [`peer`] as a mock QMP server that has greeted and negotiated.
pub fn qmp_peer<F, Fut>(
    script: F,
) -> (std::os::unix::net::UnixStream, std::thread::JoinHandle<()>)
where
    F: FnOnce(QmpSession) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    peer(move |stream| async move {
        let mut session = QmpSession::from_stream(stream);
        session.send_greeting(11, 1, 3).await.unwrap();
        session.negotiate().await.unwrap();
        script(session).await;
    })
}

/// [`peer`] as a mock guest agent that has synchronized and answered
/// `guest-info` with `info`.
pub fn qga_peer<F, Fut>(
    info: serde_json::Value,
    script: F,
) -> (std::os::unix::net::UnixStream, std::thread::JoinHandle<()>)
where
    F: FnOnce(QgaSession) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    peer(move |stream| async move {
        let mut session = QgaSession::from_stream(stream);
        session.handle_sync().await.unwrap();
        assert_eq!(session.recv_command().await.unwrap().0, "guest-info");
        session.send_return(info).await.unwrap();
        script(session).await;
    })
}

/// One line of a blocking socket as JSON, with the descriptors that arrived
/// with its bytes.
pub fn line_with_fds(
    stream: &std::os::unix::net::UnixStream,
) -> (serde_json::Value, Vec<std::os::fd::OwnedFd>) {
    use rustix::net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg,
    };
    let mut bytes = Vec::new();
    let mut fds = Vec::new();
    loop {
        let mut chunk = [0u8; 1];
        let mut space = [std::mem::MaybeUninit::uninit();
            rustix::cmsg_space!(ScmRights(4))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut iov = [std::io::IoSliceMut::new(&mut chunk)];
        let message =
            recvmsg(stream, &mut iov, &mut control, RecvFlags::empty())
                .unwrap();
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = message {
                fds.extend(received);
            }
        }
        assert_eq!(message.bytes, 1, "peer closed mid-line");
        if chunk[0] == b'\n' {
            return (serde_json::from_slice(&bytes).unwrap(), fds);
        }
        bytes.push(chunk[0]);
    }
}

/// A QMP server on a blocking socket, on a thread without a runtime, that
/// greets, negotiates, and checks that a `getfd` carries the read end of a
/// pipe holding `text` and that the `query-status` after it carries no
/// descriptor.
pub fn getfd_peer(
    text: &'static [u8],
) -> (std::os::unix::net::UnixStream, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    let thread = std::thread::spawn(move || {
        let send = |value: serde_json::Value| {
            (&server).write_all(format!("{value}\n").as_bytes()).unwrap();
        };
        send(greeting());
        let (capabilities, _) = line_with_fds(&server);
        assert_eq!(capabilities["execute"], "qmp_capabilities");
        send(serde_json::json!({"return": {}, "id": capabilities["id"]}));
        let (query, _) = line_with_fds(&server);
        assert_eq!(query["execute"], "query-commands");
        send(probe_refusal(&query["id"]));

        let (getfd, fds) = line_with_fds(&server);
        assert_eq!(getfd["execute"], "getfd");
        assert_eq!(getfd["arguments"]["fdname"], "tap0");
        assert_eq!(fds.len(), 1, "exactly the getfd descriptor");
        let mut read = std::fs::File::from(fds.into_iter().next().unwrap());
        let mut received = vec![0u8; text.len()];
        read.read_exact(&mut received).unwrap();
        assert_eq!(received, text);
        drop(read);
        send(serde_json::json!({"return": {}, "id": getfd["id"]}));

        let (plain, fds) = line_with_fds(&server);
        assert_eq!(plain["execute"], "query-status");
        assert!(fds.is_empty(), "a plain command carries no descriptors");
        send(
            serde_json::json!({"return": {"status": "running", "running": true}, "id": plain["id"]}),
        );
    });
    (client, thread)
}
