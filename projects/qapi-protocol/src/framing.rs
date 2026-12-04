//! The reads and writes of the mock sessions, on the halves of a Tokio
//! socket.
use crate::{Result, engine::Inbound};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The messages of a peer, read from `R` into the engine's [`Inbound`].
/// Partial input lives there, not in a disposable read future, so a
/// cancelled read loses nothing.
///
/// Messages are returned as their bytes, which the sessions decode.
pub(crate) struct JsonReader<R> {
    reader: R,
    inbound: Inbound,
    limit: usize,
}

impl<R: AsyncRead + Unpin> JsonReader<R> {
    pub fn new(reader: R, limit: usize) -> Self {
        Self { reader, inbound: Inbound::new(), limit }
    }

    pub async fn next(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(message) = self.inbound.frame(self.limit)? {
                return Ok(message);
            }
            let n = self.reader.read(self.inbound.space()).await?;
            if n == 0 {
                return Err(self.inbound.eof());
            }
            self.inbound.filled(n);
        }
    }

    pub async fn reset_at_sentinel(&mut self) -> Result<()> {
        self.inbound.reset();
        while !self.inbound.skip_to_sentinel() {
            let n = self.reader.read(self.inbound.space()).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "early eof",
                )
                .into());
            }
            self.inbound.filled(n);
        }
        Ok(())
    }
}

/// write_all can partially write or be cancelled. The owner must discard the
/// session on any failure; putting bytes in one buffer does not make I/O
/// atomic.
pub(crate) async fn write_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &serde_json::Value,
    limit: usize,
) -> Result<()> {
    let bytes = crate::engine::encode(value, limit)?;
    writer.write_all(&bytes).await?;
    Ok(())
}
