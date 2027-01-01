//! Standalone `orbit-signer` OS-process daemon serving signing requests over
//! Windows Named Pipe (`\\.\pipe\orbit-signer-<id>`) or Unix Domain Socket (`0600`).

use std::path::PathBuf;
use std::sync::Arc;

use orbit_core::SignerTrustTier;
use tokio::io::{AsyncRead, AsyncWrite};
use uuid::Uuid;

use crate::ipc::{read_frame, write_frame, SignerIpcRequest, SignerIpcResponse};
use crate::local_dev::LocalDevSigner;
use crate::{ReceiptSigner, SignerError};

#[derive(Debug, Clone)]
pub struct SignerDaemonConfig {
    pub endpoint: String,
    pub keystore_path: PathBuf,
}

#[must_use]
pub fn default_signer_endpoint(id: Uuid) -> String {
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\orbit-signer-{id}")
    }
    #[cfg(unix)]
    {
        format!("/tmp/orbit-signer-{id}.sock")
    }
}

async fn handle_connection<S>(signer: Arc<LocalDevSigner>, mut stream: S) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let req: SignerIpcRequest = match read_frame(&mut stream).await {
        Ok(r) => r,
        Err(_) => return false,
    };
    let (resp, should_shutdown) = match req {
        SignerIpcRequest::ActiveKey => match signer.active_key().await {
            Ok(key) => (SignerIpcResponse::Key { key }, false),
            Err(e) => (err_resp(e), false),
        },
        SignerIpcRequest::ListPublicKeys => match signer.list_public_keys().await {
            Ok(keys) => (SignerIpcResponse::Keys { keys }, false),
            Err(e) => (err_resp(e), false),
        },
        SignerIpcRequest::SignReceipt { input } => {
            match signer.sign_receipt_payload(*input).await {
                Ok(receipt) => (SignerIpcResponse::Signed { receipt }, false),
                Err(e) => (err_resp(e), false),
            }
        }
        SignerIpcRequest::RotateKey => match signer.rotate_key().await {
            Ok(key) => (SignerIpcResponse::Key { key }, false),
            Err(e) => (err_resp(e), false),
        },
        SignerIpcRequest::RevokeKey { kid, reason } => match signer.revoke_key(&kid, &reason).await
        {
            Ok(key) => (SignerIpcResponse::Key { key }, false),
            Err(e) => (err_resp(e), false),
        },
        SignerIpcRequest::Shutdown => (SignerIpcResponse::Ok, true),
    };
    let _ = write_frame(&mut stream, &resp).await;
    should_shutdown
}

fn err_resp(err: SignerError) -> SignerIpcResponse {
    let core = err.into_core();
    SignerIpcResponse::Error {
        code: core.code().to_string(),
        message: core.to_string(),
    }
}

/// Starts the isolated `orbit-signer` IPC loop until receiving `Shutdown` or Ctrl-C.
pub async fn run_signer_daemon(cfg: SignerDaemonConfig) -> Result<(), SignerError> {
    let signer = Arc::new(LocalDevSigner::open_or_create(
        SignerTrustTier::IsolatedProcess,
        cfg.keystore_path,
    )?);

    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let mut first = true;
        loop {
            let server = ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create(&cfg.endpoint)?;
            first = false;
            tokio::select! {
                res = server.connect() => {
                    res?;
                    let handle_fut = handle_connection(Arc::clone(&signer), server);
                    if let Ok(true) = tokio::time::timeout(std::time::Duration::from_secs(30), handle_fut).await {
                        break;
                    }
                }
                _ = tokio::signal::ctrl_c() => break,
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use tokio::net::UnixListener;
        let sock_path = std::path::Path::new(&cfg.endpoint);
        if sock_path.exists() {
            // Fail closed if another live daemon is actively listening on this socket (CR #29).
            if tokio::net::UnixStream::connect(sock_path).await.is_ok() {
                return Err(SignerError::Protocol(format!(
                    "signer endpoint '{}' is already in use by a live daemon",
                    sock_path.display()
                )));
            }
            let _ = std::fs::remove_file(sock_path);
        }
        let listener = UnixListener::bind(sock_path)?;
        let _ = std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600));
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let handle_fut = handle_connection(Arc::clone(&signer), stream);
                    if let Ok(true) = tokio::time::timeout(std::time::Duration::from_secs(30), handle_fut).await {
                        break;
                    }
                }
                _ = tokio::signal::ctrl_c() => break,
            }
        }
        let _ = std::fs::remove_file(sock_path);
        Ok(())
    }
}
