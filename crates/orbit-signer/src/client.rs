//! IPC client connecting `orbitd` to an isolated `orbit-signer` process.

use async_trait::async_trait;
use orbit_core::{CoreError, RunReceiptUnsignedInput, SignedRunReceipt, SigningKeyRecord};

use crate::ipc::{read_frame, write_frame, SignerIpcRequest, SignerIpcResponse};
use crate::{ReceiptSigner, SignerError};

/// Connects to an external `orbit-signer` OS process over Named Pipe (Windows) or Unix socket.
/// Never holds or receives private key bytes in the caller process.
#[derive(Debug, Clone)]
pub struct IsolatedSocketSigner {
    endpoint: String,
}

impl IsolatedSocketSigner {
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
        }
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub async fn shutdown_daemon(&self) -> Result<(), SignerError> {
        let _ = self.round_trip(SignerIpcRequest::Shutdown).await?;
        Ok(())
    }

    async fn round_trip(&self, req: SignerIpcRequest) -> Result<SignerIpcResponse, SignerError> {
        #[cfg(windows)]
        {
            use std::time::Duration;
            use tokio::net::windows::named_pipe::ClientOptions;
            let mut retries = 0u32;
            let mut client = loop {
                match ClientOptions::new().open(&self.endpoint) {
                    Ok(c) => break c,
                    Err(e) if matches!(e.raw_os_error(), Some(231) | Some(2)) && retries < 25 => {
                        // ERROR_PIPE_BUSY (231) or transient ERROR_FILE_NOT_FOUND (2) while
                        // the single-instance Named Pipe daemon re-arms between requests.
                        retries += 1;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(e) => return Err(SignerError::Io(e)),
                }
            };
            write_frame(&mut client, &req).await?;
            read_frame(&mut client).await
        }

        #[cfg(unix)]
        {
            use tokio::net::UnixStream;
            let mut stream = UnixStream::connect(&self.endpoint).await?;
            write_frame(&mut stream, &req).await?;
            read_frame(&mut stream).await
        }
    }
}

fn map_error(code: String, message: String) -> SignerError {
    if code == "SIGNING_KEY_REVOKED" {
        return SignerError::Core(CoreError::SigningKeyRevoked {
            kid: "active".to_string(),
            reason: message,
        });
    }
    if code == "SIGNING_KEY_NOT_FOUND" {
        return SignerError::Core(CoreError::SigningKeyNotFound { kid: message });
    }
    SignerError::Protocol(format!("{code}: {message}"))
}

#[async_trait]
impl ReceiptSigner for IsolatedSocketSigner {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError> {
        match self.round_trip(SignerIpcRequest::ActiveKey).await? {
            SignerIpcResponse::Key { key } => Ok(key),
            SignerIpcResponse::Error { code, message } => Err(map_error(code, message)),
            other => Err(SignerError::Protocol(format!("unexpected resp: {other:?}"))),
        }
    }

    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError> {
        match self.round_trip(SignerIpcRequest::ListPublicKeys).await? {
            SignerIpcResponse::Keys { keys } => Ok(keys),
            SignerIpcResponse::Error { code, message } => Err(map_error(code, message)),
            other => Err(SignerError::Protocol(format!("unexpected resp: {other:?}"))),
        }
    }

    async fn sign_receipt_payload(
        &self,
        input: RunReceiptUnsignedInput,
    ) -> Result<SignedRunReceipt, SignerError> {
        match self
            .round_trip(SignerIpcRequest::SignReceipt {
                input: Box::new(input),
            })
            .await?
        {
            SignerIpcResponse::Signed { receipt } => Ok(receipt),
            SignerIpcResponse::Error { code, message } => Err(map_error(code, message)),
            other => Err(SignerError::Protocol(format!("unexpected resp: {other:?}"))),
        }
    }

    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError> {
        match self.round_trip(SignerIpcRequest::RotateKey).await? {
            SignerIpcResponse::Key { key } => Ok(key),
            SignerIpcResponse::Error { code, message } => Err(map_error(code, message)),
            other => Err(SignerError::Protocol(format!("unexpected resp: {other:?}"))),
        }
    }

    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError> {
        match self
            .round_trip(SignerIpcRequest::RevokeKey {
                kid: kid.to_string(),
                reason: reason.to_string(),
            })
            .await?
        {
            SignerIpcResponse::Key { key } => Ok(key),
            SignerIpcResponse::Error { code, message } => Err(map_error(code, message)),
            other => Err(SignerError::Protocol(format!("unexpected resp: {other:?}"))),
        }
    }
}
