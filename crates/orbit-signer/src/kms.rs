//! Pluggable external KMS / HSM adapter (`SignerTrustTier::ExternalKms`).

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use ed25519_dalek::{Signer, SigningKey};
use orbit_core::{
    build_dsse_pae, canonical_json_bytes, hex_encode_lower, wrap_signed_receipt, CoreError,
    RunReceiptUnsignedInput, SignedRunReceipt, SignerTrustTier, SigningKeyRecord, SigningKeyStatus,
    RECEIPT_PAYLOAD_TYPE,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{generate_seed_32, ReceiptSigner, SignerError};

/// Backend trait for AWS KMS, GCP KMS, HashiCorp Vault Transit, or PKCS#11 HSM signing.
#[async_trait]
pub trait KmsSigningBackend: Send + Sync {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError>;
    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError>;
    async fn sign_bytes(&self, kid: &str, message: &[u8]) -> Result<Vec<u8>, SignerError>;
    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError>;
    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError>;
}

/// Receipt signer delegating cryptographic signing to an external [`KmsSigningBackend`].
pub struct ExternalKmsSigner<B: KmsSigningBackend> {
    backend: B,
    seq_by_kid: Mutex<BTreeMap<String, u64>>,
}

impl<B: KmsSigningBackend> ExternalKmsSigner<B> {
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            seq_by_kid: Mutex::new(BTreeMap::new()),
        }
    }
}

#[async_trait]
impl<B: KmsSigningBackend> ReceiptSigner for ExternalKmsSigner<B> {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError> {
        self.backend.active_key().await
    }

    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError> {
        self.backend.list_public_keys().await
    }

    async fn sign_receipt_payload(
        &self,
        input: RunReceiptUnsignedInput,
    ) -> Result<SignedRunReceipt, SignerError> {
        let key = self.backend.active_key().await?;
        if key.status == SigningKeyStatus::Revoked {
            return Err(SignerError::Core(CoreError::SigningKeyRevoked {
                kid: key.kid,
                reason: key
                    .revocation_reason
                    .unwrap_or_else(|| "revoked".to_string()),
            }));
        }
        let seq = {
            let mut map = self.seq_by_kid.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(key.kid.clone()).or_insert(1);
            let current = *entry;
            *entry = entry.saturating_add(1);
            current
        };
        let payload = input.into_payload(
            key.kid.clone(),
            SignerTrustTier::ExternalKms,
            seq,
            OffsetDateTime::now_utc(),
        );
        let canon = canonical_json_bytes(&payload)?;
        let pae = build_dsse_pae(RECEIPT_PAYLOAD_TYPE, &canon);
        let sig_bytes = self.backend.sign_bytes(&key.kid, &pae).await?;
        if sig_bytes.len() != 64 {
            return Err(SignerError::Protocol(format!(
                "KMS returned {}-byte signature; expected 64 bytes",
                sig_bytes.len()
            )));
        }
        Ok(wrap_signed_receipt(
            key.kid,
            &payload,
            hex_encode_lower(&sig_bytes),
        )?)
    }

    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError> {
        self.backend.rotate_key().await
    }

    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError> {
        self.backend.revoke_key(kid, reason).await
    }
}

struct KmsSlot {
    record: SigningKeyRecord,
    key: SigningKey,
}

/// Deterministic in-memory [`KmsSigningBackend`] for contract tests (no network/cloud needed).
pub struct InMemoryKmsBackend {
    state: Mutex<(String, BTreeMap<String, KmsSlot>)>,
}

impl InMemoryKmsBackend {
    pub fn new() -> Result<Self, SignerError> {
        let now = OffsetDateTime::now_utc();
        let kid = format!("kms-{}", Uuid::new_v4().simple());
        let key = SigningKey::from_bytes(&generate_seed_32()?);
        let record = SigningKeyRecord {
            kid: kid.clone(),
            public_key_hex: hex_encode_lower(key.verifying_key().as_bytes()),
            signer_trust_tier: SignerTrustTier::ExternalKms,
            status: SigningKeyStatus::Active,
            created_at: now,
            rotated_at: None,
            revoked_at: None,
            revocation_reason: None,
        };
        let mut map = BTreeMap::new();
        map.insert(kid.clone(), KmsSlot { record, key });
        Ok(Self {
            state: Mutex::new((kid, map)),
        })
    }
}

#[async_trait]
impl KmsSigningBackend for InMemoryKmsBackend {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.1.get(&st.0)
            .map(|s| s.record.clone())
            .ok_or_else(|| SignerError::Core(CoreError::SigningKeyNotFound { kid: st.0.clone() }))
    }

    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.1.values().map(|s| s.record.clone()).collect())
    }

    async fn sign_bytes(&self, kid: &str, message: &[u8]) -> Result<Vec<u8>, SignerError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let slot = st.1.get(kid).ok_or_else(|| {
            SignerError::Core(CoreError::SigningKeyNotFound {
                kid: kid.to_string(),
            })
        })?;
        Ok(slot.key.sign(message).to_bytes().to_vec())
    }

    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = OffsetDateTime::now_utc();
        let active_id = st.0.clone();
        if let Some(old) = st.1.get_mut(&active_id) {
            if old.record.status == SigningKeyStatus::Active {
                old.record.status = SigningKeyStatus::VerifyOnly;
                old.record.rotated_at = Some(now);
            }
        }
        let kid = format!("kms-{}", Uuid::new_v4().simple());
        let key = SigningKey::from_bytes(&generate_seed_32()?);
        let record = SigningKeyRecord {
            kid: kid.clone(),
            public_key_hex: hex_encode_lower(key.verifying_key().as_bytes()),
            signer_trust_tier: SignerTrustTier::ExternalKms,
            status: SigningKeyStatus::Active,
            created_at: now,
            rotated_at: None,
            revoked_at: None,
            revocation_reason: None,
        };
        st.0 = kid.clone();
        st.1.insert(
            kid,
            KmsSlot {
                record: record.clone(),
                key,
            },
        );
        Ok(record)
    }

    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = OffsetDateTime::now_utc();
        let slot = st.1.get_mut(kid).ok_or_else(|| {
            SignerError::Core(CoreError::SigningKeyNotFound {
                kid: kid.to_string(),
            })
        })?;
        slot.record.status = SigningKeyStatus::Revoked;
        slot.record.revoked_at = Some(now);
        slot.record.revocation_reason = Some(reason.trim().to_string());
        Ok(slot.record.clone())
    }
}
