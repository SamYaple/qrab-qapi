# qrab-qapi-protocol

Clients for QEMU's QMP monitor and the QEMU guest agent (QGA) over Unix
sockets, for the generated types of `qrab-qapi` or any other types that
implement the traits of `qrab-qapi-core`, plus bounded mock servers for
tests. The clients are async, on Tokio or on async-io for smol and
async-std, or blocking, with no runtime. Each connection negotiates and
owns its peer's QEMU version, so requests and replies are checked against
that release, and asks the peer once for the commands it offers, so that a
command this QEMU or guest agent cannot run fails before anything is sent.

The package is `qrab-qapi-protocol`; the library is `qapi_protocol`:

```toml
[dependencies]
qapi = { package = "qrab-qapi", version = "0.2" }
qapi-protocol = { package = "qrab-qapi-protocol", version = "0.2" }
```

```rust,no_run
use std::path::Path;

async fn print_status() -> qapi_protocol::Result<()> {
    let (qmp, _events) = qapi_protocol::Qmp::new(Path::new("/run/vm/qmp.sock")).await?;
    let status = qmp.execute(&qapi::commands::QueryStatus::default()).await?;
    println!("running: {}", status.running);
    qmp.shutdown().await;
    Ok(())
}
```

## Features

Each kind of client is a feature, and the features add up. A build with
none of them has only the types that need no runtime, such as `Error` and
`ClientOptions`.

| Feature | What it adds |
| --- | --- |
| `tokio`, on by default | The async `Qmp` and `qga::Qga` on Tokio's sockets and timers. Their constructors spawn the QMP connection's driver on Tokio. |
| `async-io` | The same `Qmp` and `qga::Qga` on [async-io](https://docs.rs/async-io)'s sockets and timers, for smol, async-std and any other executor: the `async_io` module. |
| `blocking` | `blocking::Qmp` and `blocking::Qga` on the standard library's sockets, with no runtime and no thread. |
| `stream` | `futures_core::Stream` for `QmpEvents`, the events of the async QMP client. |
| `mock` | The mock servers of the `server` module, for tests. They run on Tokio. |

The package's `examples` directory has a program for each kind of client:
`tokio`, `smol` and `blocking`.

### smol, async-std and other executors

```toml
[dependencies]
qapi-protocol = { package = "qrab-qapi-protocol", version = "0.2", default-features = false, features = ["async-io"] }
```

Nothing in this build spawns a task. `async_io::connect` returns the
connection's driver, a future that does the connection's I/O and
deadlines, for the caller to spawn on its executor:

```rust,no_run
use qapi_protocol::{ClientOptions, async_io};

async fn print_status() -> qapi_protocol::Result<()> {
    let (qmp, _events, driver) =
        async_io::connect("/run/vm/qmp.sock", ClientOptions::default()).await?;
    smol::spawn(driver).detach();
    let status = qmp.execute(&qapi::commands::QueryStatus::default()).await?;
    println!("running: {}", status.running);
    qmp.shutdown().await;
    Ok(())
}
```

With async-std, spawn the driver with `async_std::task::spawn(driver)`.
`async_io::connect_qga` connects a guest agent client, which needs no
driver. This build uses only Tokio's channels (`tokio::sync`), which work
on any executor: it has no Tokio runtime, reactor or timer.

### No runtime

```toml
[dependencies]
qapi-protocol = { package = "qrab-qapi-protocol", version = "0.2", default-features = false, features = ["blocking"] }
```

```rust,no_run
use qapi_protocol::blocking::Qmp;

fn print_status() -> qapi_protocol::Result<()> {
    let mut qmp = Qmp::connect("/run/vm/qmp.sock")?;
    let status = qmp.execute(&qapi::commands::QueryStatus::default())?;
    println!("running: {}", status.running);
    Ok(())
}
```

A blocking call does its I/O on the calling thread, and returns once its
reply arrived or its deadline passed. The clients take `&mut self`, so
calls run one at a time, and the QMP client has no out-of-band calls. This
build does not depend on Tokio.

### Mock servers

The mock servers are the `server` module, behind the `mock` feature:

```toml
[dev-dependencies]
qapi-protocol = { package = "qrab-qapi-protocol", version = "0.2", features = ["mock"] }
```

## License

Apache-2.0.
