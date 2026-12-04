//! The clients on async-io, here under smol: the same calls as on tokio,
//! with the connection's driver spawned by the caller. With async-std,
//! spawn it with `async_std::task::spawn(driver)` instead.
//!
//! ```sh
//! cargo run -p qrab-qapi-protocol --example smol --features async-io -- \
//!     QMP_SOCKET [QGA_SOCKET]
//! ```
use qapi::{commands::QueryStatus, qga::commands::GuestInfo};
use qapi_protocol::{ClientOptions, async_io};
use smol::{Timer, future::FutureExt};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    smol::block_on(async {
        let mut args = std::env::args_os().skip(1);
        let qmp_socket =
            args.next().ok_or("usage: smol QMP_SOCKET [QGA_SOCKET]")?;

        let (qmp, mut events, driver) =
            async_io::connect(&qmp_socket, ClientOptions::default()).await?;
        // Nothing is sent and no deadline expires until the driver runs.
        smol::spawn(driver).detach();
        println!("QEMU {:?}", qmp.version());
        let status = qmp.execute(&QueryStatus::default()).await?;
        println!("status: {:?}", status.status);

        let event = async { Some(events.recv().await) }
            .or(async {
                Timer::after(Duration::from_secs(1)).await;
                None
            })
            .await;
        match event {
            Some(Some(event)) => println!("event: {}", event.event),
            Some(None) => println!("the connection closed"),
            None => println!("no event within a second"),
        }
        qmp.shutdown().await;

        if let Some(qga_socket) = args.next() {
            let mut qga =
                async_io::connect_qga(&qga_socket, ClientOptions::default())
                    .await?;
            let info = qga.execute(&GuestInfo::default()).await?;
            println!("guest agent {}", info.version);
        }
        Ok(())
    })
}
