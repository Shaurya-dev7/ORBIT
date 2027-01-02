//! Pure God-Mode v2 domain types, secret/PII telemetry redaction,
//! error fingerprinting, IP/CIDR rule matching, and validators.
//!
//! Zero I/O and zero system-clock calls (`now: OffsetDateTime` is always passed explicitly).

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::context_builder::sha256_hex;
use crate::handoff::truncate_utf8_bytes;
use crate::CoreError;

pub const MAX_TICKET_SUBJECT_CHARS: usize = 200;
pub const MAX_TICKET_DESCRIPTION_CHARS: usize = 4_000;
pub const MAX_ERROR_MESSAGE_BYTES: usize = 2_048;
pub const MAX_ERROR_STACK_BYTES: usize = 8_192;
pub const MAX_ERROR_SAMPLES_PER_GROUP: usize = 25;
pub const MAX_BULK_CANCEL_TASKS: usize = 50;
pub const MAX_NOTICE_TITLE_CHARS: usize = 160;
pub const MAX_NOTICE_MESSAGE_CHARS: usize = 1_000;

/// Scrubs secret tokens, Bearer headers, API keys, and sensitive values from telemetry text.
/// Preserves safe debugging structure while guaranteeing raw credentials never persist.
#[must_use]
pub fn redact_telemetry_text(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in [
        "orb_rel_",
        "orb_wt_",
        "orb_proj_",
        "orb_ws_",
        "orb_",
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "gsk_",
        "AIza",
        "rzp_live_",
        "rzp_test_",
        "whsec_",
        "eyJ",
    ] {
        out = redact_token_prefix(&out, prefix);
    }
    out = redact_bearer_header(&out);
    out = redact_query_or_kv_secrets(&out);
    truncate_utf8_bytes(&out, MAX_ERROR_STACK_BYTES).to_string()
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '+')
}

fn redact_token_prefix(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        let before_ok = idx == 0
            || !rest[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        result.push_str(&rest[..idx]);
        let after = &rest[idx..];
        if !before_ok {
            result.push_str(prefix);
            rest = &after[prefix.len()..];
            continue;
        }
        let tok_len = after
            .chars()
            .take_while(|&c| is_token_char(c))
            .map(char::len_utf8)
            .sum::<usize>();
        let min_secret_len = match prefix {
            "AIza" => 12,
            "eyJ" => 20,
            _ => prefix.len() + 4,
        };
        if tok_len >= min_secret_len {
            result.push_str("[REDACTED]");
            rest = &after[tok_len..];
        } else {
            result.push_str(prefix);
            rest = &after[prefix.len()..];
        }
    }
    result.push_str(rest);
    result
}

fn redact_bearer_header(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("bearer ") {
        let start = cursor + rel;
        out.push_str(&input[cursor..start]);
        let token_start = start + "bearer ".len();
        let token_len = input[token_start..]
            .chars()
            .take_while(|&c| is_token_char(c) || c == '=')
            .map(char::len_utf8)
            .sum::<usize>();
        if token_len >= 4 {
            out.push_str("Bearer [REDACTED]");
            cursor = token_start + token_len;
        } else {
            out.push_str(&input[start..token_start]);
            cursor = token_start;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_query_or_kv_secrets(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let keys = [
        "api_key=",
        "apikey=",
        "x-api-key=",
        "authorization=",
        "password=",
        "secret=",
        "token=",
        "client_secret=",
    ];
    while cursor < input.len() {
        let next_match = keys
            .iter()
            .filter_map(|k| lower[cursor..].find(k).map(|pos| (cursor + pos, *k)))
            .min_by_key(|(pos, _)| *pos);
        let Some((pos, key)) = next_match else {
            out.push_str(&input[cursor..]);
            break;
        };
        let val_start = pos + key.len();
        out.push_str(&input[cursor..val_start]);
        let val_len = input[val_start..]
            .chars()
            .take_while(|&c| !matches!(c, '&' | ' ' | '\n' | '\r' | '\t' | ',' | ';' | '"' | '\''))
            .map(char::len_utf8)
            .sum::<usize>();
        out.push_str("[REDACTED]");
        cursor = val_start + val_len;
    }
    out
}

/// Recursively redacts sensitive field names and token strings from arbitrary JSON telemetry.
#[must_use]
pub fn redact_telemetry_json(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => serde_json::Value::String(redact_telemetry_text(s)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().take(64).map(redact_telemetry_json).collect())
        }
        serde_json::Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map.iter().take(64) {
                let kl = k.to_ascii_lowercase();
                let is_sensitive = [
                    "authorization",
                    "api_key",
                    "apikey",
                    "secret",
                    "password",
                    "cookie",
                    "set-cookie",
                    "x-api-key",
                    "x-orbit-task-token",
                    "x-orbit-release-token",
                    "bearer",
                    "prompt",
                    "raw_key",
                    "plaintext_key",
                    "private_key",
                    "token",
                ]
                .iter()
                .any(|s| kl.contains(s));
                if is_sensitive && kl != "token_count" && kl != "total_tokens" {
                    clean.insert(
                        k.clone(),
                        serde_json::Value::String("[REDACTED]".to_string()),
                    );
                } else {
                    clean.insert(k.clone(), redact_telemetry_json(v));
                }
            }
            serde_json::Value::Object(clean)
        }
        other => other.clone(),
    }
}

/// Normalizes dynamic IDs (UUIDs, long hex strings, standalone numbers) in an error title
/// so identical failure classes collapse into one fingerprint.
#[must_use]
pub fn normalize_error_title(title: &str) -> String {
    let scrubbed = redact_telemetry_text(title);
    let mut normalized = Vec::new();
    for tok in scrubbed.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        let is_uuid = lower.len() == 36
            && lower.chars().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == '-'
                } else {
                    c.is_ascii_hexdigit()
                }
            });
        let is_hex_id = lower.len() >= 12 && lower.chars().all(|c| c.is_ascii_hexdigit());
        let is_num = !lower.is_empty() && lower.chars().all(|c| c.is_ascii_digit());
        if is_uuid {
            normalized.push("<uuid>".to_string());
        } else if is_hex_id {
            normalized.push("<hex>".to_string());
        } else if is_num {
            normalized.push("<n>".to_string());
        } else {
            normalized.push(lower);
        }
    }
    truncate_utf8_bytes(&normalized.join(" "), 240).to_string()
}

/// Deterministic SHA-256 fingerprint for deduplicating errors across restarts and tenants.
#[must_use]
pub fn compute_error_fingerprint(
    source: &str,
    error_code: &str,
    route: Option<&str>,
    title: &str,
) -> String {
    let norm_source = source.trim().to_ascii_lowercase();
    let norm_code = error_code.trim().to_ascii_uppercase();
    let norm_route = normalize_route_pattern(route.unwrap_or(""));
    let norm_title = normalize_error_title(title);
    let canonical = format!("orbit:err:v2|{norm_source}|{norm_code}|{norm_route}|{norm_title}");
    sha256_hex(canonical.as_bytes())
}

/// Collapses UUID / numeric path segments so `/v1/tasks/<uuid>/cancel` groups cleanly.
#[must_use]
pub fn normalize_route_pattern(route: &str) -> String {
    let no_query = route.split('?').next().unwrap_or("");
    let segs: Vec<&str> = no_query
        .split('/')
        .map(|seg| {
            let is_uuid = seg.len() == 36
                && seg.chars().enumerate().all(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        c == '-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                });
            let is_num = !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit());
            if is_uuid || is_num {
                ":id"
            } else {
                seg
            }
        })
        .collect();
    segs.join("/")
}

/// Validates an IPv4/IPv6 address or CIDR range and returns its canonical string form.
pub fn validate_ip_or_cidr(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput {
            reason: "ip_or_cidr cannot be empty".to_string(),
        });
    }
    if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
        let ip: IpAddr = ip_part
            .trim()
            .parse()
            .map_err(|_| CoreError::InvalidInput {
                reason: format!("invalid IP address in CIDR '{trimmed}'"),
            })?;
        let prefix: u8 = prefix_part
            .trim()
            .parse()
            .map_err(|_| CoreError::InvalidInput {
                reason: format!("invalid CIDR prefix in '{trimmed}'"),
            })?;
        let max_bits = match ip {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix > max_bits {
            return Err(CoreError::InvalidInput {
                reason: format!("CIDR prefix /{prefix} exceeds /{max_bits}"),
            });
        }
        Ok(format!("{ip}/{prefix}"))
    } else {
        let ip: IpAddr = trimmed.parse().map_err(|_| CoreError::InvalidInput {
            reason: format!("invalid IP or CIDR '{trimmed}'"),
        })?;
        Ok(ip.to_string())
    }
}

/// Returns `true` when `client_ip` equals or falls inside `rule_ip_or_cidr` (IPv4 or IPv6).
#[must_use]
pub fn ip_matches_rule(client_ip: &str, rule_ip_or_cidr: &str) -> bool {
    let Ok(client) = client_ip.trim().parse::<IpAddr>() else {
        return false;
    };
    if let Some((net_str, prefix_str)) = rule_ip_or_cidr.trim().split_once('/') {
        let Ok(net) = net_str.trim().parse::<IpAddr>() else {
            return false;
        };
        let Ok(prefix) = prefix_str.trim().parse::<u8>() else {
            return false;
        };
        match (client, net) {
            (IpAddr::V4(c), IpAddr::V4(n)) if prefix <= 32 => {
                if prefix == 0 {
                    return true;
                }
                let mask = u32::MAX << (32 - prefix);
                (u32::from(c) & mask) == (u32::from(n) & mask)
            }
            (IpAddr::V6(c), IpAddr::V6(n)) if prefix <= 128 => {
                if prefix == 0 {
                    return true;
                }
                let mask = u128::MAX << (128 - prefix);
                (u128::from(c) & mask) == (u128::from(n) & mask)
            }
            _ => false,
        }
    } else {
        rule_ip_or_cidr
            .trim()
            .parse::<IpAddr>()
            .map(|r| r == client)
            .unwrap_or(false)
    }
}

/// Returns `true` if `expires_at` is absent or strictly in the future relative to `now`.
#[must_use]
pub fn is_rule_active(expires_at: Option<OffsetDateTime>, now: OffsetDateTime) -> bool {
    expires_at.is_none_or(|exp| exp > now)
}

/// Validates a feature flag key (`^[a-z0-9][a-z0-9._-]{1,63}$`).
pub fn validate_flag_key(raw: &str) -> Result<String, CoreError> {
    let key = raw.trim().to_ascii_lowercase();
    let len = key.len();
    if !(2..=64).contains(&len) {
        return Err(CoreError::InvalidInput {
            reason: "flag_key must be 2..=64 characters".to_string(),
        });
    }
    let mut chars = key.chars();
    let first = chars.next().unwrap_or(' ');
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(CoreError::InvalidInput {
            reason: "flag_key must start with a lowercase letter or digit".to_string(),
        });
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(CoreError::InvalidInput {
            reason: "flag_key may only contain [a-z0-9._-]".to_string(),
        });
    }
    Ok(key)
}

/// Validates a support ticket subject, description, category, severity, and source.
pub fn validate_support_ticket_fields(
    email: &str,
    subject: &str,
    description: &str,
    category: &str,
    severity: &str,
    source: &str,
) -> Result<(String, String, String, String, String, String), CoreError> {
    let em = email.trim().to_ascii_lowercase();
    if em.len() < 5 || !em.contains('@') || em.chars().any(char::is_whitespace) {
        return Err(CoreError::InvalidInput {
            reason: "valid user_email is required".to_string(),
        });
    }
    let subj = redact_telemetry_text(subject.trim());
    if subj.chars().count() < 3 || subj.chars().count() > MAX_TICKET_SUBJECT_CHARS {
        return Err(CoreError::InvalidInput {
            reason: format!("subject must be 3..={MAX_TICKET_SUBJECT_CHARS} characters"),
        });
    }
    let desc = redact_telemetry_text(description.trim());
    if desc.chars().count() < 5 || desc.chars().count() > MAX_TICKET_DESCRIPTION_CHARS {
        return Err(CoreError::InvalidInput {
            reason: format!("description must be 5..={MAX_TICKET_DESCRIPTION_CHARS} characters"),
        });
    }
    let cat = category.trim().to_ascii_lowercase();
    if !matches!(
        cat.as_str(),
        "complaint" | "bug" | "suggestion" | "billing" | "abuse_report"
    ) {
        return Err(CoreError::InvalidInput {
            reason: "category must be complaint, bug, suggestion, billing, or abuse_report"
                .to_string(),
        });
    }
    let sev = severity.trim().to_ascii_lowercase();
    if !matches!(sev.as_str(), "low" | "normal" | "high" | "urgent") {
        return Err(CoreError::InvalidInput {
            reason: "severity must be low, normal, high, or urgent".to_string(),
        });
    }
    let src = source.trim().to_ascii_lowercase();
    if !matches!(src.as_str(), "cloud" | "site" | "web" | "api") {
        return Err(CoreError::InvalidInput {
            reason: "source must be cloud, site, web, or api".to_string(),
        });
    }
    Ok((em, subj, desc, cat, sev, src))
}

/// Validates targeted notice fields before persistence.
pub fn validate_notice_fields(
    target_scope: &str,
    target_tenant_id: Option<&str>,
    level: &str,
    title: &str,
    message: &str,
) -> Result<(String, Option<String>, String, String, String), CoreError> {
    let scope = target_scope.trim().to_ascii_lowercase();
    if !matches!(
        scope.as_str(),
        "tenant" | "all" | "low_balance" | "suspended"
    ) {
        return Err(CoreError::InvalidInput {
            reason: "target_scope must be tenant, all, low_balance, or suspended".to_string(),
        });
    }
    let tid = target_tenant_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if scope == "tenant" && tid.is_none() {
        return Err(CoreError::InvalidInput {
            reason: "target_tenant_id is required when target_scope='tenant'".to_string(),
        });
    }
    let lvl = level.trim().to_ascii_lowercase();
    if !matches!(lvl.as_str(), "info" | "warning" | "critical" | "success") {
        return Err(CoreError::InvalidInput {
            reason: "level must be info, warning, critical, or success".to_string(),
        });
    }
    let t = title.trim().to_string();
    if t.is_empty() || t.chars().count() > MAX_NOTICE_TITLE_CHARS {
        return Err(CoreError::InvalidInput {
            reason: format!("title must be 1..={MAX_NOTICE_TITLE_CHARS} characters"),
        });
    }
    let m = message.trim().to_string();
    if m.is_empty() || m.chars().count() > MAX_NOTICE_MESSAGE_CHARS {
        return Err(CoreError::InvalidInput {
            reason: format!("message must be 1..={MAX_NOTICE_MESSAGE_CHARS} characters"),
        });
    }
    Ok((scope, tid, lvl, t, m))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportTicketRecord {
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub user_email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    pub source: String,
    pub category: String,
    pub severity: String,
    pub status: String,
    pub subject: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub metadata_json: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub resolved_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorGroupRecord {
    pub fingerprint: String,
    pub source: String,
    pub error_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub title: String,
    pub status: String,
    pub occurrence_count: i64,
    pub affected_tenants_count: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub first_seen_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_notes: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub resolved_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorSampleRecord {
    pub sample_id: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_stack: Option<String>,
    pub context_json: serde_json::Value,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitEventRecord {
    pub event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    pub limit_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<i64>,
    pub http_status: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantRateLimitOverrideRecord {
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpm_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks_override: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_spend_cap_override_nano_usd: Option<i64>,
    #[serde(default)]
    pub bypass_rate_limit: bool,
    pub reason: String,
    pub updated_by: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpAccessRuleRecord {
    pub rule_id: String,
    pub ip_or_cidr: String,
    pub action: String,
    pub reason: String,
    pub created_by: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantFeatureFlagRecord {
    pub tenant_id: String,
    pub flag_key: String,
    pub enabled: bool,
    pub reason: String,
    pub updated_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantNoticeRecord {
    pub notice_id: String,
    pub target_scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tenant_id: Option<String>,
    pub level: String,
    pub title: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_url: Option<String>,
    pub active: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_and_headers_without_destroying_context() {
        let raw = "Upstream failed with sk-ant-api03-secret123456 and orb_abcdef1234567890 plus Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig and api_key=foo_secret_bar&ok=1";
        let clean = redact_telemetry_text(raw);
        assert!(!clean.contains("sk-ant-api03"));
        assert!(!clean.contains("orb_abcdef"));
        assert!(!clean.contains("eyJhbGciOi"));
        assert!(!clean.contains("foo_secret_bar"));
        assert!(clean.contains("[REDACTED]"));
        assert!(clean.contains("&ok=1"));
    }

    #[test]
    fn ip_and_cidr_matching_works_for_ipv4_and_ipv6() {
        assert!(ip_matches_rule("192.168.1.42", "192.168.1.0/24"));
        assert!(!ip_matches_rule("192.168.2.1", "192.168.1.0/24"));
        assert!(ip_matches_rule("10.0.0.5", "10.0.0.5"));
        assert!(ip_matches_rule("2001:db8::42", "2001:db8::/32"));
        assert!(!ip_matches_rule("2001:db9::1", "2001:db8::/32"));
        assert!(validate_ip_or_cidr("203.0.113.0/24").is_ok());
        assert!(validate_ip_or_cidr("203.0.113.0/33").is_err());
    }

    #[test]
    fn error_fingerprint_collapses_dynamic_ids() {
        let a = compute_error_fingerprint(
            "orbitd_api",
            "INTERNAL_ERROR",
            Some("/v1/tasks/550e8400-e29b-41d4-a716-446655440000/cancel"),
            "task 550e8400-e29b-41d4-a716-446655440000 failed after 3 tries",
        );
        let b = compute_error_fingerprint(
            "orbitd_api",
            "internal_error",
            Some("/v1/tasks/11111111-2222-3333-4444-555555555555/cancel"),
            "task 11111111-2222-3333-4444-555555555555 failed after 9 tries",
        );
        assert_eq!(a, b);
    }
}
