//! Framed length-prefixed JSON IPC protocol shared by `orbit-signer` daemon and client.

use orbit_core::{RunReceiptUnsignedInput, SignedRunReceipt, SigningKeyRecord};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::SignerError;

pub const MAX_SIGNER_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SignerIpcRequest {
    ActiveKey,
    ListPublicKeys,
    SignReceipt { input: Box<RunReceiptUnsignedInput> },
    RotateKey,
    RevokeKey { kid: String, reason: String },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignerIpcResponse {
    Key { key: SigningKeyRecord },
    Keys { keys: Vec<SigningKeyRecord> },
    Signed { receipt: SignedRunReceipt },
    Ok,
    Error { code: String, message: String },
}

pub async fn write_frame<W, T>(writer: &mut W, msg: &T) -> Result<(), SignerError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_SIGNER_FRAME_BYTES {
        return Err(SignerError::Protocol(format!(
            "signer IPC frame {} exceeds max {MAX_SIGNER_FRAME_BYTES}",
            payload.len()
        )));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R, T>(reader: &mut R) -> Result<T, SignerError>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_SIGNER_FRAME_BYTES {
        return Err(SignerError::Protocol(format!(
            "invalid signer IPC frame length {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
