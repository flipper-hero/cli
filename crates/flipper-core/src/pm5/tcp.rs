//! TCP socket transport for Proxmark 5 BWM Wi-Fi (`tcp:<host>:<port>`).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use crate::client::Transport;
use crate::error::{Error, Result};

/// Default TCP port exposed by the PM5 BWM Wi-Fi server.
pub const DEFAULT_TCP_PORT: u16 = 18888;

/// Normalizes a `host`, `host:port`, or `tcp:host[:port]` target into a socket address string.
pub fn normalize_tcp_target(target: &str) -> Result<String> {
    let trimmed = target.trim();
    let addr = trimmed.strip_prefix("tcp:").unwrap_or(trimmed);
    if addr.is_empty() {
        return Err(Error::Encode("TCP target cannot be empty".into()));
    }
    if addr.starts_with('[') {
        if addr.contains("]:") {
            Ok(addr.to_owned())
        } else {
            Ok(format!("{addr}:{DEFAULT_TCP_PORT}"))
        }
    } else if addr.contains(':') {
        Ok(addr.to_owned())
    } else {
        Ok(format!("{addr}:{DEFAULT_TCP_PORT}"))
    }
}

/// Byte-stream transport over a TCP socket to a Proxmark 5 BWM Wi-Fi server.
pub struct Pm5TcpTransport {
    read: OwnedReadHalf,
    write: OwnedWriteHalf,
}

impl Pm5TcpTransport {
    /// Connects to a PM5 BWM TCP endpoint (default port `18888`).
    pub async fn connect(target: &str, connect_timeout: Duration) -> Result<Self> {
        let addr = normalize_tcp_target(target)?;
        let stream = tokio::time::timeout(connect_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|error| Error::Transport(format!("tcp connect {addr}: {error}")))?;
        let _ = stream.set_nodelay(true);
        let (read, write) = stream.into_split();
        Ok(Self { read, write })
    }
}

impl Transport for Pm5TcpTransport {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        let mut buf = [0u8; 4096];
        let n = self
            .read
            .read(&mut buf)
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        if n == 0 {
            return Err(Error::NotConnected);
        }
        Ok(buf[..n].to_vec())
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.write
            .write_all(data)
            .await
            .map_err(|error| Error::Transport(error.to_string()))?;
        self.write
            .flush()
            .await
            .map_err(|error| Error::Transport(error.to_string()))
    }

    async fn close(&mut self) {
        let _ = self.write.shutdown().await;
    }
}
