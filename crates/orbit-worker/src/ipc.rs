//! Cross-platform length-prefixed Local IPC transport (`v1`) over
//! Unix domain sockets (`#[cfg(unix)]`) and Windows named pipes (`#[cfg(windows)]`).

use std::io;
use std::path::Path;
#[cfg(windows)]
use std::pin::Pin;
#[cfg(windows)]
use std::task::{Context, Poll};
use std::time::Duration;

use orbit_protocol::ipc_v1::{
    decode_frame, encode_frame, IpcEnvelope, IpcFrameError, MAX_IPC_FRAME_BYTES,
};
use thiserror::Error;
#[cfg(windows)]
use tokio::io::ReadBuf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("IPC framing error: {0}")]
    Frame(#[from] IpcFrameError),
}

/// Builds a platform-appropriate Local IPC address.
#[must_use]
pub fn default_ipc_address(data_dir: &Path, id: Uuid) -> String {
    #[cfg(windows)]
    {
        let _ = data_dir;
        format!(r"\\.\pipe\orbit-{id}")
    }
    #[cfg(unix)]
    {
        let short = id.simple().to_string();
        let sock_name = format!("o-{}.sock", &short[..12]);
        let candidate = data_dir.join(&sock_name);
        let candidate_str = candidate.to_string_lossy().into_owned();
        // Unix domain socket paths are capped at SUN_LEN (104 bytes on macOS, 108 on Linux).
        if candidate_str.len() <= 96 {
            candidate_str
        } else {
            let tmp_candidate = std::env::temp_dir().join(&sock_name);
            let tmp_str = tmp_candidate.to_string_lossy().into_owned();
            if tmp_str.len() <= 96 {
                tmp_str
            } else {
                format!("/tmp/{sock_name}")
            }
        }
    }
}

/// Writes a length-prefixed `v1` IPC frame (`[u32 BE len][UTF-8 JSON]`).
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    envelope: &IpcEnvelope,
) -> Result<(), IpcError> {
    let bytes = encode_frame(envelope, MAX_IPC_FRAME_BYTES)?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a length-prefixed `v1` IPC frame, rejecting oversized headers **before** allocating.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<IpcEnvelope, IpcError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let payload_len = u32::from_be_bytes(header) as usize;
    if payload_len > MAX_IPC_FRAME_BYTES {
        return Err(IpcFrameError::FrameTooLarge {
            len: payload_len,
            max: MAX_IPC_FRAME_BYTES,
        }
        .into());
    }

    let mut buf = vec![0u8; 4 + payload_len];
    buf[..4].copy_from_slice(&header);
    reader.read_exact(&mut buf[4..]).await?;
    Ok(decode_frame(&buf, MAX_IPC_FRAME_BYTES)?)
}

// ---------------------------------------------------------------------------
// Platform transport implementations
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    pub enum IpcStream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl AsyncRead for IpcStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match &mut *self {
                Self::Server(s) => Pin::new(s).poll_read(cx, buf),
                Self::Client(c) => Pin::new(c).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for IpcStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match &mut *self {
                Self::Server(s) => Pin::new(s).poll_write(cx, buf),
                Self::Client(c) => Pin::new(c).poll_write(cx, buf),
            }
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match &mut *self {
                Self::Server(s) => Pin::new(s).poll_flush(cx),
                Self::Client(c) => Pin::new(c).poll_flush(cx),
            }
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match &mut *self {
                Self::Server(s) => Pin::new(s).poll_shutdown(cx),
                Self::Client(c) => Pin::new(c).poll_shutdown(cx),
            }
        }
    }

    pub struct IpcListener {
        address: String,
        current: NamedPipeServer,
    }

    impl IpcListener {
        pub fn bind(address: impl Into<String>) -> io::Result<Self> {
            let address = address.into();
            let current = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&address)?;
            Ok(Self { address, current })
        }

        pub fn address(&self) -> &str {
            &self.address
        }

        pub async fn accept(&mut self) -> io::Result<IpcStream> {
            self.current.connect().await?;
            let next = ServerOptions::new().create(&self.address)?;
            let connected = std::mem::replace(&mut self.current, next);
            Ok(IpcStream::Server(connected))
        }
    }

    pub async fn connect_ipc(address: &str) -> io::Result<IpcStream> {
        const ERROR_PIPE_BUSY: i32 = 231;
        for attempt in 0..50 {
            match ClientOptions::new().open(address) {
                Ok(client) => return Ok(IpcStream::Client(client)),
                Err(e)
                    if attempt < 49
                        && (e.raw_os_error() == Some(ERROR_PIPE_BUSY)
                            || e.kind() == io::ErrorKind::NotFound) =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use tokio::net::{UnixListener, UnixStream};

    pub type IpcStream = UnixStream;

    pub struct IpcListener {
        address: String,
        listener: UnixListener,
    }

    impl IpcListener {
        pub fn bind(address: impl Into<String>) -> io::Result<Self> {
            let address = address.into();
            let _ = std::fs::remove_file(&address);
            if let Some(parent) = Path::new(&address).parent() {
                std::fs::create_dir_all(parent)?;
            }
            let listener = UnixListener::bind(&address)?;
            Ok(Self { address, listener })
        }

        pub fn address(&self) -> &str {
            &self.address
        }

        pub async fn accept(&mut self) -> io::Result<IpcStream> {
            let (stream, _) = self.listener.accept().await?;
            Ok(stream)
        }
    }

    pub async fn connect_ipc(address: &str) -> io::Result<IpcStream> {
        for attempt in 0..50 {
            match UnixStream::connect(address).await {
                Ok(stream) => return Ok(stream),
                Err(_) if attempt < 49 => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
}

pub use platform::{connect_ipc, IpcListener, IpcStream};
