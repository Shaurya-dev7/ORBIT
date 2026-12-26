//! Offline zero-phone-home Ed25519 license verification for `orbit-core`.
//!
//! Pure domain logic: zero I/O, zero network calls, zero system-clock calls.

use std::fmt;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

use crate::error::CoreError;

/// Prefix for all v1 ORBIT offline license keys.
pub const LICENSE_TOKEN_PREFIX: &str = "orb_lic_v1.";

/// Domain separation prefix prepended to base64url payload bytes before signing/verifying.
pub const LICENSE_SIGNING_DOMAIN: &[u8] = b"orbit-license-v1\0";

/// Default Ed25519 verifying key (32-byte hex). Operators can override via `ORBIT_LICENSE_PUBLIC_KEY`
/// in non-commercial builds, or bake a production key at compile time via `ORBIT_BUILD_LICENSE_PUBKEY_HEX`.
/// Note: No private signing key is ever embedded in ORBIT binaries.
pub const DEFAULT_ORBIT_LICENSE_PUBLIC_KEY_HEX: &str =
    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

/// Default key identifier used when `kid` is omitted from legacy claims.
pub const DEFAULT_LICENSE_KID: &str = "k1";

/// Default maximum allowed clock skew (5 minutes) before triggering rollback rejection.
pub const DEFAULT_MAX_CLOCK_SKEW_SECS: i64 = 300;

/// Compiled-in revoked `license_id` blocklist.
pub const REVOKED_LICENSE_IDS: &[&str] = &[];

/// Entry in the compiled-in production verifying key ring for zero-downtime key rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyingKeyEntry {
    pub kid: &'static str,
    pub public_key: [u8; 32],
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const fn parse_hex_32_const(s: &str) -> Option<[u8; 32]> {
    let bytes = s.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        let Some(hi) = hex_nibble(bytes[i * 2]) else {
            return None;
        };
        let Some(lo) = hex_nibble(bytes[i * 2 + 1]) else {
            return None;
        };
        out[i] = (hi << 4) | lo;
        i += 1;
    }
    Some(out)
}

const fn resolve_k1_public_key() -> [u8; 32] {
    if let Some(hex_str) = option_env!("ORBIT_BUILD_LICENSE_PUBKEY_HEX") {
        if let Some(parsed) = parse_hex_32_const(hex_str) {
            return parsed;
        }
    }
    match parse_hex_32_const(DEFAULT_ORBIT_LICENSE_PUBLIC_KEY_HEX) {
        Some(pk) => pk,
        None => [0u8; 32],
    }
}

/// Compiled-in production Ed25519 verifying key ring.
/// `k1` is populated from `ORBIT_BUILD_LICENSE_PUBKEY_HEX` at compile time when set.
pub const VERIFYING_KEY_RING: &[VerifyingKeyEntry] = &[VerifyingKeyEntry {
    kid: DEFAULT_LICENSE_KID,
    public_key: resolve_k1_public_key(),
}];

fn default_kid() -> String {
    DEFAULT_LICENSE_KID.to_string()
}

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
    #[serde(default = "default_kid")]
    pub kid: String,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub not_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub grace_hours: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_orbit_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_binding: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub in_grace_period: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
            kid: None,
            expires_at: None,
            in_grace_period: false,
            detail: None,
            max_tenants: None,
            max_concurrent_tasks: None,
            features: Vec::new(),
        }
    }
}

/// Pure policy evaluation context (caller injects explicit `now` and DB `clock_watermark`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseEvalContext {
    pub now: OffsetDateTime,
    pub clock_watermark: Option<OffsetDateTime>,
    pub orbit_version: String,
    pub deployment_id: Option<String>,
    pub max_clock_skew_secs: i64,
}

impl LicenseEvalContext {
    #[must_use]
    pub fn new(now: OffsetDateTime, orbit_version: impl Into<String>) -> Self {
        Self {
            now,
            clock_watermark: None,
            orbit_version: orbit_version.into(),
            deployment_id: None,
            max_clock_skew_secs: DEFAULT_MAX_CLOCK_SKEW_SECS,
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

/// Parses a 64-character hex-encoded Ed25519 secret seed.
pub fn parse_seed_hex(hex_str: &str) -> Result<[u8; 32], CoreError> {
    let trimmed = hex_str.trim();
    if trimmed.len() != 64 {
        return Err(CoreError::LicenseInvalid {
            reason: format!(
                "secret seed hex must be 64 characters (32 bytes), got {}",
                trimmed.len()
            ),
        });
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).map_err(|_| CoreError::LicenseInvalid {
            reason: "secret seed hex contains non-UTF8 bytes".to_string(),
        })?;
        out[idx] = u8::from_str_radix(pair, 16).map_err(|_| CoreError::LicenseInvalid {
            reason: "secret seed hex contains invalid hex digits".to_string(),
        })?;
    }
    Ok(out)
}

fn parse_semver_triplet(ver: &str) -> Option<(u64, u64, u64)> {
    let core = ver.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn build_signing_input(payload_b64: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(LICENSE_SIGNING_DOMAIN.len() + payload_b64.len());
    msg.extend_from_slice(LICENSE_SIGNING_DOMAIN);
    msg.extend_from_slice(payload_b64.as_bytes());
    msg
}

/// Decodes and validates token syntax without verifying signature (for support inspection).
pub fn decode_license_claims_unverified(token: &str) -> Result<LicenseClaims, CoreError> {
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

    let claims: LicenseClaims =
        serde_json::from_slice(&payload_bytes).map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid license claims JSON: {e}"),
        })?;
    Ok(claims)
}

/// Evaluates license policy checks in strict order:
/// 1. Revocation blocklist
/// 2. Clock rollback (`clock_watermark`, `issued_at`, `not_before`)
/// 3. Deployment binding
/// 4. Max ORBIT version ceiling
/// 5. Expiration & grace period
pub fn evaluate_license_policy(
    claims: &LicenseClaims,
    ctx: &LicenseEvalContext,
) -> Result<LicenseStatus, CoreError> {
    evaluate_license_policy_with_revoked(claims, ctx, REVOKED_LICENSE_IDS)
}

/// Same as [`evaluate_license_policy`], accepting an explicit revoked ID slice (useful for tests).
pub fn evaluate_license_policy_with_revoked(
    claims: &LicenseClaims,
    ctx: &LicenseEvalContext,
    revoked_ids: &[&str],
) -> Result<LicenseStatus, CoreError> {
    if claims.license_id.trim().is_empty() || claims.subject.trim().is_empty() {
        return Err(CoreError::LicenseInvalid {
            reason: "license_id and subject must be non-empty".to_string(),
        });
    }

    // 1. Revocation check
    if revoked_ids.contains(&claims.license_id.as_str()) {
        return Err(CoreError::LicenseRevoked {
            license_id: claims.license_id.clone(),
        });
    }

    // 2. Clock rollback / premature clock check
    let skew = Duration::seconds(ctx.max_clock_skew_secs.max(0));
    let now_plus_skew = ctx.now + skew;
    if let Some(watermark) = ctx.clock_watermark {
        if now_plus_skew < watermark {
            return Err(CoreError::LicenseClockRollback {
                license_id: claims.license_id.clone(),
                detail: format!(
                    "current time {} is behind durable watermark {}",
                    ctx.now, watermark
                ),
            });
        }
    }
    if now_plus_skew < claims.issued_at {
        return Err(CoreError::LicenseClockRollback {
            license_id: claims.license_id.clone(),
            detail: format!(
                "current time {} is before license issued_at {}",
                ctx.now, claims.issued_at
            ),
        });
    }
    if let Some(not_before) = claims.not_before {
        if now_plus_skew < not_before {
            return Err(CoreError::LicenseClockRollback {
                license_id: claims.license_id.clone(),
                detail: format!(
                    "current time {} is before license not_before {}",
                    ctx.now, not_before
                ),
            });
        }
    }

    // 3. Deployment binding check
    if let Some(ref expected) = claims.deployment_binding {
        let actual = ctx.deployment_id.as_deref().unwrap_or("");
        if actual != expected {
            return Err(CoreError::LicenseBindingMismatch {
                license_id: claims.license_id.clone(),
                expected: expected.clone(),
                actual: actual.to_string(),
            });
        }
    }

    // 4. Max ORBIT version check
    if let Some(ref max_ver) = claims.max_orbit_version {
        let Some(max_parsed) = parse_semver_triplet(max_ver) else {
            return Err(CoreError::LicenseInvalid {
                reason: format!("invalid max_orbit_version semver '{max_ver}'"),
            });
        };
        let Some(cur_parsed) = parse_semver_triplet(&ctx.orbit_version) else {
            return Err(CoreError::LicenseInvalid {
                reason: format!(
                    "invalid runtime orbit_version semver '{}'",
                    ctx.orbit_version
                ),
            });
        };
        if cur_parsed > max_parsed {
            return Err(CoreError::LicenseVersionExceeded {
                license_id: claims.license_id.clone(),
                max_version: max_ver.clone(),
                current_version: ctx.orbit_version.clone(),
            });
        }
    }

    // 5. Expiry + grace period check
    let (in_grace_period, detail) = if let Some(expires_at) = claims.expires_at {
        if ctx.now < expires_at {
            (false, None)
        } else {
            let grace_deadline = expires_at
                .checked_add(Duration::hours(i64::from(claims.grace_hours)))
                .ok_or_else(|| CoreError::LicenseInvalid {
                    reason: "license expires_at + grace_hours overflows timestamp range"
                        .to_string(),
                })?;
            if claims.grace_hours > 0 && ctx.now < grace_deadline {
                (true, Some("LICENSE_GRACE_PERIOD".to_string()))
            } else {
                return Err(CoreError::LicenseExpired {
                    license_id: claims.license_id.clone(),
                    expired_at: expires_at.to_string(),
                });
            }
        }
    } else {
        (false, None)
    };

    Ok(LicenseStatus {
        tier: claims.tier,
        valid: true,
        license_id: Some(claims.license_id.clone()),
        subject: Some(claims.subject.clone()),
        kid: Some(claims.kid.clone()),
        expires_at: claims.expires_at,
        in_grace_period,
        detail,
        max_tenants: claims.max_tenants,
        max_concurrent_tasks: claims.max_concurrent_tasks,
        features: claims.features.clone(),
    })
}

/// Verifies an offline `orb_lic_v1.<payload_b64>.<sig_b64>` license token against a multi-key
/// `keyring` (`(kid, public_key_bytes)`) using domain-separated `verify_strict` and full policy evaluation.
pub fn verify_license_against_keyring(
    token: &str,
    keyring: &[(&str, [u8; 32])],
    ctx: &LicenseEvalContext,
) -> Result<LicenseStatus, CoreError> {
    verify_license_against_keyring_with_revoked(token, keyring, ctx, REVOKED_LICENSE_IDS)
}

/// Same as [`verify_license_against_keyring`] with an explicit revoked ID slice for testing.
pub fn verify_license_against_keyring_with_revoked(
    token: &str,
    keyring: &[(&str, [u8; 32])],
    ctx: &LicenseEvalContext,
    revoked_ids: &[&str],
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

    let claims: LicenseClaims =
        serde_json::from_slice(&payload_bytes).map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid license claims JSON: {e}"),
        })?;

    let (_, verifying_key_bytes) = keyring
        .iter()
        .find(|(kid, _)| *kid == claims.kid)
        .ok_or_else(|| CoreError::LicenseInvalid {
            reason: format!("unknown license key id '{}'", claims.kid),
        })?;

    let signature = Signature::from_slice(&sig_bytes).map_err(|e| CoreError::LicenseInvalid {
        reason: format!("invalid Ed25519 signature length or encoding: {e}"),
    })?;
    let verifying_key =
        VerifyingKey::from_bytes(verifying_key_bytes).map_err(|e| CoreError::LicenseInvalid {
            reason: format!("invalid Ed25519 verifying key: {e}"),
        })?;

    let signing_input = build_signing_input(payload_b64);
    verifying_key
        .verify_strict(&signing_input, &signature)
        .map_err(|_| CoreError::LicenseInvalid {
            reason: "Ed25519 strict signature verification failed".to_string(),
        })?;

    evaluate_license_policy_with_revoked(&claims, ctx, revoked_ids)
}

/// Verifies an offline `orb_lic_v1.<payload_b64>.<sig_b64>` license token against a single
/// Ed25519 verifying key and explicit [`LicenseEvalContext`].
pub fn verify_license_with_context(
    token: &str,
    verifying_key_bytes: &[u8; 32],
    ctx: &LicenseEvalContext,
) -> Result<LicenseStatus, CoreError> {
    let claims = decode_license_claims_unverified(token)?;
    let single_ring = [(claims.kid.as_str(), *verifying_key_bytes)];
    verify_license_against_keyring(token, &single_ring, ctx)
}

/// Verifies an offline `orb_lic_v1.<payload_b64>.<sig_b64>` license token against a single
/// Ed25519 verifying key and explicit `now` timestamp.
pub fn verify_license_key(
    token: &str,
    verifying_key_bytes: &[u8; 32],
    now: OffsetDateTime,
) -> Result<LicenseStatus, CoreError> {
    let ctx = LicenseEvalContext::new(now, env!("CARGO_PKG_VERSION"));
    verify_license_with_context(token, verifying_key_bytes, &ctx)
}

/// Signs `LicenseClaims` with a 32-byte Ed25519 seed using domain separation (`orbit-license-v1\0`).
/// Returns `(token, verifying_key_bytes)`.
pub fn sign_license_claims_with_seed(
    claims: &LicenseClaims,
    secret_seed: &[u8; 32],
) -> Result<(String, [u8; 32]), CoreError> {
    let payload_bytes = serde_json::to_vec(claims).map_err(|e| CoreError::LicenseInvalid {
        reason: format!("failed to serialize license claims: {e}"),
    })?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_bytes);
    let signing_input = build_signing_input(&payload_b64);
    let signing_key = SigningKey::from_bytes(secret_seed);
    let signature = signing_key.sign(&signing_input);
    let verifying_key_bytes = signing_key.verifying_key().to_bytes();
    let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
    let token = format!("{LICENSE_TOKEN_PREFIX}{payload_b64}.{sig_b64}");
    Ok((token, verifying_key_bytes))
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
