//! Pure signed Run Receipt capsule (`orbit.receipt.v1`), DSSE PAE envelope,
//! RFC-8785-style deterministic JSON canonicalization, tool-call Merkle root,
//! and strict offline Ed25519 verification (`orbit-core`, zero I/O, zero clock).

use core::fmt;
use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::auth::TenantId;
use crate::context_builder::sha256_hex;
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, ContentDigest, ReceiptId, TaskId, WorkflowId};
use crate::license::parse_verifying_key_hex;
use crate::workspace_coord::{SandboxEnforcementTier, WorkspaceId};

/// Canonical version identifier for F1.2 Run Receipts.
pub const RECEIPT_SCHEMA_VERSION: &str = "orbit.receipt.v1";

/// Canonical DSSE payload media type for F1.2 Run Receipts.
pub const RECEIPT_PAYLOAD_TYPE: &str = "application/vnd.orbit.receipt.v1+json";

/// Explicit domain separator prepended to DSSE PAE bytes before Ed25519 signing/verification.
pub const RECEIPT_DSSE_DOMAIN: &[u8] = b"orbit-receipt-v1\0";

/// Trust boundary tier of the signer that attested a receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignerTrustTier {
    IsolatedProcess,
    ExternalKms,
    LocalDev,
}

impl SignerTrustTier {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IsolatedProcess => "isolated_process",
            Self::ExternalKms => "external_kms",
            Self::LocalDev => "local_dev",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "isolated_process" => Ok(Self::IsolatedProcess),
            "external_kms" => Ok(Self::ExternalKms),
            "local_dev" => Ok(Self::LocalDev),
            _ => Err(CoreError::InvalidInput {
                reason: format!("unknown signer_trust_tier '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for SignerTrustTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle status of a receipt signing key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningKeyStatus {
    Active,
    VerifyOnly,
    Revoked,
}

impl SigningKeyStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::VerifyOnly => "verify_only",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "active" => Ok(Self::Active),
            "verify_only" => Ok(Self::VerifyOnly),
            "revoked" => Ok(Self::Revoked),
            _ => Err(CoreError::InvalidInput {
                reason: format!("unknown signing key status '{raw}'"),
            }),
        }
    }
}

impl fmt::Display for SigningKeyStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Public signing key metadata exported in the receipt keyring (never contains private bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigningKeyRecord {
    pub kid: String,
    pub public_key_hex: String,
    pub signer_trust_tier: SignerTrustTier,
    pub status: SigningKeyStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub rotated_at: Option<OffsetDateTime>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub revoked_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_reason: Option<String>,
}

/// Cryptographically bound authenticated worker identity inside a receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerIdentityBinding {
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub worker_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_pool_id: Option<String>,
    pub worker_attestation_sha256: ContentDigest,
    pub sandbox_enforcement_tier: SandboxEnforcementTier,
}

/// Workspace tree & diff digest evidence captured in a receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceProof {
    pub workspace_id: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    pub base_tree_sha: ContentDigest,
    pub post_tree_sha: ContentDigest,
    pub diff_sha256: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_artifact_ref: Option<String>,
    #[serde(default)]
    pub files_changed: Vec<String>,
}

/// Proof entry for a single tool invocation included in the receipt Merkle tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallProofEntry {
    pub seq: u64,
    pub tool_name: String,
    pub args_sha256: ContentDigest,
    pub output_sha256: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

/// Reversibility classification recorded alongside clean `action_outcomes` evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectReversibilityClass {
    LocalWorkspace,
    CompensatableSaga,
    IrreversibleExternal,
}

impl EffectReversibilityClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalWorkspace => "local_workspace",
            Self::CompensatableSaga => "compensatable_saga",
            Self::IrreversibleExternal => "irreversible_external",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "local_workspace" => Ok(Self::LocalWorkspace),
            "compensatable_saga" => Ok(Self::CompensatableSaga),
            "irreversible_external" => Ok(Self::IrreversibleExternal),
            _ => Err(CoreError::InvalidInput {
                reason: format!("unknown reversibility_class '{raw}'"),
            }),
        }
    }
}

/// Append-only baseline evidence fact (zero statistical math or autonomy decisions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutcomeRecord {
    pub action_class: String,
    pub reversibility_class: EffectReversibilityClass,
    pub verification_status: String, // "passed" | "failed" | "unverified"
    pub conflict_status: String,     // "clean" | "conflicted" | "quarantined"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_override: Option<String>,
}

/// Unsigned input passed from `orbitd` to `ReceiptSigner::sign_receipt_payload`.
/// The signer stamps `signer_kid`, `signer_trust_tier`, monotonic `signer_seq`, and `signed_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReceiptUnsignedInput {
    pub receipt_id: ReceiptId,
    pub worker: WorkerIdentityBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_proof: Option<WorkspaceProof>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallProofEntry>,
    #[serde(default)]
    pub verifier_verdicts: Vec<Value>,
    #[serde(default)]
    pub effect_counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub action_outcomes: Vec<ActionOutcomeRecord>,
    pub pre_redaction_payload_sha256: ContentDigest,
    pub redacted: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub completed_at: OffsetDateTime,
}

impl RunReceiptUnsignedInput {
    /// Materializes a [`RunReceiptPayload`] with signer-attested metadata and computed Merkle root.
    #[must_use]
    pub fn into_payload(
        self,
        signer_kid: String,
        signer_trust_tier: SignerTrustTier,
        signer_seq: u64,
        signed_at: OffsetDateTime,
    ) -> RunReceiptPayload {
        let tool_calls_merkle_root = compute_tool_calls_merkle_root(&self.tool_calls);
        RunReceiptPayload {
            schema_version: RECEIPT_SCHEMA_VERSION.to_string(),
            receipt_id: self.receipt_id,
            signer_kid,
            signer_trust_tier,
            signer_seq,
            worker: self.worker,
            workspace_proof: self.workspace_proof,
            tool_calls_merkle_root,
            tool_calls: self.tool_calls,
            verifier_verdicts: self.verifier_verdicts,
            effect_counts: self.effect_counts,
            action_outcomes: self.action_outcomes,
            pre_redaction_payload_sha256: self.pre_redaction_payload_sha256,
            redacted: self.redacted,
            started_at: self.started_at,
            completed_at: self.completed_at,
            signed_at,
        }
    }
}

/// Signed Run Receipt payload decoupled from narrative chat logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReceiptPayload {
    pub schema_version: String,
    pub receipt_id: ReceiptId,
    pub signer_kid: String,
    pub signer_trust_tier: SignerTrustTier,
    pub signer_seq: u64,
    pub worker: WorkerIdentityBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_proof: Option<WorkspaceProof>,
    pub tool_calls_merkle_root: ContentDigest,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallProofEntry>,
    #[serde(default)]
    pub verifier_verdicts: Vec<Value>,
    #[serde(default)]
    pub effect_counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub action_outcomes: Vec<ActionOutcomeRecord>,
    pub pre_redaction_payload_sha256: ContentDigest,
    pub redacted: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub completed_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub signed_at: OffsetDateTime,
}

/// DSSE-style envelope carrying a canonicalized payload and strict Ed25519 signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedRunReceipt {
    pub payload_type: String,
    pub payload_b64: String,
    pub kid: String,
    pub signature_hex: String,
}

/// Deterministic canonical JSON (RFC-8785-style sorted object keys, zero whitespace).
#[must_use]
pub fn canonicalize_json_rfc8785(value: &Value) -> String {
    let normalized = sort_json_value(value);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "null".to_string())
}

fn sort_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted_keys: Vec<&String> = map.keys().collect();
            sorted_keys.sort();
            let mut out = Map::with_capacity(map.len());
            for k in sorted_keys {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), sort_json_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json_value).collect()),
        other => other.clone(),
    }
}

/// Serializes any [`Serialize`] value into deterministic canonical JSON bytes.
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, CoreError> {
    let val = serde_json::to_value(value).map_err(|e| CoreError::ReceiptSigningFailed {
        reason: format!("failed to convert receipt to JSON value: {e}"),
    })?;
    Ok(canonicalize_json_rfc8785(&val).into_bytes())
}

/// Computes a deterministic binary SHA-256 Merkle root over `tool_calls`.
/// Empty lists hash the explicit domain tag `b"orbit-tool-merkle-empty-v1"`.
#[must_use]
pub fn compute_tool_calls_merkle_root(entries: &[ToolCallProofEntry]) -> ContentDigest {
    if entries.is_empty() {
        let hex = sha256_hex(b"orbit-tool-merkle-empty-v1");
        return ContentDigest::new(hex).expect("sha256_hex always returns 64 lowercase hex chars");
    }

    let mut level: Vec<String> = entries
        .iter()
        .map(|entry| {
            let canon = canonical_json_bytes(entry).unwrap_or_default();
            let mut framed = Vec::with_capacity(1 + canon.len());
            framed.push(0x00); // leaf domain separator
            framed.extend_from_slice(&canon);
            sha256_hex(&framed)
        })
        .collect();

    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            let left = &pair[0];
            let right = pair.get(1).unwrap_or(left);
            let mut framed = Vec::with_capacity(1 + left.len() + right.len());
            framed.push(0x01); // internal node domain separator
            framed.extend_from_slice(left.as_bytes());
            framed.extend_from_slice(right.as_bytes());
            next.push(sha256_hex(&framed));
        }
        level = next;
    }

    ContentDigest::new(level.remove(0)).expect("sha256_hex always returns 64 lowercase hex chars")
}

/// Builds the domain-separated DSSE Pre-Authentication Encoding (PAE).
#[must_use]
pub fn build_dsse_pae(payload_type: &str, payload_bytes: &[u8]) -> Vec<u8> {
    let header = format!(
        "DSSEv1 {} {} {} ",
        payload_type.len(),
        payload_type,
        payload_bytes.len()
    );
    let mut out =
        Vec::with_capacity(RECEIPT_DSSE_DOMAIN.len() + header.len() + payload_bytes.len());
    out.extend_from_slice(RECEIPT_DSSE_DOMAIN);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload_bytes);
    out
}

/// Builds a [`SignedRunReceipt`] envelope from canonical payload bytes and a 64-byte signature hex.
pub fn wrap_signed_receipt(
    kid: String,
    payload: &RunReceiptPayload,
    signature_hex: String,
) -> Result<SignedRunReceipt, CoreError> {
    let canon = canonical_json_bytes(payload)?;
    Ok(SignedRunReceipt {
        payload_type: RECEIPT_PAYLOAD_TYPE.to_string(),
        payload_b64: STANDARD.encode(canon),
        kid,
        signature_hex,
    })
}

/// Detailed verification status emitted by [`verify_receipt_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReceiptVerificationStatus {
    Verified,
    VerifiedHistoricalKey,
    InvalidSignature,
    TamperedPayload,
    UnknownKey,
    KeyRevoked {
        #[serde(with = "time::serde::rfc3339::option")]
        revoked_at: Option<OffsetDateTime>,
        reason: Option<String>,
    },
    WorkerIdentityMismatch,
    UnsupportedSchemaVersion,
}

impl ReceiptVerificationStatus {
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        matches!(self, Self::Verified | Self::VerifiedHistoricalKey)
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::VerifiedHistoricalKey => "verified_historical_key",
            Self::InvalidSignature => "invalid_signature",
            Self::TamperedPayload => "tampered_payload",
            Self::UnknownKey => "unknown_key",
            Self::KeyRevoked { .. } => "key_revoked",
            Self::WorkerIdentityMismatch => "worker_identity_mismatch",
            Self::UnsupportedSchemaVersion => "unsupported_schema_version",
        }
    }
}

/// Output of [`verify_receipt_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptVerificationResult {
    pub status: ReceiptVerificationStatus,
    pub valid: bool,
    pub receipt_id: Option<ReceiptId>,
    pub kid: String,
    pub signer_trust_tier: Option<SignerTrustTier>,
    pub signer_seq: Option<u64>,
    pub revoked_after_signing: bool,
    pub detail: String,
}

fn parse_sig_64(hex_str: &str) -> Option<[u8; 64]> {
    if hex_str.len() != 128 {
        return None;
    }
    let bytes = hex_str.as_bytes();
    let mut out = [0u8; 64];
    let nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for i in 0..64 {
        let hi = nibble(bytes[i * 2])?;
        let lo = nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// Strict, zero-I/O, offline verifier for [`SignedRunReceipt`] envelopes.
///
/// Enforces `ed25519_dalek::VerifyingKey::verify_strict` (rejects malleable signatures),
/// canonical payload equality, key rotation/revocation policy, tool Merkle root integrity,
/// and optional strict [`WorkerIdentityBinding`] match.
#[must_use]
pub fn verify_receipt_offline(
    receipt: &SignedRunReceipt,
    keyring: &[SigningKeyRecord],
    expected_worker: Option<&WorkerIdentityBinding>,
    strict_reject_revoked: bool,
) -> ReceiptVerificationResult {
    if receipt.payload_type != RECEIPT_PAYLOAD_TYPE {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::UnsupportedSchemaVersion,
            valid: false,
            receipt_id: None,
            kid: receipt.kid.clone(),
            signer_trust_tier: None,
            signer_seq: None,
            revoked_after_signing: false,
            detail: format!("unsupported payload_type '{}'", receipt.payload_type),
        };
    }

    let Ok(payload_bytes) = STANDARD.decode(receipt.payload_b64.as_bytes()) else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::TamperedPayload,
            valid: false,
            receipt_id: None,
            kid: receipt.kid.clone(),
            signer_trust_tier: None,
            signer_seq: None,
            revoked_after_signing: false,
            detail: "payload_b64 is not valid standard base64".to_string(),
        };
    };

    let Ok(payload) = serde_json::from_slice::<RunReceiptPayload>(&payload_bytes) else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::TamperedPayload,
            valid: false,
            receipt_id: None,
            kid: receipt.kid.clone(),
            signer_trust_tier: None,
            signer_seq: None,
            revoked_after_signing: false,
            detail: "payload_b64 does not decode to a valid RunReceiptPayload".to_string(),
        };
    };

    if payload.schema_version != RECEIPT_SCHEMA_VERSION {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::UnsupportedSchemaVersion,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: format!("unsupported schema_version '{}'", payload.schema_version),
        };
    }

    // Verify canonical JSON encoding matches signed bytes exactly (prevents malleability).
    match canonical_json_bytes(&payload) {
        Ok(canon_bytes) if canon_bytes == payload_bytes => {}
        _ => {
            return ReceiptVerificationResult {
                status: ReceiptVerificationStatus::TamperedPayload,
                valid: false,
                receipt_id: Some(payload.receipt_id),
                kid: receipt.kid.clone(),
                signer_trust_tier: Some(payload.signer_trust_tier),
                signer_seq: Some(payload.signer_seq),
                revoked_after_signing: false,
                detail: "payload bytes are not in canonical sorted-key JSON form".to_string(),
            };
        }
    }

    // Verify envelope kid matches payload signer_kid.
    if receipt.kid != payload.signer_kid {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::TamperedPayload,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "envelope kid does not match payload.signer_kid".to_string(),
        };
    }

    // Verify tool_calls Merkle root matches entries.
    let expected_merkle = compute_tool_calls_merkle_root(&payload.tool_calls);
    if expected_merkle != payload.tool_calls_merkle_root {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::TamperedPayload,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "tool_calls_merkle_root mismatch".to_string(),
        };
    }

    // Lookup key in keyring.
    let Some(key_rec) = keyring.iter().find(|k| k.kid == receipt.kid) else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::UnknownKey,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: format!("unknown signing key kid '{}'", receipt.kid),
        };
    };

    // Verify Ed25519 signature strictly (rejects malleable signatures).
    let Some(pk_bytes) = parse_verifying_key_hex(&key_rec.public_key_hex).ok() else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::InvalidSignature,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "invalid public key encoding in keyring".to_string(),
        };
    };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pk_bytes) else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::InvalidSignature,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "invalid Ed25519 verifying key bytes".to_string(),
        };
    };
    let Some(sig_bytes) = parse_sig_64(&receipt.signature_hex) else {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::InvalidSignature,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "signature_hex must be 128 hex chars".to_string(),
        };
    };
    let sig = Signature::from_bytes(&sig_bytes);
    let pae = build_dsse_pae(&receipt.payload_type, &payload_bytes);
    if verifying_key.verify_strict(&pae, &sig).is_err() {
        return ReceiptVerificationResult {
            status: ReceiptVerificationStatus::InvalidSignature,
            valid: false,
            receipt_id: Some(payload.receipt_id),
            kid: receipt.kid.clone(),
            signer_trust_tier: Some(payload.signer_trust_tier),
            signer_seq: Some(payload.signer_seq),
            revoked_after_signing: false,
            detail: "strict Ed25519 signature verification failed".to_string(),
        };
    }

    // Verify optional expected worker identity binding strictly.
    if let Some(expected) = expected_worker {
        let actual = &payload.worker;
        if actual.tenant_id != expected.tenant_id
            || actual.project_id != expected.project_id
            || actual.workflow_id != expected.workflow_id
            || actual.task_id != expected.task_id
            || actual.attempt_epoch != expected.attempt_epoch
            || actual.worker_id != expected.worker_id
            || actual.worker_pool_id != expected.worker_pool_id
            || actual.worker_attestation_sha256 != expected.worker_attestation_sha256
            || actual.sandbox_enforcement_tier != expected.sandbox_enforcement_tier
        {
            return ReceiptVerificationResult {
                status: ReceiptVerificationStatus::WorkerIdentityMismatch,
                valid: false,
                receipt_id: Some(payload.receipt_id),
                kid: receipt.kid.clone(),
                signer_trust_tier: Some(payload.signer_trust_tier),
                signer_seq: Some(payload.signer_seq),
                revoked_after_signing: false,
                detail: "worker identity binding does not match expected principal/task/epoch"
                    .to_string(),
            };
        }
    }

    // Enforce key revocation policy.
    let mut revoked_after_signing = false;
    if key_rec.status == SigningKeyStatus::Revoked {
        let signed_after_revoke = key_rec
            .revoked_at
            .is_some_and(|rev_at| rev_at <= payload.signed_at);
        if signed_after_revoke || strict_reject_revoked || key_rec.revoked_at.is_none() {
            return ReceiptVerificationResult {
                status: ReceiptVerificationStatus::KeyRevoked {
                    revoked_at: key_rec.revoked_at,
                    reason: key_rec.revocation_reason.clone(),
                },
                valid: false,
                receipt_id: Some(payload.receipt_id),
                kid: receipt.kid.clone(),
                signer_trust_tier: Some(payload.signer_trust_tier),
                signer_seq: Some(payload.signer_seq),
                revoked_after_signing: !signed_after_revoke,
                detail: format!(
                    "signing key '{}' is revoked{}",
                    key_rec.kid,
                    if signed_after_revoke {
                        " (receipt signed at or after revocation)"
                    } else {
                        " (strict_reject_revoked enabled)"
                    }
                ),
            };
        }
        revoked_after_signing = true;
    }

    let status = match key_rec.status {
        SigningKeyStatus::Active => ReceiptVerificationStatus::Verified,
        SigningKeyStatus::VerifyOnly | SigningKeyStatus::Revoked => {
            ReceiptVerificationStatus::VerifiedHistoricalKey
        }
    };

    ReceiptVerificationResult {
        valid: status.is_valid(),
        status,
        receipt_id: Some(payload.receipt_id),
        kid: receipt.kid.clone(),
        signer_trust_tier: Some(payload.signer_trust_tier),
        signer_seq: Some(payload.signer_seq),
        revoked_after_signing,
        detail: if revoked_after_signing {
            "signature valid (signed before key revocation)".to_string()
        } else {
            "signature and canonical payload verified".to_string()
        },
    }
}

/// Decodes a [`SignedRunReceipt`]'s payload JSON without trusting it (caller must verify first).
pub fn decode_receipt_payload_unverified(
    receipt: &SignedRunReceipt,
) -> Result<RunReceiptPayload, CoreError> {
    let bytes = STANDARD
        .decode(receipt.payload_b64.as_bytes())
        .map_err(|e| CoreError::ReceiptVerificationFailed {
            reason: format!("invalid base64 payload: {e}"),
        })?;
    serde_json::from_slice(&bytes).map_err(|e| CoreError::ReceiptVerificationFailed {
        reason: format!("invalid receipt payload JSON: {e}"),
    })
}

/// Encodes lowercase hex bytes without pulling an external crate into `orbit-core`.
#[must_use]
pub fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
