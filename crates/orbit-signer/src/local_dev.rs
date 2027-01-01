//! In-process Ed25519 receipt signer explicitly stamped `SignerTrustTier::LocalDev`.
//!
//! Also serves as the internal key-material engine inside the standalone `orbit-signer` daemon
//! (which overrides the trust tier to `SignerTrustTier::IsolatedProcess`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use ed25519_dalek::{Signer, SigningKey};
use orbit_core::{
    build_dsse_pae, canonical_json_bytes, hex_encode_lower, wrap_signed_receipt, CoreError,
    RunReceiptUnsignedInput, SignedRunReceipt, SignerTrustTier, SigningKeyRecord, SigningKeyStatus,
    RECEIPT_PAYLOAD_TYPE,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::{generate_seed_32, ReceiptSigner, SignerError};

#[derive(Serialize, Deserialize)]
struct PersistedKeyEntry {
    record: SigningKeyRecord,
    seed_hex: String,
    next_seq: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedKeystore {
    active_kid: String,
    keys: Vec<PersistedKeyEntry>,
}

struct KeySlot {
    record: SigningKeyRecord,
    signing_key: SigningKey,
    next_seq: u64,
}

struct SignerState {
    active_kid: String,
    slots: BTreeMap<String, KeySlot>,
}

/// Ed25519 receipt signer supporting key rotation, revocation, monotonic `signer_seq`,
/// and optional persisted keystore file (private key bytes zeroize on drop via `ed25519-dalek`).
pub struct LocalDevSigner {
    trust_tier: SignerTrustTier,
    keystore_path: Option<PathBuf>,
    state: Mutex<SignerState>,
}

impl LocalDevSigner {
    /// Creates a fresh ephemeral in-memory dev signer stamped `SignerTrustTier::LocalDev`.
    pub fn new_ephemeral() -> Result<Self, SignerError> {
        Self::new_with_tier_and_path(SignerTrustTier::LocalDev, None)
    }

    /// Creates or loads a signer persisted at `keystore_path`.
    pub fn open_or_create(
        trust_tier: SignerTrustTier,
        keystore_path: PathBuf,
    ) -> Result<Self, SignerError> {
        Self::new_with_tier_and_path(trust_tier, Some(keystore_path))
    }

    fn new_with_tier_and_path(
        trust_tier: SignerTrustTier,
        keystore_path: Option<PathBuf>,
    ) -> Result<Self, SignerError> {
        let state = if let Some(ref path) = keystore_path {
            if path.exists() {
                load_keystore(path)?
            } else {
                let st = fresh_state(trust_tier)?;
                persist_keystore(path, &st)?;
                st
            }
        } else {
            fresh_state(trust_tier)?
        };
        Ok(Self {
            trust_tier,
            keystore_path,
            state: Mutex::new(state),
        })
    }

    fn persist_locked(&self, st: &SignerState) -> Result<(), SignerError> {
        if let Some(ref path) = self.keystore_path {
            persist_keystore(path, st)?;
        }
        Ok(())
    }
}

fn fresh_state(trust_tier: SignerTrustTier) -> Result<SignerState, SignerError> {
    let now = OffsetDateTime::now_utc();
    let kid = format!("rk-{}", Uuid::new_v4().simple());
    let seed = generate_seed_32()?;
    let signing_key = SigningKey::from_bytes(&seed);
    let public_key_hex = hex_encode_lower(signing_key.verifying_key().as_bytes());
    let record = SigningKeyRecord {
        kid: kid.clone(),
        public_key_hex,
        signer_trust_tier: trust_tier,
        status: SigningKeyStatus::Active,
        created_at: now,
        rotated_at: None,
        revoked_at: None,
        revocation_reason: None,
    };
    let mut slots = BTreeMap::new();
    slots.insert(
        kid.clone(),
        KeySlot {
            record,
            signing_key,
            next_seq: 1,
        },
    );
    Ok(SignerState {
        active_kid: kid,
        slots,
    })
}

fn persist_keystore(path: &Path, st: &SignerState) -> Result<(), SignerError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut keys: Vec<PersistedKeyEntry> = st
        .slots
        .values()
        .map(|slot| PersistedKeyEntry {
            record: slot.record.clone(),
            seed_hex: hex_encode_lower(&slot.signing_key.to_bytes()),
            next_seq: slot.next_seq,
        })
        .collect();
    let doc = PersistedKeystore {
        active_kid: st.active_kid.clone(),
        keys: std::mem::take(&mut keys),
    };
    let json = Zeroizing::new(serde_json::to_vec_pretty(&doc)?);
    let mut doc = doc;
    for entry in &mut doc.keys {
        entry.seed_hex.zeroize();
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &*json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn load_keystore(path: &Path) -> Result<SignerState, SignerError> {
    let raw = Zeroizing::new(std::fs::read(path)?);
    let mut doc: PersistedKeystore = serde_json::from_slice(&raw)?;
    let mut slots = BTreeMap::new();
    for mut entry in doc.keys.drain(..) {
        let seed_vec = Zeroizing::new(
            hex::decode(&entry.seed_hex)
                .map_err(|e| SignerError::Protocol(format!("invalid keystore seed hex: {e}")))?,
        );
        entry.seed_hex.zeroize();
        let seed: [u8; 32] = seed_vec
            .as_slice()
            .try_into()
            .map_err(|_| SignerError::Protocol("keystore seed must be 32 bytes".to_string()))?;
        let signing_key = SigningKey::from_bytes(&seed);
        slots.insert(
            entry.record.kid.clone(),
            KeySlot {
                record: entry.record,
                signing_key,
                next_seq: entry.next_seq.max(1),
            },
        );
    }
    Ok(SignerState {
        active_kid: doc.active_kid,
        slots,
    })
}

#[async_trait]
impl ReceiptSigner for LocalDevSigner {
    async fn active_key(&self) -> Result<SigningKeyRecord, SignerError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.slots
            .get(&st.active_kid)
            .map(|s| s.record.clone())
            .ok_or_else(|| {
                SignerError::Core(CoreError::SigningKeyNotFound {
                    kid: st.active_kid.clone(),
                })
            })
    }

    async fn list_public_keys(&self) -> Result<Vec<SigningKeyRecord>, SignerError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.slots.values().map(|s| s.record.clone()).collect())
    }

    async fn sign_receipt_payload(
        &self,
        input: RunReceiptUnsignedInput,
    ) -> Result<SignedRunReceipt, SignerError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let active_kid = st.active_kid.clone();
        let slot = st.slots.get_mut(&active_kid).ok_or_else(|| {
            SignerError::Core(CoreError::SigningKeyNotFound {
                kid: active_kid.clone(),
            })
        })?;
        if slot.record.status == SigningKeyStatus::Revoked {
            return Err(SignerError::Core(CoreError::SigningKeyRevoked {
                kid: active_kid,
                reason: slot
                    .record
                    .revocation_reason
                    .clone()
                    .unwrap_or_else(|| "revoked".to_string()),
            }));
        }
        let seq = slot.next_seq;
        slot.next_seq = slot.next_seq.saturating_add(1);
        let now = OffsetDateTime::now_utc();
        let payload = input.into_payload(active_kid.clone(), self.trust_tier, seq, now);
        let canon = canonical_json_bytes(&payload)?;
        let pae = build_dsse_pae(RECEIPT_PAYLOAD_TYPE, &canon);
        let sig = slot.signing_key.sign(&pae);
        let env = wrap_signed_receipt(active_kid, &payload, hex_encode_lower(&sig.to_bytes()))?;
        self.persist_locked(&st)?;
        Ok(env)
    }

    async fn rotate_key(&self) -> Result<SigningKeyRecord, SignerError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = OffsetDateTime::now_utc();
        let old_kid = st.active_kid.clone();
        if let Some(old) = st.slots.get_mut(&old_kid) {
            if old.record.status == SigningKeyStatus::Active {
                old.record.status = SigningKeyStatus::VerifyOnly;
                old.record.rotated_at = Some(now);
            }
        }
        let new_kid = format!("rk-{}", Uuid::new_v4().simple());
        let seed = generate_seed_32()?;
        let signing_key = SigningKey::from_bytes(&seed);
        let record = SigningKeyRecord {
            kid: new_kid.clone(),
            public_key_hex: hex_encode_lower(signing_key.verifying_key().as_bytes()),
            signer_trust_tier: self.trust_tier,
            status: SigningKeyStatus::Active,
            created_at: now,
            rotated_at: None,
            revoked_at: None,
            revocation_reason: None,
        };
        st.active_kid = new_kid.clone();
        st.slots.insert(
            new_kid,
            KeySlot {
                record: record.clone(),
                signing_key,
                next_seq: 1,
            },
        );
        self.persist_locked(&st)?;
        Ok(record)
    }

    async fn revoke_key(&self, kid: &str, reason: &str) -> Result<SigningKeyRecord, SignerError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = OffsetDateTime::now_utc();
        let slot = st.slots.get_mut(kid).ok_or_else(|| {
            SignerError::Core(CoreError::SigningKeyNotFound {
                kid: kid.to_string(),
            })
        })?;
        slot.record.status = SigningKeyStatus::Revoked;
        slot.record.revoked_at = Some(now);
        slot.record.revocation_reason = Some(reason.trim().to_string());
        let out = slot.record.clone();
        self.persist_locked(&st)?;
        Ok(out)
    }
}
