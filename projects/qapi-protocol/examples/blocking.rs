//! The blocking clients: no async runtime and no thread.
//!
//! ```sh
//! cargo run -p qrab-qapi-protocol --example blocking --features blocking -- \
//!     QMP_SOCKET [QGA_SOCKET]
//! ```
use qapi::{commands::QueryStatus, qga::commands::GuestPing};
use qapi_protocol::blocking::{Qga, Qmp};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let qmp_socket =
        args.next().ok_or("usage: blocking QMP_SOCKET [QGA_SOCKET]")?;

    let mut qmp = Qmp::connect(&qmp_socket)?;
    println!("QEMU {:?}", qmp.version());
    let status = qmp.execute(&QueryStatus::default())?;
    println!("status: {:?}", status.status);

    // The events that arrived during the calls are queued.
    while let Some(event) = qmp.try_event() {
        println!("queued event: {}", event.event);
    }
    match qmp.wait_event(Duration::from_secs(1))? {
        Some(event) => println!("event: {}", event.event),
        None => println!("no event within a second"),
    }
    qmp.shutdown();

    if let Some(qga_socket) = args.next() {
        let mut qga = Qga::connect(&qga_socket)?;
        qga.execute(&GuestPing::default())?;
        println!("guest agent {:?} answers", qga.version());
    }
    Ok(())
}
