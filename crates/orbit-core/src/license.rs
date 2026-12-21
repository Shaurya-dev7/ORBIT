//! Offline zero-phone-home Ed25519 license verification for `orbit-core`.
//!
//! Pure domain logic: zero I/O, zero network calls, zero system-clock calls.

use std::fmt;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::CoreError;

/// Prefix for all v1 ORBIT offline license keys.
pub const LICENSE_TOKEN_PREFIX: &str = "orb_lic_v1.";

/// Default Ed25519 verifying key (32-byte hex). Operators can override via `ORBIT_LICENSE_PUBLIC_KEY`.
/// Note: No private signing key is ever embedded in ORBIT binaries.
pub const DEFAULT_ORBIT_LICENSE_PUBLIC_KEY_HEX: &str =
    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

/// Commercial license tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseTier {
    Community,
    Startup,
    Enterprise,
}

impl LicenseTier {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Startup => "startup",
            Self::Enterprise => "enterprise",
        }
    }

    #[must_use]
    pub const fn rank(&self) -> u8 {
        match self {
            Self::Community => 0,
            Self::Startup => 1,
            Self::Enterprise => 2,
        }
    }

    #[must_use]
    pub const fn satisfies(&self, required: Self) -> bool {
        self.rank() >= required.rank()
    }
}

impl fmt::Display for LicenseTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Signed claims embedded inside an `orb_lic_v1.<payload>.<sig>` token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseClaims {
    pub license_id: String,
    pub tier: LicenseTier,
    pub subject: String,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// Verified runtime license state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseStatus {
    pub tier: LicenseTier,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

impl LicenseStatus {
    /// Returns the default zero-friction Community license status.
    #[must_use]
    pub fn community() -> Self {
        Self {
            tier: LicenseTier::Community,
            valid: true,
            license_id: None,
            subject: None,
            expires_at: None,
            max_tenants: None,
            max_concurrent_tasks: None,
            features: Vec::new(),
        }
    }
}

/// Parses a 64-character hex-encoded Ed25519 verifying key.
pub fn parse_verifying_key_hex(hex_str: &str) -> Result<[u8; 32], CoreError> {
    let trimmed = hex_str.trim();
    if trimmed.len() != 64 {
        return Err(CoreError::LicenseInvalid {
            reason: format!(
                "public key hex must be 64 characters (32 bytes), got {}",
                trimmed.len()
            ),
        });
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).map_err(|_| CoreError::LicenseInvalid {
            reason: "public key hex contains non-UTF8 bytes".to_string(),
        })?;
        out[idx] = u8::from_str_radix(pair, 16).map_err(|_| CoreError::LicenseInvalid {
            reason: "public key hex contains invalid hex digits".to_string(),
        })?;
    }
    VerifyingKey::from_bytes(&out).map_err(|e| CoreError::LicenseInvalid {
        reason: format!("invalid Ed25519 verifying key: {e}"),
    })?;
    Ok(out)
}

/// Verifies an offline `orb_lic_v1.<payload_b64>.<sig_b64>` license token against an Ed25519
/// verifying key and explicit `now` timestamp.
pub fn verify_license_key(
    token: &str,
    verifying_key_bytes: &[u8; 32],
    now: OffsetDateTime,
) -> Result<LicenseStatus, CoreError> {
    let trimmed = token.trim();
    let rest =
        trimmed
            .strip_prefix(LICENSE_TOKEN_PREFIX)
            .ok_or_else(|| CoreError::LicenseInvalid {
                reason: format!("license token must start with '{LICENSE_TOKEN_PREFIX}'"),
            })?;

    let (payload_b64, sig_b64) = rest
        .split_once('.')
        .ok_or_else(|| CoreError::LicenseInvalid {
            reason: "license token must contain '<payload>.<signature>'".to_string(),
        })?;
    if payload_b64.is_empty() || sig_b64.is_empty() || sig_b64.contains('.') {
        return Err(CoreError::LicenseInvalid {
            reason: "malformed license token segments".to_string(),
        });
    }

    let payload_bytes =
        URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|e| CoreError::LicenseInvalid {
                reason: format!("invalid base64url payload: {e}"),
            })?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid base64url signature: {e}"),
        })?;

    let signature = Signature::from_slice(&sig_bytes).map_err(|e| CoreError::LicenseInvalid {
        reason: format!("invalid Ed25519 signature length or encoding: {e}"),
    })?;
    let verifying_key =
        VerifyingKey::from_bytes(verifying_key_bytes).map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid Ed25519 verifying key: {e}"),
        })?;

    verifying_key
        .verify(&payload_bytes, &signature)
        .map_err(|_| CoreError::LicenseInvalid {
            reason: "Ed25519 signature verification failed".to_string(),
        })?;

    let claims: LicenseClaims =
        serde_json::from_slice(&payload_bytes).map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid license claims JSON: {e}"),
        })?;

    if claims.license_id.trim().is_empty() || claims.subject.trim().is_empty() {
        return Err(CoreError::LicenseInvalid {
            reason: "license_id and subject must be non-empty".to_string(),
        });
    }

    if let Some(expires_at) = claims.expires_at {
        if now >= expires_at {
            return Err(CoreError::LicenseExpired {
                license_id: claims.license_id,
                expired_at: expires_at.to_string(),
            });
        }
    }

    Ok(LicenseStatus {
        tier: claims.tier,
        valid: true,
        license_id: Some(claims.license_id),
        subject: Some(claims.subject),
        expires_at: claims.expires_at,
        max_tenants: claims.max_tenants,
        max_concurrent_tasks: claims.max_concurrent_tasks,
        features: claims.features,
    })
}

/// Signs `LicenseClaims` with a 32-byte Ed25519 seed (for deterministic tests and keygen tools).
/// Returns `(token, verifying_key_bytes)`.
pub fn sign_license_claims_with_seed(
    claims: &LicenseClaims,
    secret_seed: &[u8; 32],
) -> Result<(String, [u8; 32]), CoreError> {
    let payload_bytes = serde_json::to_vec(claims).map_err(|e| CoreError::LicenseInvalid {
        reason: format!("failed to serialize license claims: {e}"),
    })?;
    let signing_key = SigningKey::from_bytes(secret_seed);
    let signature = signing_key.sign(&payload_bytes);
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_bytes);
    let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
    let token = format!("{LICENSE_TOKEN_PREFIX}{payload_b64}.{sig_b64}");
    Ok((token, signing_key.verifying_key().to_bytes()))
}

/// Enforces that `status` is valid and meets `required` tier for `feature`.
pub fn require_license_tier(
    status: &LicenseStatus,
    required: LicenseTier,
    feature: &str,
) -> Result<(), CoreError> {
    if !status.valid || !status.tier.satisfies(required) {
        return Err(CoreError::LicenseTierRequired {
            required: required.as_str().to_string(),
            current: status.tier.as_str().to_string(),
            feature: feature.to_string(),
        });
    }
    Ok(())
}
