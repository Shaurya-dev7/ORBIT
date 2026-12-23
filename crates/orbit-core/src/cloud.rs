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

/// Progressive workspace onboarding, DPDP consent, and GST billing profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantProfile {
    pub tenant_id: TenantId,
    pub account_type: AccountType,
    pub workspace_name: String,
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
