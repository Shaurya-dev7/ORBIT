//! Isolated receipt-signing boundary for ORBIT (`orbit.receipt.v1`).
//!
//! Provides a pluggable [`ReceiptSigner`] trait with three concrete backends:
//! - [`IsolatedSocketSigner`] + standalone `orbit-signer` daemon (Named Pipe / AF_UNIX `0600`).
//! - [`ExternalKmsSigner`] adapting any [`KmsSigningBackend`] (AWS/GCP KMS, Vault, HSM).
//! - [`LocalDevSigner`] in-process Ed25519 signer stamped `SignerTrustTier::LocalDev`.

pub mod client;
pub mod daemon;
pub mod ipc;
pub mod kms;
pub mod local_dev;

use async_trait::async_trait;
use orbit_core::{CoreError, RunReceiptUnsignedInput, SignedRunReceipt, SigningKeyRecord};

pub use client::IsolatedSocketSigner;
pub use daemon::{default_signer_endpoint, run_signer_daemon, SignerDaemonConfig};
pub use ipc::{SignerIpcRequest, SignerIpcResponse};
pub use kms::{ExternalKmsSigner, InMemoryKmsBackend, KmsSigningBackend};
pub use local_dev::LocalDevSigner;

/// Errors returned by receipt signer backends.
#[derive(Debug, thiserror::Error)]
pub enum SignerError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("signer i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("signer serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("signer protocol error: {0}")]
    Protocol(String),
}

impl SignerError {
    #[must_use]
    pub fn into_core(self) -> CoreError {
        match self {
            Self::Core(c) => c,
            Self::Io(e) => CoreError::ReceiptSigningFailed {
                reason: format!("signer i/o error: {e}"),
            },
            Self::Serde(e) => CoreError::ReceiptSigningFailed {
                reason: format!("signer JSON error: {e}"),
            },
            Self::Protocol(msg) => CoreError::ReceiptSigningFailed { reason: msg },
        }
    }
}

/// Pluggable receipt signer boundary (`orbitd` never touches private key bytes in isolated mode).
#[async_trait]
pub trait ReceiptSigner: Send + Sync {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError>;
    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError>;
    async fn sign_receipt_payload(
        &self,
        input: RunReceiptUnsignedInput,
    ) -> Result<SignedRunReceipt, SignerError>;
    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError>;
    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError>;
}

/// Generates 32 CSPRNG bytes for a fresh Ed25519 signing seed.
pub(crate) fn generate_seed_32() -> Result<[u8; 32], SignerError> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| {
        SignerError::Protocol(format!("OS CSPRNG failed to generate signing key: {e}"))
    })?;
    Ok(seed)
}
