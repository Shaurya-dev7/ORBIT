//! Pure Super-Admin ("God Mode") domain types, hash-chained audit verification,
//! and platform settings validation.
//!
//! Zero I/O and zero system-clock calls (`now: OffsetDateTime` is always passed explicitly).

use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::cloud::CreditPricingSchedule;
use crate::context_builder::sha256_hex;
use crate::CoreError;

/// Initial `prev_hash` anchor for the first entry in `admin_audit_log`.
pub const ADMIN_AUDIT_GENESIS_HASH: &str = "GENESIS";

/// Default INR-per-USD exchange rate in integer millis (`92830` = `₹92.83 / USD`).
pub const DEFAULT_INR_PER_USD_RATE_MILLIS: i64 = 92_830;

/// Default minimum USD top-up in cents (`2500` = `$25.00`).
pub const DEFAULT_MIN_TOPUP_USD_CENTS: i64 = 2_500;

/// Default minimum INR top-up in paise (`200000` = `₹2,000.00`).
pub const DEFAULT_MIN_TOPUP_INR_PAISE: i64 = 200_000;

/// Maximum length of `X-Admin-Reason` header.
pub const MAX_ADMIN_REASON_CHARS: usize = 500;

/// Minimum length of `X-Admin-Reason` header.
pub const MIN_ADMIN_REASON_CHARS: usize = 3;

/// Maximum length of a site announcement banner message.
pub const MAX_BANNER_MESSAGE_CHARS: usize = 280;

/// Immutable, hash-chained entry in `admin_audit_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminAuditEntry {
    pub seq_id: i64,
    pub entry_id: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_ip: Option<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_resource: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_json: Option<serde_json::Value>,
    pub prev_hash: String,
    pub entry_hash: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Validates and trims the mandatory `X-Admin-Reason` header (`3..=500` chars).
pub fn validate_admin_reason(reason: &str) -> Result<String, CoreError> {
    let trimmed = reason.trim();
    let len = trimmed.chars().count();
    if !(MIN_ADMIN_REASON_CHARS..=MAX_ADMIN_REASON_CHARS).contains(&len) {
        return Err(CoreError::InvalidInput {
            reason: format!(
                "ADMIN_REASON_REQUIRED: X-Admin-Reason must be {MIN_ADMIN_REASON_CHARS}..={MAX_ADMIN_REASON_CHARS} non-whitespace characters"
            ),
        });
    }
    Ok(trimmed.to_string())
}

fn push_len_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn push_opt_str(buf: &mut Vec<u8>, opt: Option<&str>) {
    match opt {
        Some(s) => {
            buf.push(1u8);
            push_len_str(buf, s);
        }
        None => buf.push(0u8),
    }
}

fn push_opt_json(buf: &mut Vec<u8>, opt: Option<&serde_json::Value>) {
    match opt {
        Some(v) => {
            buf.push(1u8);
            let encoded = serde_json::to_string(v).unwrap_or_default();
            push_len_str(buf, &encoded);
        }
        None => buf.push(0u8),
    }
}

/// Computes the deterministic SHA-256 hash for an [`AdminAuditEntry`] over all canonical fields.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn compute_admin_audit_hash(
    prev_hash: &str,
    seq_id: i64,
    entry_id: &str,
    actor: &str,
    actor_ip: Option<&str>,
    action: &str,
    target_tenant_id: Option<&str>,
    target_resource: Option<&str>,
    reason: &str,
    before_json: Option<&serde_json::Value>,
    after_json: Option<&serde_json::Value>,
    created_at: OffsetDateTime,
) -> String {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(b"orbit:admin_audit:v1");
    push_len_str(&mut buf, prev_hash);
    buf.extend_from_slice(&seq_id.to_le_bytes());
    push_len_str(&mut buf, entry_id);
    push_len_str(&mut buf, actor);
    push_opt_str(&mut buf, actor_ip);
    push_len_str(&mut buf, action);
    push_opt_str(&mut buf, target_tenant_id);
    push_opt_str(&mut buf, target_resource);
    push_len_str(&mut buf, reason);
    push_opt_json(&mut buf, before_json);
    push_opt_json(&mut buf, after_json);
    let ts = created_at
        .format(&Rfc3339)
        .unwrap_or_else(|_| created_at.unix_timestamp_nanos().to_string());
    push_len_str(&mut buf, &ts);
    sha256_hex(&buf)
}

/// Finds the `seq_id` of the first broken link or tampered entry in an ordered slice of
/// [`AdminAuditEntry`] records (must be ordered ascending by `seq_id`).
#[must_use]
pub fn find_first_broken_audit_seq_id(entries: &[AdminAuditEntry]) -> Option<i64> {
    let mut expected_prev: Option<&str> = None;
    let mut prev_seq: Option<i64> = None;

    for entry in entries {
        if let Some(ps) = prev_seq {
            if entry.seq_id <= ps {
                return Some(entry.seq_id);
            }
        } else if entry.seq_id == 1 && entry.prev_hash != ADMIN_AUDIT_GENESIS_HASH {
            return Some(entry.seq_id);
        }

        if let Some(exp) = expected_prev {
            if entry.prev_hash != exp {
                return Some(entry.seq_id);
            }
        }

        let computed = compute_admin_audit_hash(
            &entry.prev_hash,
            entry.seq_id,
            &entry.entry_id,
            &entry.actor,
            entry.actor_ip.as_deref(),
            &entry.action,
            entry.target_tenant_id.as_deref(),
            entry.target_resource.as_deref(),
            &entry.reason,
            entry.before_json.as_ref(),
            entry.after_json.as_ref(),
            entry.created_at,
        );
        if computed != entry.entry_hash {
            return Some(entry.seq_id);
        }

        expected_prev = Some(&entry.entry_hash);
        prev_seq = Some(entry.seq_id);
    }

    None
}

/// Verifies that an ascending slice of [`AdminAuditEntry`] records forms an unbroken SHA-256 chain.
pub fn verify_admin_audit_chain(entries: &[AdminAuditEntry]) -> Result<(), CoreError> {
    if let Some(broken_seq) = find_first_broken_audit_seq_id(entries) {
        return Err(CoreError::InvalidInput {
            reason: format!("admin audit hash chain verification failed at seq_id={broken_seq}"),
        });
    }
    Ok(())
}

/// Global signup policy for `cloud/` and `site/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignupMode {
    #[default]
    Open,
    Waitlist,
    InviteOnly,
}

impl SignupMode {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Waitlist => "waitlist",
            Self::InviteOnly => "invite_only",
        }
    }
}

/// Public announcement banner displayed on `site/` and `cloud/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteAnnouncementBanner {
    pub enabled: bool,
    pub message: String,
    pub level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_url: Option<String>,
}

/// Global runtime platform settings editable by the platform super-admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformSettings {
    #[serde(default)]
    pub signup_mode: SignupMode,
    #[serde(default)]
    pub starter_grant_nano_usd: i64,
    #[serde(default = "default_inr_rate_millis")]
    pub inr_per_usd_rate_millis: i64,
    #[serde(default = "default_min_topup_usd_cents")]
    pub min_topup_usd_cents: i64,
    #[serde(default = "default_min_topup_inr_paise")]
    pub min_topup_inr_paise: i64,
    #[serde(default = "default_true")]
    pub razorpay_enabled: bool,
    #[serde(default = "default_true")]
    pub dodo_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement_banner: Option<SiteAnnouncementBanner>,
    #[serde(default)]
    pub maintenance_mode: bool,
    #[serde(default)]
    pub maintenance_message: String,
    #[serde(default = "default_status_override")]
    pub status_override: String,
    #[serde(default)]
    pub promo_badge_text: String,
    #[serde(default)]
    pub supplier_tax: crate::billing::SupplierTaxConfig,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

fn default_status_override() -> String {
    "auto".to_string()
}

fn default_inr_rate_millis() -> i64 {
    DEFAULT_INR_PER_USD_RATE_MILLIS
}

fn default_min_topup_usd_cents() -> i64 {
    DEFAULT_MIN_TOPUP_USD_CENTS
}

fn default_min_topup_inr_paise() -> i64 {
    DEFAULT_MIN_TOPUP_INR_PAISE
}

fn default_true() -> bool {
    true
}

impl PlatformSettings {
    /// Constructs default platform settings using an explicit timestamp (zero system-clock calls).
    #[must_use]
    pub fn default_at(now: OffsetDateTime) -> Self {
        Self {
            signup_mode: SignupMode::Open,
            starter_grant_nano_usd: 0,
            inr_per_usd_rate_millis: DEFAULT_INR_PER_USD_RATE_MILLIS,
            min_topup_usd_cents: DEFAULT_MIN_TOPUP_USD_CENTS,
            min_topup_inr_paise: DEFAULT_MIN_TOPUP_INR_PAISE,
            razorpay_enabled: true,
            dodo_enabled: true,
            announcement_banner: None,
            maintenance_mode: false,
            maintenance_message: String::new(),
            status_override: default_status_override(),
            promo_badge_text: String::new(),
            supplier_tax: crate::billing::SupplierTaxConfig::default(),
            updated_at: now,
        }
    }

    /// Validates invariants on FX rate, starter grant, minimum top-ups, banner, and site controls.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.inr_per_usd_rate_millis <= 0 {
            return Err(CoreError::InvalidInput {
                reason: "inr_per_usd_rate_millis must be positive".to_string(),
            });
        }
        if self.starter_grant_nano_usd < 0 {
            return Err(CoreError::InvalidInput {
                reason: "starter_grant_nano_usd must be non-negative".to_string(),
            });
        }
        if self.min_topup_usd_cents <= 0 {
            return Err(CoreError::InvalidInput {
                reason: "min_topup_usd_cents must be positive".to_string(),
            });
        }
        if self.min_topup_inr_paise <= 0 {
            return Err(CoreError::InvalidInput {
                reason: "min_topup_inr_paise must be positive".to_string(),
            });
        }
        if !matches!(
            self.status_override.as_str(),
            "auto" | "operational" | "degraded" | "maintenance"
        ) {
            return Err(CoreError::InvalidInput {
                reason:
                    "status_override must be 'auto', 'operational', 'degraded', or 'maintenance'"
                        .to_string(),
            });
        }
        if self.maintenance_message.trim().chars().count() > 500 {
            return Err(CoreError::InvalidInput {
                reason: "maintenance_message exceeds 500 characters".to_string(),
            });
        }
        if self.promo_badge_text.trim().chars().count() > 80 {
            return Err(CoreError::InvalidInput {
                reason: "promo_badge_text exceeds 80 characters".to_string(),
            });
        }
        self.supplier_tax.clone().validate_and_normalize()?;
        if let Some(banner) = &self.announcement_banner {
            if banner.message.trim().chars().count() > MAX_BANNER_MESSAGE_CHARS {
                return Err(CoreError::InvalidInput {
                    reason: format!(
                        "announcement_banner.message exceeds {MAX_BANNER_MESSAGE_CHARS} characters"
                    ),
                });
            }
            if !matches!(
                banner.level.as_str(),
                "info" | "warning" | "promo" | "incident"
            ) {
                return Err(CoreError::InvalidInput {
                    reason:
                        "announcement_banner.level must be 'info', 'warning', 'promo', or 'incident'"
                            .to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Safe public read-only projection of [`PlatformSettings`] for `site/` and `cloud/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicSiteConfig {
    pub signup_mode: SignupMode,
    pub razorpay_enabled: bool,
    pub dodo_enabled: bool,
    pub min_topup_usd_cents: i64,
    pub min_topup_inr_paise: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement_banner: Option<SiteAnnouncementBanner>,
    #[serde(default)]
    pub maintenance_mode: bool,
    #[serde(default)]
    pub maintenance_message: String,
    #[serde(default = "default_status_override")]
    pub status_override: String,
    #[serde(default)]
    pub promo_badge_text: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl From<&PlatformSettings> for PublicSiteConfig {
    fn from(s: &PlatformSettings) -> Self {
        Self {
            signup_mode: s.signup_mode,
            razorpay_enabled: s.razorpay_enabled,
            dodo_enabled: s.dodo_enabled,
            min_topup_usd_cents: s.min_topup_usd_cents,
            min_topup_inr_paise: s.min_topup_inr_paise,
            announcement_banner: s.announcement_banner.clone(),
            maintenance_mode: s.maintenance_mode,
            maintenance_message: s.maintenance_message.clone(),
            status_override: s.status_override.clone(),
            promo_badge_text: s.promo_badge_text.clone(),
            updated_at: s.updated_at,
        }
    }
}

/// Global emergency kill switches persisted in `platform_kill_switches`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformKillSwitches {
    #[serde(default)]
    pub global_drain_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_reason: Option<String>,
    #[serde(default)]
    pub sandbox_execution_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_disable_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl PlatformKillSwitches {
    /// Constructs default kill switches (`false`/`false`) at `now`.
    #[must_use]
    pub fn default_at(now: OffsetDateTime) -> Self {
        Self {
            global_drain_mode: false,
            drain_reason: None,
            sandbox_execution_disabled: false,
            sandbox_disable_reason: None,
            updated_at: now,
        }
    }

    /// Validates reason string lengths (`<= 280` chars).
    pub fn validate(&self) -> Result<(), CoreError> {
        for (name, opt) in [
            ("drain_reason", &self.drain_reason),
            ("sandbox_disable_reason", &self.sandbox_disable_reason),
        ] {
            if let Some(reason) = opt {
                if reason.trim().chars().count() > MAX_BANNER_MESSAGE_CHARS {
                    return Err(CoreError::InvalidInput {
                        reason: format!("{name} exceeds {MAX_BANNER_MESSAGE_CHARS} characters"),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Manual circuit override mode for a specific LLM provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCircuitMode {
    #[default]
    Auto,
    ForceOpen,
    ForceClosed,
}

impl ProviderCircuitMode {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ForceOpen => "force_open",
            Self::ForceClosed => "force_closed",
        }
    }
}

/// Runtime circuit override state for an LLM provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCircuitOverride {
    pub provider_id: String,
    pub mode: ProviderCircuitMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Optional partial overrides to [`CreditPricingSchedule`] (all values in integer `NanoUsd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CreditMeteringScheduleOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_call_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_step_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_check_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_exec_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_vcpu_sec_nano_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_gb_day_nano_usd: Option<i64>,
}

impl CreditMeteringScheduleOverride {
    /// Applies any overridden fields onto `base` [`CreditPricingSchedule`].
    #[must_use]
    pub fn apply_to(&self, base: CreditPricingSchedule) -> CreditPricingSchedule {
        CreditPricingSchedule {
            gateway_call_nano_usd: self
                .gateway_call_nano_usd
                .unwrap_or(base.gateway_call_nano_usd),
            durable_step_nano_usd: self
                .durable_step_nano_usd
                .unwrap_or(base.durable_step_nano_usd),
            security_check_nano_usd: self
                .security_check_nano_usd
                .unwrap_or(base.security_check_nano_usd),
            sandbox_exec_nano_usd: self
                .sandbox_exec_nano_usd
                .unwrap_or(base.sandbox_exec_nano_usd),
            sandbox_vcpu_sec_nano_usd: self
                .sandbox_vcpu_sec_nano_usd
                .unwrap_or(base.sandbox_vcpu_sec_nano_usd),
            storage_gb_day_nano_usd: self
                .storage_gb_day_nano_usd
                .unwrap_or(base.storage_gb_day_nano_usd),
        }
    }
}

/// Per-model token pricing override in integer `NanoUsd` per token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPricingOverride {
    pub provider_id: String,
    pub model_id: String,
    pub input_nano_usd_per_token: i64,
    pub output_nano_usd_per_token: i64,
}

/// Live platform rate-card and model pricing overrides persisted in `platform_rate_overrides`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformRateOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_schedule: Option<CreditMeteringScheduleOverride>,
    #[serde(default)]
    pub model_pricing_overrides: Vec<ModelPricingOverride>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl PlatformRateOverrides {
    /// Constructs empty rate overrides at `now`.
    #[must_use]
    pub fn default_at(now: OffsetDateTime) -> Self {
        Self {
            credit_schedule: None,
            model_pricing_overrides: Vec::new(),
            updated_at: now,
        }
    }

    /// Validates that all NanoUsd rates are non-negative and model identifiers are non-empty.
    pub fn validate(&self) -> Result<(), CoreError> {
        if let Some(cs) = &self.credit_schedule {
            for (field, val) in [
                ("gateway_call_nano_usd", cs.gateway_call_nano_usd),
                ("durable_step_nano_usd", cs.durable_step_nano_usd),
                ("security_check_nano_usd", cs.security_check_nano_usd),
                ("sandbox_exec_nano_usd", cs.sandbox_exec_nano_usd),
                ("sandbox_vcpu_sec_nano_usd", cs.sandbox_vcpu_sec_nano_usd),
                ("storage_gb_day_nano_usd", cs.storage_gb_day_nano_usd),
            ] {
                if let Some(v) = val {
                    if v < 0 {
                        return Err(CoreError::InvalidInput {
                            reason: format!("{field} must be non-negative"),
                        });
                    }
                }
            }
        }
        for m in &self.model_pricing_overrides {
            if m.provider_id.trim().is_empty() || m.model_id.trim().is_empty() {
                return Err(CoreError::InvalidInput {
                    reason: "model_pricing_overrides requires non-empty provider_id and model_id"
                        .to_string(),
                });
            }
            if m.input_nano_usd_per_token < 0 || m.output_nano_usd_per_token < 0 {
                return Err(CoreError::InvalidInput {
                    reason: "model pricing overrides must be non-negative NanoUsd values"
                        .to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Oracle Always Free VPS idle & resource pressure classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VpsWatchdogStatus {
    Healthy,
    AtRiskIdle,
    ResourcePressure,
}

impl VpsWatchdogStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::AtRiskIdle => "at_risk_idle",
            Self::ResourcePressure => "resource_pressure",
        }
    }
}

/// Pure classifier for Oracle Cloud Always Free idle reclamation & resource pressure.
#[must_use]
pub fn classify_vps_vitals(
    cpu_usage_pct: f32,
    memory_usage_pct: f32,
    disk_usage_pct: f32,
) -> VpsWatchdogStatus {
    if cpu_usage_pct >= 85.0 || memory_usage_pct >= 85.0 || disk_usage_pct >= 85.0 {
        VpsWatchdogStatus::ResourcePressure
    } else if cpu_usage_pct < 20.0 && memory_usage_pct < 20.0 {
        VpsWatchdogStatus::AtRiskIdle
    } else {
        VpsWatchdogStatus::Healthy
    }
}

/// Exact integer conversion from INR paise to NanoUsd (zero floating-point rounding).
///
/// Formula: `floor(amount_inr_paise * 10_000_000_000 / inr_per_usd_rate_millis)`.
pub fn inr_paise_to_nano_usd(
    amount_inr_paise: i64,
    inr_per_usd_rate_millis: i64,
) -> Result<i64, CoreError> {
    if amount_inr_paise <= 0 {
        return Err(CoreError::InvalidInput {
            reason: "amount_inr_paise must be positive".to_string(),
        });
    }
    if inr_per_usd_rate_millis <= 0 {
        return Err(CoreError::InvalidInput {
            reason: "inr_per_usd_rate_millis must be positive".to_string(),
        });
    }
    let num = (amount_inr_paise as i128) * 10_000_000_000i128;
    let nano = num / (inr_per_usd_rate_millis as i128);
    i64::try_from(nano).map_err(|_| CoreError::InvalidInput {
        reason: "inr_paise_to_nano_usd overflowed i64".to_string(),
    })
}

/// Exact integer conversion from USD cents to NanoUsd.
pub fn usd_cents_to_nano_usd(amount_usd_cents: i64) -> Result<i64, CoreError> {
    if amount_usd_cents <= 0 {
        return Err(CoreError::InvalidInput {
            reason: "amount_usd_cents must be positive".to_string(),
        });
    }
    amount_usd_cents
        .checked_mul(10_000_000)
        .ok_or_else(|| CoreError::InvalidInput {
            reason: "usd_cents_to_nano_usd overflowed i64".to_string(),
        })
}

/// Supported payment webhook providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentProvider {
    Razorpay,
    Dodo,
}

impl PaymentProvider {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Razorpay => "razorpay",
            Self::Dodo => "dodo",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "razorpay" => Ok(Self::Razorpay),
            "dodo" => Ok(Self::Dodo),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported payment provider '{other}'"),
            }),
        }
    }
}

/// Lifecycle status of a recorded payment webhook delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookDeliveryStatus {
    Received,
    Credited,
    Duplicate,
    Rejected,
    Failed,
}

impl WebhookDeliveryStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Credited => "credited",
            Self::Duplicate => "duplicate",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "received" => Ok(Self::Received),
            "credited" => Ok(Self::Credited),
            "duplicate" => Ok(Self::Duplicate),
            "rejected" => Ok(Self::Rejected),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported webhook delivery status '{other}'"),
            }),
        }
    }
}

/// Persisted payment webhook delivery log entry (safe metadata only, never raw HMAC secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentWebhookDelivery {
    pub delivery_id: String,
    pub provider: PaymentProvider,
    pub event_type: String,
    pub external_payment_id: String,
    pub external_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub currency: String,
    pub amount_minor_units: i64,
    pub computed_nano_usd: i64,
    pub signature_verified: bool,
    pub status: WebhookDeliveryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub payload_sanitized_json: serde_json::Value,
    pub replay_count: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub last_replayed_at: Option<OffsetDateTime>,
}

/// Enterprise lead CRM pipeline status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterpriseLeadStatus {
    New,
    Contacted,
    PilotActive,
    Paid,
    Churned,
}

impl EnterpriseLeadStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Contacted => "contacted",
            Self::PilotActive => "pilot_active",
            Self::Paid => "paid",
            Self::Churned => "churned",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "new" => Ok(Self::New),
            "contacted" => Ok(Self::Contacted),
            "pilot_active" => Ok(Self::PilotActive),
            "paid" => Ok(Self::Paid),
            "churned" => Ok(Self::Churned),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported enterprise lead status '{other}'"),
            }),
        }
    }
}

/// Enterprise deployment model requested by a prospect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterpriseDeploymentModel {
    VpcSelfHosted,
    DedicatedCloud,
    Hybrid,
}

impl EnterpriseDeploymentModel {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::VpcSelfHosted => "vpc_self_hosted",
            Self::DedicatedCloud => "dedicated_cloud",
            Self::Hybrid => "hybrid",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vpc_self_hosted" => Ok(Self::VpcSelfHosted),
            "dedicated_cloud" => Ok(Self::DedicatedCloud),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported deployment model '{other}'"),
            }),
        }
    }
}

/// Enterprise prospect CRM record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseLead {
    pub lead_id: String,
    pub company_name: String,
    pub contact_name: String,
    pub email: String,
    pub deployment_model: EnterpriseDeploymentModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_agents: Option<u32>,
    #[serde(default)]
    pub compliance_needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub status: EnterpriseLeadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_tenant_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Validates public enterprise lead intake fields with strict bounds.
pub fn validate_enterprise_lead_submission(
    company_name: &str,
    contact_name: &str,
    email: &str,
    compliance_needs: &[String],
    notes: Option<&str>,
) -> Result<(), CoreError> {
    let company = company_name.trim();
    if company.is_empty() || company.chars().count() > 120 {
        return Err(CoreError::InvalidInput {
            reason: "company_name must be 1..=120 characters".to_string(),
        });
    }
    let contact = contact_name.trim();
    if contact.is_empty() || contact.chars().count() > 120 {
        return Err(CoreError::InvalidInput {
            reason: "contact_name must be 1..=120 characters".to_string(),
        });
    }
    let email_t = email.trim();
    let Some((local, domain)) = email_t.split_once('@') else {
        return Err(CoreError::InvalidInput {
            reason: "email must be a valid email address".to_string(),
        });
    };
    if email_t.chars().count() > 254
        || local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || email_t.chars().any(char::is_whitespace)
    {
        return Err(CoreError::InvalidInput {
            reason: "email must be a valid email address".to_string(),
        });
    }
    if compliance_needs.len() > 10 {
        return Err(CoreError::InvalidInput {
            reason: "compliance_needs cannot exceed 10 items".to_string(),
        });
    }
    for item in compliance_needs {
        if item.trim().is_empty() || item.chars().count() > 64 {
            return Err(CoreError::InvalidInput {
                reason: "each compliance_needs item must be 1..=64 characters".to_string(),
            });
        }
    }
    if let Some(n) = notes {
        if n.chars().count() > 2000 {
            return Err(CoreError::InvalidInput {
                reason: "notes cannot exceed 2000 characters".to_string(),
            });
        }
    }
    Ok(())
}

/// Commercial license registry lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterpriseLicenseStatus {
    Active,
    Expired,
    Revoked,
    Superseded,
}

impl EnterpriseLicenseStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "expired" => Ok(Self::Expired),
            "revoked" => Ok(Self::Revoked),
            "superseded" => Ok(Self::Superseded),
            other => Err(CoreError::InvalidInput {
                reason: format!("unsupported enterprise license status '{other}'"),
            }),
        }
    }
}

/// Metadata-only commercial license registry entry (zero private seeds stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseLicenseRecord {
    pub registry_id: String,
    pub license_id: String,
    pub kid: String,
    pub subject: String,
    pub tier: String,
    pub status: EnterpriseLicenseStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub grace_hours: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_orbit_version: Option<String>,
    pub ghcr_pull_token_issued: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub eula_accepted_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Input specification for generating offline `orbit-keygen issue` CLI commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseCommandSpec {
    pub kid: String,
    pub subject: String,
    pub tier: String,
    pub days: u32,
    #[serde(default)]
    pub grace_hours: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tenants: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_orbit_version: Option<String>,
}

/// Copy-pasteable offline CLI commands for founder-side `orbit-keygen` execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineKeygenCommands {
    pub powershell: String,
    pub bash: String,
}

fn ensure_safe_cli_token(
    field: &str,
    value: &str,
    allow_spaces: bool,
) -> Result<String, CoreError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 160 {
        return Err(CoreError::InvalidInput {
            reason: format!("{field} must be 1..=160 characters"),
        });
    }
    for ch in trimmed.chars() {
        if ch.is_control()
            || matches!(
                ch,
                '`' | '$' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '\'' | '"' | '\\'
            )
        {
            return Err(CoreError::InvalidInput {
                reason: format!("{field} contains disallowed shell character '{ch}'"),
            });
        }
        if !allow_spaces && ch.is_whitespace() {
            return Err(CoreError::InvalidInput {
                reason: format!("{field} must not contain whitespace"),
            });
        }
    }
    Ok(trimmed.to_string())
}

/// Builds injection-proof PowerShell and POSIX Bash `orbit-keygen issue` commands.
pub fn build_offline_keygen_commands(
    spec: &LicenseCommandSpec,
) -> Result<OfflineKeygenCommands, CoreError> {
    let kid = ensure_safe_cli_token("kid", &spec.kid, false)?;
    let subject = ensure_safe_cli_token("subject", &spec.subject, true)?;
    let tier = spec.tier.trim().to_ascii_lowercase();
    if !matches!(tier.as_str(), "startup" | "enterprise") {
        return Err(CoreError::InvalidInput {
            reason: "tier must be 'startup' or 'enterprise'".to_string(),
        });
    }
    if spec.days == 0 || spec.days > 3650 {
        return Err(CoreError::InvalidInput {
            reason: "days must be in 1..=3650".to_string(),
        });
    }

    let mut clean_features = Vec::with_capacity(spec.features.len());
    for feat in &spec.features {
        clean_features.push(ensure_safe_cli_token("features", feat, false)?);
    }

    let binding = spec
        .deployment_binding
        .as_deref()
        .map(|s| ensure_safe_cli_token("deployment_binding", s, false))
        .transpose()?;
    let max_ver = spec
        .max_orbit_version
        .as_deref()
        .map(|s| ensure_safe_cli_token("max_orbit_version", s, false))
        .transpose()?;

    let mut ps_parts = vec![
        ".\\target\\release\\orbit-keygen.exe issue".to_string(),
        "--seed-file \"$HOME\\.orbit-master-seed.key\"".to_string(),
        format!("--kid {kid}"),
        format!("--subject '{subject}'"),
        format!("--tier {tier}"),
        format!("--days {}", spec.days),
        format!("--grace-hours {}", spec.grace_hours),
    ];
    let mut bash_parts = vec![
        "./target/release/orbit-keygen issue".to_string(),
        "--seed-file \"$HOME/.orbit-master-seed.key\"".to_string(),
        format!("--kid {kid}"),
        format!("--subject '{subject}'"),
        format!("--tier {tier}"),
        format!("--days {}", spec.days),
        format!("--grace-hours {}", spec.grace_hours),
    ];

    if let Some(mt) = spec.max_tenants {
        ps_parts.push(format!("--max-tenants {mt}"));
        bash_parts.push(format!("--max-tenants {mt}"));
    }
    if let Some(mc) = spec.max_concurrent_tasks {
        ps_parts.push(format!("--max-concurrent-tasks {mc}"));
        bash_parts.push(format!("--max-concurrent-tasks {mc}"));
    }
    if !clean_features.is_empty() {
        let joined = clean_features.join(",");
        ps_parts.push(format!("--features {joined}"));
        bash_parts.push(format!("--features {joined}"));
    }
    if let Some(b) = binding {
        ps_parts.push(format!("--deployment-binding '{b}'"));
        bash_parts.push(format!("--deployment-binding '{b}'"));
    }
    if let Some(v) = max_ver {
        ps_parts.push(format!("--max-orbit-version '{v}'"));
        bash_parts.push(format!("--max-orbit-version '{v}'"));
    }

    Ok(OfflineKeygenCommands {
        powershell: ps_parts.join(" "),
        bash: bash_parts.join(" "),
    })
}
