//! The clients on tokio, the default: a QMP command, an event awaited with
//! a timeout, and a guest agent command.
//!
//! ```sh
//! cargo run -p qrab-qapi-protocol --example tokio -- QMP_SOCKET [QGA_SOCKET]
//! ```
use qapi::{commands::QueryStatus, qga::commands::GuestInfo};
use qapi_protocol::{Qmp, qga::Qga};
use std::{path::Path, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let qmp_socket =
        args.next().ok_or("usage: tokio QMP_SOCKET [QGA_SOCKET]")?;

    // The constructor spawns the connection's driver on this runtime.
    let (qmp, mut events) = Qmp::new(Path::new(&qmp_socket)).await?;
    println!("QEMU {:?}", qmp.version());
    let status = qmp.execute(&QueryStatus::default()).await?;
    println!("status: {:?}", status.status);

    match tokio::time::timeout(Duration::from_secs(1), events.recv()).await {
        Ok(Some(event)) => println!("event: {}", event.event),
        Ok(None) => println!("the connection closed"),
        Err(_) => println!("no event within a second"),
    }
    qmp.shutdown().await;

    if let Some(qga_socket) = args.next() {
        let mut qga = Qga::new(Path::new(&qga_socket)).await?;
        let info = qga.execute(&GuestInfo::default()).await?;
        println!("guest agent {}", info.version);
    }
    Ok(())
}
