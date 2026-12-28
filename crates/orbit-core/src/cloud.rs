//! Hosted multi-tenant cloud domain types & envelope encryption (`orbit-core`).
//!
//! Pure domain logic: zero I/O, zero network calls, zero system-clock calls.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

use crate::auth::{Role, TenantId};
use crate::context_builder::sha256_hex;
use crate::error::CoreError;

/// Default low-balance warning threshold ($5.00 in nano-USD).
pub const DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD: i64 = 5_000_000_000;

/// Strict $0.00 hard stop by default (enterprise contracts may override per-account).
pub const DEFAULT_CREDIT_GRACE_HOURS: u32 = 0;

/// Default capped in-flight completion buffer ($0.10 in nano-USD) so active steps finish cleanly.
pub const DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD: i64 = 100_000_000;

fn default_inflight_overdraft() -> i64 {
    DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD
}

/// Builds the domain-separated AAD binding ciphertext strictly to `(tenant_id, provider)`.
fn byok_aad(tenant_id: &TenantId, provider: &str) -> Vec<u8> {
    format!("orbit:byok:v1:{tenant_id}:{provider}").into_bytes()
}

/// Builds the domain-separated v2 AAD binding ciphertext to `(tenant_id, key_id, provider)`.
fn byok_aad_v2(tenant_id: &TenantId, key_id: &str, provider: &str) -> Vec<u8> {
    format!("orbit:byok:v2:{tenant_id}:{key_id}:{provider}").into_bytes()
}

/// Parses a 64-character hex-encoded 32-byte AES-256-GCM master key.
pub fn parse_vault_master_key_hex(hex_str: &str) -> Result<[u8; 32], CoreError> {
    let trimmed = hex_str.trim();
    if trimmed.len() != 64 {
        return Err(CoreError::InvalidInput {
            reason: format!(
                "ORBIT_VAULT_MASTER_KEY must be 64 hex characters (32 bytes), got {}",
                trimmed.len()
            ),
        });
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).map_err(|_| CoreError::InvalidInput {
            reason: "ORBIT_VAULT_MASTER_KEY contains non-UTF8 bytes".to_string(),
        })?;
        out[idx] = u8::from_str_radix(pair, 16).map_err(|_| CoreError::InvalidInput {
            reason: "ORBIT_VAULT_MASTER_KEY contains invalid hex digits".to_string(),
        })?;
    }
    Ok(out)
}

/// Encrypts a tenant provider API key using AES-256-GCM with `tenant_id` + `provider` AAD binding.
pub fn encrypt_tenant_secret(
    master_key: &[u8; 32],
    nonce: &[u8; 12],
    tenant_id: &TenantId,
    provider: &str,
    plaintext: &str,
) -> Result<Vec<u8>, CoreError> {
    if provider.trim().is_empty() || plaintext.trim().is_empty() {
        return Err(CoreError::InvalidInput {
            reason: "provider and api_key must be non-empty".to_string(),
        });
    }
    let cipher = Aes256Gcm::new(master_key.into());
    let nonce_ref = Nonce::from(*nonce);
    let aad = byok_aad(tenant_id, provider);
    cipher
        .encrypt(
            &nonce_ref,
            Payload {
                msg: plaintext.as_bytes(),
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::InvalidInput {
            reason: "AES-256-GCM encryption failed".to_string(),
        })
}

/// Decrypts a tenant provider API key using AES-256-GCM, verifying `tenant_id` + `provider` AAD.
pub fn decrypt_tenant_secret(
    master_key: &[u8; 32],
    nonce: &[u8; 12],
    tenant_id: &TenantId,
    provider: &str,
    ciphertext: &[u8],
) -> Result<String, CoreError> {
    let cipher = Aes256Gcm::new(master_key.into());
    let nonce_ref = Nonce::from(*nonce);
    let aad = byok_aad(tenant_id, provider);
    let pt = cipher
        .decrypt(
            &nonce_ref,
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::InvalidInput {
            reason: "AES-256-GCM authentication/decryption failed".to_string(),
        })?;
    String::from_utf8(pt).map_err(|_| CoreError::InvalidInput {
        reason: "decrypted tenant secret is not valid UTF-8".to_string(),
    })
}

/// Encrypts a named tenant provider API key using AES-256-GCM with `(tenant_id, key_id, provider)` AAD binding.
pub fn encrypt_tenant_secret_v2(
    master_key: &[u8; 32],
    nonce: &[u8; 12],
    tenant_id: &TenantId,
    key_id: &str,
    provider: &str,
    plaintext: &str,
) -> Result<Vec<u8>, CoreError> {
    if key_id.trim().is_empty() || provider.trim().is_empty() || plaintext.trim().is_empty() {
        return Err(CoreError::InvalidInput {
            reason: "key_id, provider, and api_key must be non-empty".to_string(),
        });
    }
    let cipher = Aes256Gcm::new(master_key.into());
    let nonce_ref = Nonce::from(*nonce);
    let aad = byok_aad_v2(tenant_id, key_id, provider);
    cipher
        .encrypt(
            &nonce_ref,
            Payload {
                msg: plaintext.as_bytes(),
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::InvalidInput {
            reason: "AES-256-GCM v2 encryption failed".to_string(),
        })
}

/// Decrypts a named tenant provider API key using AES-256-GCM, verifying `(tenant_id, key_id, provider)` AAD.
pub fn decrypt_tenant_secret_v2(
    master_key: &[u8; 32],
    nonce: &[u8; 12],
    tenant_id: &TenantId,
    key_id: &str,
    provider: &str,
    ciphertext: &[u8],
) -> Result<String, CoreError> {
    let cipher = Aes256Gcm::new(master_key.into());
    let nonce_ref = Nonce::from(*nonce);
    let aad = byok_aad_v2(tenant_id, key_id, provider);
    let pt = cipher
        .decrypt(
            &nonce_ref,
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::InvalidInput {
            reason: "AES-256-GCM v2 authentication/decryption failed".to_string(),
        })?;
    String::from_utf8(pt).map_err(|_| CoreError::InvalidInput {
        reason: "decrypted tenant secret is not valid UTF-8".to_string(),
    })
}

/// Returns a safe non-secret display hint (e.g. `"sk-...9a2f"` or `"****"` if `< 8` chars).
#[must_use]
pub fn mask_secret_hint(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 8 {
        return "****".to_string();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}...{suffix}")
}

/// Prepaid credit ledger entry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreditLedgerKind {
    StarterGrant,
    TopUp,
    UsageDebit,
    Refund,
    Adjustment,
}

impl CreditLedgerKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::StarterGrant => "starter_grant",
            Self::TopUp => "top_up",
            Self::UsageDebit => "usage_debit",
            Self::Refund => "refund",
            Self::Adjustment => "adjustment",
        }
    }
}

/// Metered platform operations priced in integer `NanoUsd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeteredOperation {
    GatewayCall,
    DurableStep,
    SecurityCheck,
    SandboxExec,
    SandboxCpuSecond { vcpu_seconds: u64 },
    StorageGbDay { milli_gb_days: u64 },
}

/// Integer `NanoUsd` pricing schedule for metered cloud operations (zero floats).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditPricingSchedule {
    pub gateway_call_nano_usd: i64,
    pub durable_step_nano_usd: i64,
    pub security_check_nano_usd: i64,
    pub sandbox_exec_nano_usd: i64,
    pub sandbox_vcpu_sec_nano_usd: i64,
    pub storage_gb_day_nano_usd: i64,
}

impl Default for CreditPricingSchedule {
    fn default() -> Self {
        Self {
            gateway_call_nano_usd: 500_000,
            durable_step_nano_usd: 1_500_000,
            security_check_nano_usd: 2_500_000,
            sandbox_exec_nano_usd: 1_000_000,
            sandbox_vcpu_sec_nano_usd: 50_000,
            storage_gb_day_nano_usd: 5_000_000,
        }
    }
}

impl CreditPricingSchedule {
    #[must_use]
    pub const fn cost_for(&self, op: MeteredOperation) -> i64 {
        match op {
            MeteredOperation::GatewayCall => self.gateway_call_nano_usd,
            MeteredOperation::DurableStep => self.durable_step_nano_usd,
            MeteredOperation::SecurityCheck => self.security_check_nano_usd,
            MeteredOperation::SandboxExec => self.sandbox_exec_nano_usd,
            MeteredOperation::SandboxCpuSecond { vcpu_seconds } => {
                let raw =
                    (self.sandbox_vcpu_sec_nano_usd as i128).saturating_mul(vcpu_seconds as i128);
                if raw > i64::MAX as i128 {
                    i64::MAX
                } else {
                    raw as i64
                }
            }
            MeteredOperation::StorageGbDay { milli_gb_days } => {
                let raw = ((self.storage_gb_day_nano_usd as i128)
                    .saturating_mul(milli_gb_days as i128))
                    / 1000;
                if raw > i64::MAX as i128 {
                    i64::MAX
                } else {
                    raw as i64
                }
            }
        }
    }
}

/// Prepaid credit account state for a tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantCreditAccount {
    pub tenant_id: TenantId,
    pub balance_nano_usd: i64,
    pub lifetime_credited_nano_usd: i64,
    pub lifetime_debited_nano_usd: i64,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub soft_grace_started_at: Option<OffsetDateTime>,
    pub grace_hours: u32,
    pub low_balance_threshold_nano_usd: i64,
    #[serde(default = "default_inflight_overdraft")]
    pub max_inflight_overdraft_nano_usd: i64,
    pub enforced: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Outcome of evaluating credit access for a metered operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CreditAccessOutcome {
    Allowed {
        low_balance_warning: bool,
    },
    AllowedInGrace {
        #[serde(with = "time::serde::rfc3339")]
        grace_ends_at: OffsetDateTime,
        started_now: bool,
    },
}

/// Evaluates whether a tenant credit account may execute a brand-new metered operation at `now`.
pub fn evaluate_credit_access(
    account: &TenantCreditAccount,
    required_nano_usd: i64,
    now: OffsetDateTime,
) -> Result<CreditAccessOutcome, CoreError> {
    evaluate_credit_access_with_mode(account, required_nano_usd, false, now)
}

/// Evaluates whether a tenant credit account may execute a metered operation at `now`.
/// When `is_inflight` is `true`, allows completion up to `-max_inflight_overdraft_nano_usd` ($0.10 default).
pub fn evaluate_credit_access_with_mode(
    account: &TenantCreditAccount,
    required_nano_usd: i64,
    is_inflight: bool,
    now: OffsetDateTime,
) -> Result<CreditAccessOutcome, CoreError> {
    if !account.enforced {
        return Ok(CreditAccessOutcome::Allowed {
            low_balance_warning: false,
        });
    }

    if account.balance_nano_usd >= required_nano_usd && account.balance_nano_usd > 0 {
        let post_balance = account.balance_nano_usd.saturating_sub(required_nano_usd);
        return Ok(CreditAccessOutcome::Allowed {
            low_balance_warning: post_balance < account.low_balance_threshold_nano_usd,
        });
    }

    if is_inflight {
        let post_balance = account.balance_nano_usd.saturating_sub(required_nano_usd);
        if post_balance >= -account.max_inflight_overdraft_nano_usd {
            return Ok(CreditAccessOutcome::Allowed {
                low_balance_warning: true,
            });
        }
    }

    if account.grace_hours > 0 {
        let (grace_start, started_now) = match account.soft_grace_started_at {
            Some(ts) => (ts, false),
            None => (now, true),
        };
        let grace_ends_at = grace_start + Duration::hours(i64::from(account.grace_hours));
        if now < grace_ends_at {
            return Ok(CreditAccessOutcome::AllowedInGrace {
                grace_ends_at,
                started_now,
            });
        }
    }

    Err(CoreError::TenantCreditsExhausted {
        tenant_id: account.tenant_id.to_string(),
        balance_nano_usd: account.balance_nano_usd,
    })
}

/// Per-tenant dynamic guardrail profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantGuardrailPolicy {
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_spend_cap_nano_usd: Option<u64>,
    #[serde(default)]
    pub enforce_loop_healing: bool,
    #[serde(default)]
    pub enforce_disclosed_tool_surface: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl TenantGuardrailPolicy {
    #[must_use]
    pub fn default_for(tenant_id: TenantId, now: OffsetDateTime) -> Self {
        Self {
            tenant_id,
            pii_mode: None,
            pii_preset: None,
            daily_spend_cap_nano_usd: None,
            enforce_loop_healing: false,
            enforce_disclosed_tool_surface: false,
            updated_at: now,
        }
    }
}

/// Account classification for progressive onboarding (shares the same `tenant_id` on upgrade).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    Individual,
    Organization,
}

impl AccountType {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Individual => "individual",
            Self::Organization => "organization",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "individual" => Ok(Self::Individual),
            "organization" => Ok(Self::Organization),
            other => Err(CoreError::InvalidInput {
                reason: format!("invalid account_type '{other}'"),
            }),
        }
    }
}

/// Standard DPDP Rule 3 itemised notice purposes.
pub const DEFAULT_DPDP_NOTICE_PURPOSES: [&str; 3] = [
    "account_authentication",
    "agent_execution_telemetry",
    "billing_and_security_audit",
];

/// Versioned DPDP Rule 3 itemised consent metadata timestamped server-side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpdpConsentRecord {
    pub consent_version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notice_purposes: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub consented_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ip: Option<String>,
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub withdrawn_at: Option<OffsetDateTime>,
}

/// Optional invoicing and GST billing metadata (zero sensitive personal IDs).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantBillingProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_entity_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gstin: Option<String>,
}

/// Validates and normalizes an Indian 15-character GSTIN (`^[0-9]{2}[A-Z]{5}[0-9]{4}[A-Z][1-9A-Z]Z[0-9A-Z]$`).
pub fn validate_and_normalize_gstin(raw: &str) -> Result<String, CoreError> {
    let norm = raw.trim().to_ascii_uppercase();
    let b = norm.as_bytes();
    if b.len() != 15 {
        return Err(CoreError::InvalidInput {
            reason: "INVALID_GSTIN".to_string(),
        });
    }
    let is_digit = |c: u8| c.is_ascii_digit();
    let is_upper = |c: u8| c.is_ascii_uppercase();
    let is_alnum_nz = |c: u8| matches!(c, b'1'..=b'9' | b'A'..=b'Z');
    let is_alnum = |c: u8| c.is_ascii_digit() || c.is_ascii_uppercase();

    let state_num: u8 = std::str::from_utf8(&b[0..2])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // Active Indian GST state codes: 01..=24, 26..=27, 29..=38, 97, 99
    // (explicitly rejects "00", discontinued "25", and discontinued "28").
    let valid_state = matches!(state_num, 1..=24 | 26..=27 | 29..=38 | 97 | 99);

    let valid_pattern = valid_state
        && is_digit(b[0])
        && is_digit(b[1])
        && b[2..7].iter().copied().all(is_upper)
        && b[7..11].iter().copied().all(is_digit)
        && is_upper(b[11])
        && is_alnum_nz(b[12])
        && b[13] == b'Z'
        && is_alnum(b[14]);

    if !valid_pattern {
        return Err(CoreError::InvalidInput {
            reason: "INVALID_GSTIN".to_string(),
        });
    }
    Ok(norm)
}

fn default_true() -> bool {
    true
}

/// Notification preferences stored inside `TenantProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantNotificationPreferences {
    #[serde(default = "default_true")]
    pub low_balance_alerts: bool,
    #[serde(default = "default_true")]
    pub billing_receipts: bool,
    #[serde(default = "default_true")]
    pub security_key_alerts: bool,
    #[serde(default)]
    pub weekly_usage_digest: bool,
}

impl Default for TenantNotificationPreferences {
    fn default() -> Self {
        Self {
            low_balance_alerts: true,
            billing_receipts: true,
            security_key_alerts: true,
            weekly_usage_digest: false,
        }
    }
}

/// Validates an avatar URL or raster data URI (`https://` <= 512 chars or PNG/JPEG/WebP base64 <= 180,000 bytes).
pub fn validate_avatar_url(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(CoreError::InvalidInput {
            reason: "INVALID_AVATAR_URL: avatar_url cannot be empty or contain whitespace"
                .to_string(),
        });
    }
    if trimmed.starts_with("https://") {
        if trimmed.len() > 512 {
            return Err(CoreError::InvalidInput {
                reason: "INVALID_AVATAR_URL: https avatar_url exceeds 512 characters".to_string(),
            });
        }
        return Ok(trimmed.to_string());
    }
    let prefix_len = if trimmed.starts_with("data:image/png;base64,") {
        ("png", "data:image/png;base64,".len())
    } else if trimmed.starts_with("data:image/jpeg;base64,") {
        ("jpeg", "data:image/jpeg;base64,".len())
    } else if trimmed.starts_with("data:image/webp;base64,") {
        ("webp", "data:image/webp;base64,".len())
    } else {
        return Err(CoreError::InvalidInput {
            reason:
                "INVALID_AVATAR_URL: only https:// URLs or png/jpeg/webp base64 data URIs are allowed"
                    .to_string(),
        });
    };

    if trimmed.len() > 180_000 {
        return Err(CoreError::InvalidInput {
            reason: "INVALID_AVATAR_URL: avatar data URI exceeds 180000 bytes".to_string(),
        });
    }

    let b64_payload = &trimmed[prefix_len.1..];
    // Decode at least the first 16 bytes (24 base64 chars, aligned to 4) to verify genuine binary magic bytes.
    let sample_len = b64_payload.len().min(24);
    let aligned_len = sample_len - (sample_len % 4);
    if aligned_len < 4 {
        return Err(CoreError::InvalidInput {
            reason: "INVALID_AVATAR_CONTENT: empty or truncated image payload".to_string(),
        });
    }
    let decoded = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        &b64_payload[..aligned_len],
    )
    .map_err(|_| CoreError::InvalidInput {
        reason: "INVALID_AVATAR_CONTENT: malformed base64 avatar payload".to_string(),
    })?;

    let valid_magic = match prefix_len.0 {
        "png" => decoded.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        "jpeg" => decoded.starts_with(&[0xFF, 0xD8, 0xFF]),
        "webp" => decoded.len() >= 12 && &decoded[0..4] == b"RIFF" && &decoded[8..12] == b"WEBP",
        _ => false,
    };

    if !valid_magic {
        return Err(CoreError::InvalidInput {
            reason:
                "INVALID_AVATAR_CONTENT: image binary signature does not match declared MIME type"
                    .to_string(),
        });
    }

    Ok(trimmed.to_string())
}

/// Progressive workspace onboarding, DPDP consent, and GST billing profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProfile {
    pub tenant_id: TenantId,
    pub account_type: AccountType,
    pub workspace_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub notification_preferences: TenantNotificationPreferences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compliance_preset: Option<String>,
    pub onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<DpdpConsentRecord>,
    #[serde(default)]
    pub billing: TenantBillingProfile,
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub deletion_requested_at: Option<OffsetDateTime>,
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_purge_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl TenantProfile {
    /// Validates workspace bounds, organization requirements, DPDP consent, and billing/GSTIN fields.
    pub fn validate(&self) -> Result<(), CoreError> {
        let ws = self.workspace_name.trim();
        if ws.chars().count() < 2 || ws.chars().count() > 120 {
            return Err(CoreError::InvalidInput {
                reason: "workspace_name must be 2..=120 characters".to_string(),
            });
        }
        if let Some(dn) = &self.display_name {
            let t = dn.trim();
            if t.chars().count() < 2
                || t.chars().count() > 120
                || t.chars().any(char::is_control)
                || t.contains('<')
                || t.contains('>')
            {
                return Err(CoreError::InvalidInput {
                    reason: "display_name must be 2..=120 safe characters without '<', '>', or control chars".to_string(),
                });
            }
        }
        if let Some(av) = &self.avatar_url {
            validate_avatar_url(av)?;
        }
        if let Some(slug) = &self.workspace_slug {
            let s = slug.trim();
            if s.len() < 2
                || s.len() > 64
                || s.starts_with('-')
                || s.ends_with('-')
                || !s
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
            {
                return Err(CoreError::InvalidInput {
                    reason: "workspace_slug must be 2..=64 lowercase [a-z0-9-] chars without leading/trailing '-'".to_string(),
                });
            }
        }
        if self.account_type == AccountType::Organization {
            let org = self
                .organization_name
                .as_deref()
                .map(str::trim)
                .unwrap_or("");
            if org.chars().count() < 2 || org.chars().count() > 120 {
                return Err(CoreError::InvalidInput {
                    reason:
                        "organization_name (2..=120 chars) is required for organization accounts"
                            .to_string(),
                });
            }
        } else if let Some(org) = &self.organization_name {
            if org.trim().chars().count() > 120 {
                return Err(CoreError::InvalidInput {
                    reason: "organization_name exceeds 120 characters".to_string(),
                });
            }
        }
        if let Some(role) = &self.role_title {
            if role.trim().chars().count() > 64 {
                return Err(CoreError::InvalidInput {
                    reason: "role_title exceeds 64 characters".to_string(),
                });
            }
        }
        if let Some(ts) = &self.team_size {
            if !matches!(ts.as_str(), "solo" | "2-10" | "11-50" | "51-200" | "200+") {
                return Err(CoreError::InvalidInput {
                    reason: "team_size must be one of solo, 2-10, 11-50, 51-200, 200+".to_string(),
                });
            }
        }
        if let Some(cp) = &self.compliance_preset {
            if !matches!(cp.as_str(), "dpdp" | "gdpr" | "hipaa" | "ccpa" | "standard") {
                return Err(CoreError::InvalidInput {
                    reason: "compliance_preset must be one of dpdp, gdpr, hipaa, ccpa, standard"
                        .to_string(),
                });
            }
        }
        if self.onboarding_completed {
            let valid_consent = self.consent.as_ref().is_some_and(|c| {
                !c.consent_version.trim().is_empty()
                    && !c.notice_purposes.is_empty()
                    && c.notice_purposes.iter().all(|p| !p.trim().is_empty())
            });
            if !valid_consent {
                return Err(CoreError::InvalidInput {
                    reason: "DPDP consent record with non-empty consent_version and notice_purposes is required when onboarding_completed is true"
                        .to_string(),
                });
            }
        }
        if let Some(le) = &self.billing.legal_entity_name {
            if le.trim().chars().count() > 160 {
                return Err(CoreError::InvalidInput {
                    reason: "billing.legal_entity_name exceeds 160 characters".to_string(),
                });
            }
        }
        if let Some(sc) = &self.billing.state_code {
            if sc.trim().chars().count() > 64 {
                return Err(CoreError::InvalidInput {
                    reason: "billing.state_code exceeds 64 characters".to_string(),
                });
            }
        }
        if let Some(addr) = &self.billing.billing_address {
            if addr.trim().chars().count() > 400 {
                return Err(CoreError::InvalidInput {
                    reason: "billing.billing_address exceeds 400 characters".to_string(),
                });
            }
        }
        if let Some(ph) = &self.billing.phone {
            if ph.trim().chars().count() > 24 {
                return Err(CoreError::InvalidInput {
                    reason: "billing.phone exceeds 24 characters".to_string(),
                });
            }
        }
        if let Some(cc) = &self.billing.country_code {
            let t = cc.trim();
            if t.len() != 2 || !t.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err(CoreError::InvalidInput {
                    reason: "billing.country_code must be a 2-letter ISO-3166 code".to_string(),
                });
            }
        }
        if let Some(be) = &self.billing.billing_email {
            let t = be.trim();
            if t.chars().count() > 160 {
                return Err(CoreError::InvalidInput {
                    reason: "billing.billing_email exceeds 160 characters".to_string(),
                });
            }
            if !t.is_empty() {
                let Some((l, d)) = t.split_once('@') else {
                    return Err(CoreError::InvalidInput {
                        reason: "billing.billing_email must be a valid email".to_string(),
                    });
                };
                if l.is_empty() || !d.contains('.') || t.chars().any(char::is_whitespace) {
                    return Err(CoreError::InvalidInput {
                        reason: "billing.billing_email must be a valid email".to_string(),
                    });
                }
            }
        }
        if let Some(gst) = &self.billing.gstin {
            if !gst.trim().is_empty() {
                validate_and_normalize_gstin(gst)?;
            }
        }
        Ok(())
    }
}

/// Default 30-day DPDP scheduled purge window after workspace deletion request.
pub const DEFAULT_DELETION_PURGE_DAYS: i64 = 30;

/// Default low-balance warning threshold ($5.00 in nano-USD).
pub const LOW_BALANCE_WARNING_THRESHOLD_NANO_USD: i64 = 5_000_000_000;

/// Validates user confirmation phrase before executing workspace deletion.
pub fn validate_workspace_deletion_confirmation(
    expected_tenant_id: &str,
    expected_slug: Option<&str>,
    provided: &str,
) -> Result<(), CoreError> {
    let p = provided.trim();
    if p.is_empty() {
        return Err(CoreError::InvalidInput {
            reason: "DELETION_CONFIRMATION_MISMATCH".to_string(),
        });
    }
    let matches_tid = p == expected_tenant_id.trim();
    let matches_slug = expected_slug
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|s| p == s);
    if matches_tid || matches_slug {
        Ok(())
    } else {
        Err(CoreError::InvalidInput {
            reason: "DELETION_CONFIRMATION_MISMATCH".to_string(),
        })
    }
}

/// Redacts non-statutory personal fields on workspace deletion while retaining statutory Indian tax identity.
#[must_use]
pub fn redact_profile_for_deletion(profile: &TenantProfile, now: OffsetDateTime) -> TenantProfile {
    let mut next = profile.clone();
    next.workspace_name = "Deleted Workspace".to_string();
    next.display_name = None;
    next.avatar_url = None;
    next.role_title = None;
    next.team_size = None;
    next.billing.phone = None;
    next.billing.billing_address = None;
    if let Some(c) = next.consent.as_mut() {
        if c.withdrawn_at.is_none() {
            c.withdrawn_at = Some(now);
        }
    }
    next.deletion_requested_at = Some(now);
    next.scheduled_purge_at = Some(now + Duration::days(DEFAULT_DELETION_PURGE_DAYS));
    next.updated_at = now;
    next
}

/// Computes deterministic SHA-256 hex checksum of a canonical DPDP JSON export payload.
#[must_use]
pub fn compute_data_export_digest(canonical_json: &[u8]) -> String {
    sha256_hex(canonical_json)
}

/// Low-balance alert classification for spam-proof email notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LowBalanceAlertKind {
    LowBalanceWarning,
    BalanceExhausted,
}

impl LowBalanceAlertKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LowBalanceWarning => "low_balance_warning",
            Self::BalanceExhausted => "balance_exhausted",
        }
    }
}

/// Pure watermark-gated decision for low-balance & exhaustion alerts.
#[must_use]
pub fn decide_low_balance_alert(
    balance_nano_usd: i64,
    enforce_credits: bool,
    warned_low: bool,
    warned_zero: bool,
    threshold_nano_usd: i64,
) -> Option<LowBalanceAlertKind> {
    if !enforce_credits {
        return None;
    }
    if balance_nano_usd <= 0 && !warned_zero {
        return Some(LowBalanceAlertKind::BalanceExhausted);
    }
    if balance_nano_usd > 0 && balance_nano_usd <= threshold_nano_usd && !warned_low {
        return Some(LowBalanceAlertKind::LowBalanceWarning);
    }
    None
}

/// Organization team invite lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantInviteStatus {
    Pending,
    Accepted,
    Revoked,
    Expired,
}

impl TenantInviteStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "accepted" => Ok(Self::Accepted),
            "revoked" => Ok(Self::Revoked),
            "expired" => Ok(Self::Expired),
            other => Err(CoreError::InvalidInput {
                reason: format!("invalid invite status '{other}'"),
            }),
        }
    }
}

/// Active or removed organization workspace member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantMemberRecord {
    pub member_id: String,
    pub tenant_id: TenantId,
    pub email: String,
    pub role: Role,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by_email: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub joined_at: OffsetDateTime,
}

/// Organization team invite record (stores SHA-256 hash of invite token only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantInviteRecord {
    pub invite_id: String,
    pub tenant_id: TenantId,
    pub email: String,
    pub role: Role,
    pub token_sha256: String,
    pub status: TenantInviteStatus,
    pub invited_by_email: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub accepted_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Permits only human workspace RBAC roles (`Admin`, `Operator`, `Developer`, `Viewer`).
pub fn validate_team_invite_role(role: Role) -> Result<(), CoreError> {
    match role {
        Role::Admin | Role::Operator | Role::Developer | Role::Viewer => Ok(()),
        Role::Worker => Err(CoreError::InvalidInput {
            reason: "Worker role cannot be invited as a team member".to_string(),
        }),
    }
}

/// Computes deterministic SHA-256 hex digest of a raw one-time invite token.
#[must_use]
pub fn hash_invite_token(raw_token: &str) -> String {
    sha256_hex(raw_token.trim().as_bytes())
}

/// Validates pending status, expiry, and case-insensitive email match before invite acceptance.
pub fn evaluate_invite_acceptance(
    invite: &TenantInviteRecord,
    accepting_email: &str,
    now: OffsetDateTime,
) -> Result<(), CoreError> {
    if invite.status != TenantInviteStatus::Pending {
        return Err(CoreError::InvalidInput {
            reason: "INVITE_NOT_PENDING".to_string(),
        });
    }
    if now >= invite.expires_at {
        return Err(CoreError::InvalidInput {
            reason: "INVITE_EXPIRED".to_string(),
        });
    }
    let expected = invite.email.trim().to_ascii_lowercase();
    let actual = accepting_email.trim().to_ascii_lowercase();
    if expected.is_empty() || expected != actual {
        return Err(CoreError::StateAccessDenied {
            reason: "INVITE_EMAIL_MISMATCH".to_string(),
        });
    }
    Ok(())
}

/// Live 5-step onboarding & first-call activation progress for a tenant workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantActivationStatus {
    pub onboarding_completed: bool,
    pub byok_configured: bool,
    pub guardrails_configured: bool,
    pub api_key_minted: bool,
    pub first_governed_request_received: bool,
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub first_request_at: Option<OffsetDateTime>,
    pub completed_steps: u8,
    pub total_steps: u8,
}

impl TenantActivationStatus {
    #[must_use]
    pub fn from_flags(
        onboarding_completed: bool,
        byok_configured: bool,
        guardrails_configured: bool,
        api_key_minted: bool,
        first_request_at: Option<OffsetDateTime>,
    ) -> Self {
        let first_governed_request_received = first_request_at.is_some();
        let completed_steps = u8::from(onboarding_completed)
            + u8::from(byok_configured)
            + u8::from(guardrails_configured)
            + u8::from(api_key_minted)
            + u8::from(first_governed_request_received);
        Self {
            onboarding_completed,
            byok_configured,
            guardrails_configured,
            api_key_minted,
            first_governed_request_received,
            first_request_at,
            completed_steps,
            total_steps: 5,
        }
    }
}

/// Maximum number of named BYOK provider keys per tenant.
pub const MAX_PROVIDER_KEYS_PER_TENANT: usize = 50;

/// Reserved project slugs that cannot be claimed by tenant projects.
const RESERVED_PROJECT_SLUGS: &[&str] = &["default", "admin", "system", "api", "mcp"];

/// Validates and normalizes a user-defined display name for BYOK or ORBIT API keys (`1..=64` chars).
pub fn validate_key_display_name(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err(CoreError::InvalidInput {
            reason: "key name must be between 1 and 64 characters".to_string(),
        });
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '<' || c == '>')
    {
        return Err(CoreError::InvalidInput {
            reason: "key name contains forbidden control or HTML characters".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

/// Validates and normalizes a project slug (`2..=48` chars, lowercase `[a-z0-9-]`, no reserved words).
pub fn validate_project_slug(raw: &str) -> Result<String, CoreError> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.len() < 2 || slug.len() > 48 {
        return Err(CoreError::InvalidInput {
            reason: "project slug must be 2..=48 characters".to_string(),
        });
    }
    if slug.contains("..")
        || slug.contains('/')
        || slug.contains('\\')
        || slug.contains('\0')
        || slug.contains("--")
    {
        return Err(CoreError::InvalidInput {
            reason: "project slug contains invalid path or separator sequence".to_string(),
        });
    }
    let bytes = slug.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        || !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(CoreError::InvalidInput {
            reason: "project slug must use lowercase alphanumeric characters and single hyphens"
                .to_string(),
        });
    }
    if RESERVED_PROJECT_SLUGS.contains(&slug.as_str()) {
        return Err(CoreError::InvalidInput {
            reason: format!("project slug '{slug}' is reserved"),
        });
    }
    Ok(slug)
}

/// Named BYOK provider key metadata (`orbit-core` domain record; never contains plaintext).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProviderKey {
    pub key_id: String,
    pub tenant_id: TenantId,
    pub name: String,
    pub provider: String,
    pub key_hint: String,
    pub key_version: i64,
    pub priority_rank: i32,
    pub enabled: bool,
    pub role_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_balance_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_remaining_nano_usd: Option<i64>,
    pub last_health_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_health_message: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_health_checked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Routing mode for a tenant project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRoutingMode {
    #[default]
    SimpleAutoFailover,
    AdvancedRoleRouting,
}

impl ProjectRoutingMode {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::SimpleAutoFailover => "simple_auto_failover",
            Self::AdvancedRoleRouting => "advanced_role_routing",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "simple_auto_failover" | "simple" => Ok(Self::SimpleAutoFailover),
            "advanced_role_routing" | "advanced" => Ok(Self::AdvancedRoleRouting),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported project routing_mode '{other}'"),
            }),
        }
    }
}

/// Lifecycle status of a tenant project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    #[default]
    Active,
    Paused,
    Archived,
}

impl ProjectStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Archived => "archived",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "archived" => Ok(Self::Archived),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported project status '{other}'"),
            }),
        }
    }
}

/// Tenant project configuration & daily budget record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: String,
    pub tenant_id: TenantId,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub daily_budget_nano_usd: Option<i64>,
    pub daily_spent_nano_usd: i64,
    pub budget_day_utc: String,
    pub protection_enabled: bool,
    pub pii_preset_override: Option<String>,
    pub routing_mode: ProjectRoutingMode,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "allowed_provider_key_ids"
    )]
    pub pinned_provider_key_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    pub routing_config_json: Option<String>,
    pub status: ProjectStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Formats `now` as `YYYY-MM-DD` in UTC (zero system-clock calls).
#[must_use]
pub fn utc_day_string(now: OffsetDateTime) -> String {
    let utc = now.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}",
        utc.year(),
        u8::from(utc.month()),
        utc.day()
    )
}

/// Pure integer `NanoUsd` evaluation of a project's daily spend cap.
/// Returns remaining nano-USD after `required_nano_usd` (or `i64::MAX` when uncapped).
pub fn evaluate_project_daily_budget(
    project: &ProjectRecord,
    required_nano_usd: i64,
    today_utc: &str,
) -> Result<i64, CoreError> {
    if required_nano_usd < 0 {
        return Err(CoreError::InvalidBudgetConfig {
            reason: "required_nano_usd must be non-negative".to_string(),
        });
    }
    let Some(limit) = project.daily_budget_nano_usd else {
        return Ok(i64::MAX);
    };
    if limit < 0 {
        return Err(CoreError::InvalidBudgetConfig {
            reason: "daily_budget_nano_usd must be non-negative".to_string(),
        });
    }
    let effective_spent = if project.budget_day_utc == today_utc {
        project.daily_spent_nano_usd.max(0)
    } else {
        0
    };
    let next_spent = effective_spent.saturating_add(required_nano_usd);
    if next_spent > limit {
        return Err(CoreError::ProjectBudgetExhausted {
            project_id: project.project_id.clone(),
            daily_budget_nano_usd: limit,
            daily_spent_nano_usd: effective_spent,
        });
    }
    Ok(limit - next_spent)
}

/// Role-based route target inside `ProjectRoutingConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRouteTarget {
    pub provider_key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default)]
    pub fallback_key_ids: Vec<String>,
}

/// Structured project routing configuration stored in `tenant_projects.routing_config_json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRoutingConfig {
    #[serde(default)]
    pub role_routes: std::collections::BTreeMap<String, RoleRouteTarget>,
    #[serde(default)]
    pub allow_model_override: bool,
}

/// Derives a valid lowercase project slug from a human display name when `slug` is omitted.
#[must_use]
pub fn slugify_project_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() < 2 {
        "project".to_string()
    } else if out.len() > 64 {
        out[..64].trim_end_matches('-').to_string()
    } else {
        out
    }
}

/// Parses `@<key_alias>/<upstream_model>` shorthand into `(alias, upstream_model)`.
#[must_use]
pub fn parse_key_alias_model(raw_model: &str) -> Option<(String, String)> {
    let trimmed = raw_model.trim();
    let rest = trimmed.strip_prefix('@')?;
    let (alias, upstream) = rest.split_once('/')?;
    let alias = alias.trim();
    let upstream = upstream.trim();
    if alias.is_empty() || upstream.is_empty() {
        return None;
    }
    Some((alias.to_string(), upstream.to_string()))
}

/// Fail-fast configuration/routing error codes returned before any upstream HTTP call (`$0.00` charged).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayRouteFailureCode {
    TenantByokRequired,
    ProviderKeyMissing,
    ProjectKeyNotPinned,
    ProjectScopeMismatch,
    RoleNotMapped,
    HandoffRunNotFound,
    HandoffScopeMismatch,
    HandoffExpired,
}

impl GatewayRouteFailureCode {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::TenantByokRequired => "TENANT_BYOK_REQUIRED",
            Self::ProviderKeyMissing => "PROVIDER_KEY_MISSING",
            Self::ProjectKeyNotPinned => "PROJECT_KEY_NOT_PINNED",
            Self::ProjectScopeMismatch => "PROJECT_SCOPE_MISMATCH",
            Self::RoleNotMapped => "ROLE_NOT_MAPPED",
            Self::HandoffRunNotFound => "HANDOFF_RUN_NOT_FOUND",
            Self::HandoffScopeMismatch => "HANDOFF_SCOPE_MISMATCH",
            Self::HandoffExpired => "HANDOFF_EXPIRED",
        }
    }

    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::RoleNotMapped => 400,
            Self::TenantByokRequired
            | Self::ProviderKeyMissing
            | Self::ProjectKeyNotPinned
            | Self::ProjectScopeMismatch
            | Self::HandoffScopeMismatch => 403,
            Self::HandoffRunNotFound => 404,
            Self::HandoffExpired => 410,
        }
    }
}

/// Structured, zero-secret fail-fast routing rejection from `resolve_project_route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayRouteFailure {
    pub code: GatewayRouteFailureCode,
    pub param: String,
    pub message: String,
    pub requested_model: String,
    pub resolved_provider: String,
    pub project: Option<String>,
    pub available_providers: Vec<String>,
    pub available_key_names: Vec<String>,
    pub pinned_key_names: Vec<String>,
    pub configured_roles: Vec<String>,
    pub suggested_fixes: Vec<String>,
}

/// Deterministic routing output from `resolve_project_route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProjectRoute {
    pub ordered_key_ids: Vec<String>,
    pub primary_key_name: String,
    pub resolved_provider: String,
    pub final_model: String,
    pub alias_matched: bool,
}

fn collect_unique_providers_and_names(keys: &[&TenantProviderKey]) -> (Vec<String>, Vec<String>) {
    let mut providers = Vec::new();
    let mut names = Vec::new();
    for k in keys {
        if !providers.iter().any(|p| p == &k.provider) {
            providers.push(k.provider.clone());
        }
        names.push(k.name.clone());
    }
    (providers, names)
}

/// Pure, deterministic project & workspace BYOK key/role/alias router.
/// Never reads env vars, disk, or system clock, and never includes secret material in errors.
#[allow(clippy::result_large_err)]
pub fn resolve_project_route(
    project: Option<&ProjectRecord>,
    workspace_keys: &[TenantProviderKey],
    requested_model: &str,
    resolved_model_provider: &str,
    role_header: Option<&str>,
) -> Result<ResolvedProjectRoute, GatewayRouteFailure> {
    let enabled_workspace_keys: Vec<&TenantProviderKey> =
        workspace_keys.iter().filter(|k| k.enabled).collect();
    let project_label = project.map(|p| p.slug.clone());

    let pinned_ids: Option<&[String]> = project
        .and_then(|p| p.pinned_provider_key_ids.as_deref())
        .filter(|ids| !ids.is_empty());

    let allowed_keys: Vec<&TenantProviderKey> = enabled_workspace_keys
        .iter()
        .copied()
        .filter(|k| {
            pinned_ids
                .map(|ids| ids.iter().any(|id| id == &k.key_id))
                .unwrap_or(true)
        })
        .collect();

    let (avail_providers, avail_key_names) =
        collect_unique_providers_and_names(&enabled_workspace_keys);
    let pinned_key_names: Vec<String> = if pinned_ids.is_some() {
        allowed_keys.iter().map(|k| k.name.clone()).collect()
    } else {
        Vec::new()
    };

    let routing_cfg: ProjectRoutingConfig = project
        .and_then(|p| p.routing_config_json.as_deref())
        .and_then(|raw| serde_json::from_str::<ProjectRoutingConfig>(raw).ok())
        .unwrap_or_default();
    let configured_roles: Vec<String> = routing_cfg.role_routes.keys().cloned().collect();

    if enabled_workspace_keys.is_empty() {
        return Err(GatewayRouteFailure {
            code: GatewayRouteFailureCode::TenantByokRequired,
            param: "model".to_string(),
            message: format!(
                "No enabled BYOK provider keys are configured in this workspace for model '{requested_model}' (resolved provider '{resolved_model_provider}'). No upstream call was made ($0.00 charged)."
            ),
            requested_model: requested_model.to_string(),
            resolved_provider: resolved_model_provider.to_string(),
            project: project_label,
            available_providers: avail_providers,
            available_key_names: avail_key_names,
            pinned_key_names,
            configured_roles,
            suggested_fixes: vec![
                "Add and enable at least one AI provider key in ORBIT Cloud Console -> Provider Keys."
                    .to_string(),
            ],
        });
    }

    // 1. Named Key Shorthand: @<key_alias>/<upstream_model>
    if let Some((alias, upstream_model)) = parse_key_alias_model(requested_model) {
        let alias_slug = slugify_project_name(&alias);
        let matched_ws = enabled_workspace_keys.iter().copied().find(|k| {
            k.name.trim().eq_ignore_ascii_case(&alias)
                || (!alias_slug.is_empty() && slugify_project_name(&k.name) == alias_slug)
                || k.key_id == alias
        });

        let Some(key) = matched_ws else {
            return Err(GatewayRouteFailure {
                code: GatewayRouteFailureCode::ProviderKeyMissing,
                param: "model".to_string(),
                message: format!(
                    "Requested key alias '@{alias}' for model '{requested_model}' does not match any enabled key in this workspace (active providers: [{}]). No upstream call was made ($0.00 charged).",
                    avail_providers.join(", ")
                ),
                requested_model: requested_model.to_string(),
                resolved_provider: resolved_model_provider.to_string(),
                project: project_label,
                available_providers: avail_providers,
                available_key_names: avail_key_names.clone(),
                pinned_key_names,
                configured_roles,
                suggested_fixes: vec![
                    format!("Use one of your active key names: {}", avail_key_names.join(", ")),
                ],
            });
        };

        if pinned_ids.is_some() && !allowed_keys.iter().any(|k| k.key_id == key.key_id) {
            return Err(GatewayRouteFailure {
                code: GatewayRouteFailureCode::ProjectKeyNotPinned,
                param: "model".to_string(),
                message: format!(
                    "Key '{}' (provider '{}') is excluded by this project's pinned key allow-list (pinned keys: [{}]). No upstream call was made ($0.00 charged).",
                    key.name,
                    key.provider,
                    pinned_key_names.join(", ")
                ),
                requested_model: requested_model.to_string(),
                resolved_provider: key.provider.clone(),
                project: project_label,
                available_providers: avail_providers,
                available_key_names: avail_key_names,
                pinned_key_names: pinned_key_names.clone(),
                configured_roles,
                suggested_fixes: vec![
                    format!("Use a pinned key for this project: {}", pinned_key_names.join(", ")),
                    "Or add this key to the project's pinned key allow-list.".to_string(),
                ],
            });
        }

        let mut ordered = vec![key.key_id.clone()];
        for k in &allowed_keys {
            if k.provider == key.provider && k.key_id != key.key_id {
                ordered.push(k.key_id.clone());
            }
        }
        return Ok(ResolvedProjectRoute {
            ordered_key_ids: ordered,
            primary_key_name: key.name.clone(),
            resolved_provider: key.provider.clone(),
            final_model: upstream_model,
            alias_matched: true,
        });
    }

    // 2. Role Header Routing: X-Orbit-Role
    if let Some(raw_role) = role_header.map(str::trim).filter(|r| !r.is_empty()) {
        let role_key = raw_role.to_ascii_lowercase();
        let target = routing_cfg
            .role_routes
            .get(&role_key)
            .or_else(|| routing_cfg.role_routes.get(raw_role));

        let Some(target) = target else {
            return Err(GatewayRouteFailure {
                code: GatewayRouteFailureCode::RoleNotMapped,
                param: "X-Orbit-Role".to_string(),
                message: format!(
                    "Role '{raw_role}' is not mapped in this project's routing rules (configured roles: [{}]). No upstream call was made ($0.00 charged).",
                    configured_roles.join(", ")
                ),
                requested_model: requested_model.to_string(),
                resolved_provider: resolved_model_provider.to_string(),
                project: project_label,
                available_providers: avail_providers,
                available_key_names: avail_key_names,
                pinned_key_names,
                configured_roles: configured_roles.clone(),
                suggested_fixes: vec![
                    if configured_roles.is_empty() {
                        "Configure role_routes on this project or omit X-Orbit-Role.".to_string()
                    } else {
                        format!("Use a configured role: {}", configured_roles.join(", "))
                    },
                ],
            });
        };

        let Some(primary_ws) = enabled_workspace_keys
            .iter()
            .copied()
            .find(|k| k.key_id == target.provider_key_id)
        else {
            return Err(GatewayRouteFailure {
                code: GatewayRouteFailureCode::ProviderKeyMissing,
                param: "X-Orbit-Role".to_string(),
                message: format!(
                    "Role '{raw_role}' points to a disabled or missing provider key. No upstream call was made ($0.00 charged)."
                ),
                requested_model: requested_model.to_string(),
                resolved_provider: resolved_model_provider.to_string(),
                project: project_label,
                available_providers: avail_providers,
                available_key_names: avail_key_names,
                pinned_key_names,
                configured_roles,
                suggested_fixes: vec!["Re-enable or re-bind the role's provider key in Project Settings.".to_string()],
            });
        };

        if pinned_ids.is_some() && !allowed_keys.iter().any(|k| k.key_id == primary_ws.key_id) {
            return Err(GatewayRouteFailure {
                code: GatewayRouteFailureCode::ProjectKeyNotPinned,
                param: "X-Orbit-Role".to_string(),
                message: format!(
                    "Role '{raw_role}' targets key '{}' which is not in this project's pinned key allow-list (pinned keys: [{}]). No upstream call was made ($0.00 charged).",
                    primary_ws.name,
                    pinned_key_names.join(", ")
                ),
                requested_model: requested_model.to_string(),
                resolved_provider: primary_ws.provider.clone(),
                project: project_label,
                available_providers: avail_providers,
                available_key_names: avail_key_names,
                pinned_key_names: pinned_key_names.clone(),
                configured_roles,
                suggested_fixes: vec![format!(
                    "Pin '{}' to this project or remap role '{raw_role}'.",
                    primary_ws.name
                )],
            });
        }

        let mut ordered = vec![primary_ws.key_id.clone()];
        for fb in &target.fallback_key_ids {
            if let Some(fk) = allowed_keys.iter().copied().find(|k| &k.key_id == fb) {
                if !ordered.iter().any(|id| id == &fk.key_id) {
                    ordered.push(fk.key_id.clone());
                }
            }
        }
        let final_model = if requested_model.trim().is_empty()
            || requested_model.trim().eq_ignore_ascii_case("auto")
        {
            target
                .default_model
                .clone()
                .or_else(|| project.and_then(|p| p.default_model.clone()))
                .unwrap_or_else(|| requested_model.to_string())
        } else {
            requested_model.to_string()
        };

        return Ok(ResolvedProjectRoute {
            ordered_key_ids: ordered,
            primary_key_name: primary_ws.name.clone(),
            resolved_provider: primary_ws.provider.clone(),
            final_model,
            alias_matched: false,
        });
    }

    // 3. Standard Model / auto routing: strictly filter to keys for resolved_model_provider
    let provider_allowed: Vec<&TenantProviderKey> = allowed_keys
        .iter()
        .copied()
        .filter(|k| k.provider == resolved_model_provider)
        .collect();

    if !provider_allowed.is_empty() {
        let mut ordered: Vec<String> = provider_allowed.iter().map(|k| k.key_id.clone()).collect();
        let is_simple_failover = project
            .map(|p| p.routing_mode == ProjectRoutingMode::SimpleAutoFailover)
            .unwrap_or(true);
        if is_simple_failover && (pinned_ids.is_none() || routing_cfg.allow_model_override) {
            for k in &allowed_keys {
                if k.provider != resolved_model_provider {
                    ordered.push(k.key_id.clone());
                }
            }
        }
        return Ok(ResolvedProjectRoute {
            ordered_key_ids: ordered,
            primary_key_name: provider_allowed[0].name.clone(),
            resolved_provider: resolved_model_provider.to_string(),
            final_model: requested_model.to_string(),
            alias_matched: false,
        });
    }

    // Check if a workspace key for that provider exists but was excluded by project pinning
    let workspace_has_provider = enabled_workspace_keys
        .iter()
        .any(|k| k.provider == resolved_model_provider);
    if pinned_ids.is_some() && (workspace_has_provider || !routing_cfg.allow_model_override) {
        return Err(GatewayRouteFailure {
            code: GatewayRouteFailureCode::ProjectKeyNotPinned,
            param: "model".to_string(),
            message: format!(
                "Model '{requested_model}' (resolved provider '{resolved_model_provider}') is blocked by this project's pinned key allow-list (pinned keys: [{}]). No upstream call was made ($0.00 charged).",
                pinned_key_names.join(", ")
            ),
            requested_model: requested_model.to_string(),
            resolved_provider: resolved_model_provider.to_string(),
            project: project_label,
            available_providers: avail_providers,
            available_key_names: avail_key_names,
            pinned_key_names: pinned_key_names.clone(),
            configured_roles,
            suggested_fixes: vec![
                format!("Use a model supported by this project's pinned keys: {}", pinned_key_names.join(", ")),
                "Or add a key for this provider to the project's pinned key allow-list.".to_string(),
            ],
        });
    }

    Err(GatewayRouteFailure {
        code: GatewayRouteFailureCode::ProviderKeyMissing,
        param: "model".to_string(),
        message: format!(
            "Requested model '{requested_model}' resolves to provider '{resolved_model_provider}', but this workspace only has active keys for [{}]. No upstream call was made ($0.00 charged).",
            avail_providers.join(", ")
        ),
        requested_model: requested_model.to_string(),
        resolved_provider: resolved_model_provider.to_string(),
        project: project_label,
        available_providers: avail_providers.clone(),
        available_key_names: avail_key_names,
        pinned_key_names,
        configured_roles,
        suggested_fixes: vec![
            format!("Add an enabled '{resolved_model_provider}' BYOK key in Provider Keys."),
            format!("Or switch model to one supported by your active providers: [{}].", avail_providers.join(", ")),
        ],
    })
}

/// Formats a half-hidden masked display string for an ORBIT API key (never reveals the secret).
/// Example: `orb_proj_8f2a••••••••4c91`
#[must_use]
pub fn mask_orbit_api_key(prefix: &str, suffix: Option<&str>) -> String {
    let clean_prefix = prefix.trim();
    match suffix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(suf) => format!("{clean_prefix}••••••••{suf}"),
        None => format!("{clean_prefix}••••••••"),
    }
}

/// Deterministically classifies a project API-key log entry into `critical`, `warning`, or `info`.
#[must_use]
pub fn classify_project_log_severity(
    code: &str,
    http_status: Option<i32>,
    taint_tainted: bool,
) -> &'static str {
    let upper = code.trim().to_ascii_uppercase();
    if taint_tainted
        || matches!(
            upper.as_str(),
            "TAINT_POLICY_BLOCKED"
                | "TOOL_DEFINITION_DRIFT"
                | "OUTCOME_UNKNOWN"
                | "VELOCITY_WATCHDOG_TRIPPED"
                | "PROJECT_BUDGET_EXHAUSTED"
                | "TENANT_CREDITS_EXHAUSTED"
                | "PROJECT_SCOPE_MISMATCH"
                | "CAPABILITY_DENIED"
                | "API_KEY_INVALID"
                | "ALL_PROVIDERS_EXHAUSTED"
        )
        || upper.contains("PROMPT_INJECTION")
        || upper.contains("CRASH")
        || http_status.is_some_and(|s| s >= 500)
    {
        return "critical";
    }
    if matches!(
        upper.as_str(),
        "PROVIDER_KEY_MISSING"
            | "PROJECT_KEY_NOT_PINNED"
            | "ROLE_NOT_MAPPED"
            | "CAS_CONFLICT"
            | "BUDGET_WARNING"
            | "RATE_LIMITED"
    ) || http_status == Some(429)
        || http_status == Some(409)
    {
        return "warning";
    }
    "info"
}
