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
pub const MAX_CMS_CONTENT_BYTES: usize = 32 * 1024;
pub const MAX_CMS_EXTRA_COPY_KEYS: usize = 40;
pub const MAX_MEDIA_UPLOAD_BYTES: usize = 2 * 1024 * 1024; // 2 MiB decoded

/// Normalizes and validates a promo/coupon code (`A-Z0-9_-`, 3..=40 chars).
pub fn normalize_coupon_code(raw: &str) -> Result<String, CoreError> {
    let code = raw.trim().to_ascii_uppercase();
    let len = code.len();
    if !(3..=40).contains(&len) {
        return Err(CoreError::InvalidInput {
            reason: "coupon code must be 3..=40 characters".to_string(),
        });
    }
    if !code
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    {
        return Err(CoreError::InvalidInput {
            reason: "coupon code may only contain A-Z, 0-9, '_' or '-'".to_string(),
        });
    }
    Ok(code)
}

/// Validates coupon parameters before persistence.
#[allow(clippy::too_many_arguments)]
pub fn validate_coupon_spec(
    code: &str,
    kind: &str,
    credit_amount_nano_usd: i64,
    bonus_bps: i32,
    discount_bps: i32,
    min_topup_nano_usd: i64,
    max_redemptions: Option<i64>,
    per_tenant_limit: i64,
    starts_at: Option<OffsetDateTime>,
    expires_at: Option<OffsetDateTime>,
) -> Result<(String, String), CoreError> {
    let norm_code = normalize_coupon_code(code)?;
    let norm_kind = kind.trim().to_ascii_lowercase();
    match norm_kind.as_str() {
        "fixed_credit" => {
            if credit_amount_nano_usd <= 0 {
                return Err(CoreError::InvalidInput {
                    reason: "fixed_credit coupon requires credit_amount_nano_usd > 0".to_string(),
                });
            }
        }
        "topup_bonus_bps" => {
            if !(1..=10_000).contains(&bonus_bps) {
                return Err(CoreError::InvalidInput {
                    reason: "topup_bonus_bps coupon requires bonus_bps in 1..=10000".to_string(),
                });
            }
        }
        "checkout_discount_bps" => {
            if !(1..=9_000).contains(&discount_bps) {
                return Err(CoreError::InvalidInput {
                    reason: "checkout_discount_bps coupon requires discount_bps in 1..=9000"
                        .to_string(),
                });
            }
        }
        _ => {
            return Err(CoreError::InvalidInput {
                reason:
                    "coupon kind must be fixed_credit, topup_bonus_bps, or checkout_discount_bps"
                        .to_string(),
            });
        }
    }
    if min_topup_nano_usd < 0 {
        return Err(CoreError::InvalidInput {
            reason: "min_topup_nano_usd must be non-negative".to_string(),
        });
    }
    if let Some(max_r) = max_redemptions {
        if max_r < 1 {
            return Err(CoreError::InvalidInput {
                reason: "max_redemptions must be >= 1 when specified".to_string(),
            });
        }
    }
    if per_tenant_limit < 1 {
        return Err(CoreError::InvalidInput {
            reason: "per_tenant_limit must be >= 1".to_string(),
        });
    }
    if let (Some(s), Some(e)) = (starts_at, expires_at) {
        if e <= s {
            return Err(CoreError::InvalidInput {
                reason: "expires_at must be strictly after starts_at".to_string(),
            });
        }
    }
    Ok((norm_code, norm_kind))
}

/// Computes coupon benefit preview in `NanoUsd` without mutating state.
#[must_use]
pub fn compute_coupon_benefit_nano_usd(
    coupon: &CouponRecord,
    topup_amount_nano_usd: i64,
) -> (i64, i64) {
    match coupon.kind.as_str() {
        "fixed_credit" => (coupon.credit_amount_nano_usd.max(0), 0),
        "topup_bonus_bps" => {
            let bonus = (topup_amount_nano_usd.max(0) as i128 * coupon.bonus_bps.max(0) as i128
                / 10_000i128) as i64;
            (bonus, 0)
        }
        "checkout_discount_bps" => {
            let disc = (topup_amount_nano_usd.max(0) as i128 * coupon.discount_bps.max(0) as i128
                / 10_000i128) as i64;
            (0, disc)
        }
        _ => (0, 0),
    }
}

/// Strictly validates CMS URLs: allows `https://...` or single-slash root-relative `/...`
/// (and `http://127.0.0.1` / `http://localhost` only when `allow_loopback` is true).
pub fn validate_safe_cms_url(raw: &str, allow_loopback: bool) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 2_048 {
        return Err(CoreError::InvalidInput {
            reason: "URL exceeds 2048 characters".to_string(),
        });
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '\''))
    {
        return Err(CoreError::InvalidInput {
            reason: "URL contains unsafe characters".to_string(),
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("file:")
        || trimmed.starts_with("//")
    {
        return Err(CoreError::InvalidInput {
            reason: "unsafe URL scheme or protocol-relative URL rejected".to_string(),
        });
    }
    if trimmed.starts_with('/') {
        return Ok(trimmed.to_string());
    }
    if lower.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if allow_loopback
        && (lower.starts_with("http://127.0.0.1") || lower.starts_with("http://localhost"))
    {
        return Ok(trimmed.to_string());
    }
    Err(CoreError::InvalidInput {
        reason: "URL must start with https:// or single-slash root-relative /".to_string(),
    })
}

/// Strictly validates `#RRGGBB` hex colors.
pub fn validate_hex_color(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].chars().all(|c| c.is_ascii_hexdigit())
    {
        Ok(trimmed.to_ascii_lowercase())
    } else {
        Err(CoreError::InvalidInput {
            reason: "theme_accent_hex must be a strict #RRGGBB hex color".to_string(),
        })
    }
}

/// Validates CMS content JSON: max 32 KiB, safe hex accent, safe URLs on all `*_url` and
/// `image_overrides` entries, and max 40 `extra_copy` keys.
pub fn validate_cms_content(
    content: &serde_json::Value,
    allow_loopback: bool,
) -> Result<(), CoreError> {
    let Some(obj) = content.as_object() else {
        return Err(CoreError::InvalidInput {
            reason: "CMS content must be a JSON object".to_string(),
        });
    };
    let encoded = serde_json::to_vec(content).map_err(|e| CoreError::InvalidInput {
        reason: format!("invalid CMS JSON: {e}"),
    })?;
    if encoded.len() > MAX_CMS_CONTENT_BYTES {
        return Err(CoreError::InvalidInput {
            reason: format!("CMS content exceeds {MAX_CMS_CONTENT_BYTES} bytes"),
        });
    }
    if let Some(hex_val) = obj.get("theme_accent_hex") {
        if let Some(s) = hex_val.as_str() {
            if !s.trim().is_empty() {
                validate_hex_color(s)?;
            }
        } else {
            return Err(CoreError::InvalidInput {
                reason: "theme_accent_hex must be a string".to_string(),
            });
        }
    }
    for (k, v) in obj {
        if k.ends_with("_url") {
            if let Some(s) = v.as_str() {
                validate_safe_cms_url(s, allow_loopback)?;
            }
        }
    }
    if let Some(img_val) = obj.get("image_overrides") {
        let Some(img_map) = img_val.as_object() else {
            return Err(CoreError::InvalidInput {
                reason: "image_overrides must be an object".to_string(),
            });
        };
        if img_map.len() > MAX_CMS_EXTRA_COPY_KEYS {
            return Err(CoreError::InvalidInput {
                reason: "too many image_overrides entries".to_string(),
            });
        }
        for (_, v) in img_map {
            let Some(s) = v.as_str() else {
                return Err(CoreError::InvalidInput {
                    reason: "image_overrides values must be strings".to_string(),
                });
            };
            validate_safe_cms_url(s, allow_loopback)?;
        }
    }
    if let Some(extra_val) = obj.get("extra_copy") {
        let Some(extra_map) = extra_val.as_object() else {
            return Err(CoreError::InvalidInput {
                reason: "extra_copy must be an object".to_string(),
            });
        };
        if extra_map.len() > MAX_CMS_EXTRA_COPY_KEYS {
            return Err(CoreError::InvalidInput {
                reason: format!("extra_copy exceeds {MAX_CMS_EXTRA_COPY_KEYS} keys"),
            });
        }
    }
    Ok(())
}

/// Detects safe raster image MIME type strictly from real file magic bytes.
/// Rejects SVG, HTML, executables, and arbitrary content to prevent stored XSS.
#[must_use]
pub fn detect_safe_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    None
}

/// RFC-4180 CSV cell escaping with spreadsheet formula-injection neutralization.
#[must_use]
pub fn csv_escape_cell(raw: &str) -> String {
    let mut s = raw.to_string();
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        s.insert(0, '\'');
    }
    if s.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponRecord {
    pub coupon_id: String,
    pub code: String,
    pub description: String,
    pub kind: String,
    pub credit_amount_nano_usd: i64,
    pub bonus_bps: i32,
    pub discount_bps: i32,
    pub min_topup_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_redemptions: Option<i64>,
    pub redeemed_count: i64,
    pub per_tenant_limit: i64,
    pub first_time_only: bool,
    pub allowed_tenant_ids: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub starts_at: Option<OffsetDateTime>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub expires_at: Option<OffsetDateTime>,
    pub active: bool,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponRedemptionRecord {
    pub redemption_id: String,
    pub coupon_id: String,
    pub code: String,
    pub tenant_id: String,
    pub kind: String,
    pub credited_nano_usd: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_to_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_entry_id: Option<String>,
    pub redeemed_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub redeemed_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteCmsRevisionRecord {
    pub revision_id: String,
    pub version_seq: i64,
    pub status: String,
    pub content_json: serde_json::Value,
    pub change_note: String,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub published_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteMediaAssetRecord {
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_key: Option<String>,
    pub alt_text: String,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256: String,
    pub storage_key: String,
    pub uploaded_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusIncidentRecord {
    pub incident_id: String,
    pub title: String,
    pub message: String,
    pub severity: String,
    pub status: String,
    pub is_maintenance: bool,
    pub affected_components: Vec<String>,
    pub updates: Vec<serde_json::Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub scheduled_start_at: Option<OffsetDateTime>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub scheduled_end_at: Option<OffsetDateTime>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub resolved_at: Option<OffsetDateTime>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangelogEntryRecord {
    pub entry_id: String,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_tag: Option<String>,
    pub title: String,
    pub category: String,
    pub summary_md: String,
    pub published: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub published_at: Option<OffsetDateTime>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditPackRecord {
    pub pack_id: String,
    pub currency: String,
    pub label: String,
    pub amount_minor: i64,
    pub credit_value_nano_usd: i64,
    pub bonus_bps: i32,
    pub badge_text: String,
    pub sort_order: i32,
    pub active: bool,
    pub updated_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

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
    // Maintain next known match position per key so scanning is strictly linear O(n * k).
    let mut next_pos: [Option<usize>; 8] = std::array::from_fn(|i| lower.find(keys[i]));
    while cursor < input.len() {
        let mut best: Option<(usize, usize)> = None;
        for i in 0..keys.len() {
            if let Some(p) = next_pos[i] {
                if p < cursor {
                    next_pos[i] = lower[cursor..].find(keys[i]).map(|rel| cursor + rel);
                }
            }
            if let Some(p) = next_pos[i] {
                if best.is_none_or(|(bp, _)| p < bp) {
                    best = Some((p, i));
                }
            }
        }
        let Some((pos, idx)) = best else {
            out.push_str(&input[cursor..]);
            break;
        };
        let key = keys[idx];
        let after_eq = pos + key.len();
        out.push_str(&input[cursor..after_eq]);

        // Advance past optional horizontal whitespace after '='
        let ws_len = input[after_eq..]
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .map(char::len_utf8)
            .sum::<usize>();
        let val_start = after_eq + ws_len;
        if ws_len > 0 {
            out.push_str(&input[after_eq..val_start]);
        }

        let mut chars = input[val_start..].char_indices();
        if let Some((_, quote @ ('"' | '\''))) = chars.next() {
            out.push(quote);
            let mut end_rel = input[val_start..].len();
            let mut escaped = false;
            for (rel, ch) in chars {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                    continue;
                }
                if ch == quote {
                    end_rel = rel + ch.len_utf8();
                    break;
                }
            }
            out.push_str("[REDACTED]");
            out.push(quote);
            cursor = val_start + end_rel;
        } else {
            let val_len = input[val_start..]
                .chars()
                .take_while(|&c| {
                    !matches!(c, '&' | ' ' | '\n' | '\r' | '\t' | ',' | ';' | '"' | '\'')
                })
                .map(char::len_utf8)
                .sum::<usize>();
            out.push_str("[REDACTED]");
            cursor = val_start + val_len;
        }
        next_pos[idx] = if cursor < lower.len() {
            lower[cursor..].find(key).map(|rel| cursor + rel)
        } else {
            None
        };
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

    #[test]
    fn coupon_validation_and_normalization() {
        assert_eq!(
            normalize_coupon_code("  pilot_2027-a ").unwrap(),
            "PILOT_2027-A"
        );
        assert!(normalize_coupon_code("ab").is_err());
        assert!(normalize_coupon_code("bad code!").is_err());
        assert!(validate_coupon_spec(
            "WELCOME5",
            "fixed_credit",
            5_000_000_000,
            0,
            0,
            0,
            Some(10),
            1,
            None,
            None
        )
        .is_ok());
        assert!(validate_coupon_spec(
            "BADBONUS",
            "topup_bonus_bps",
            0,
            15_000,
            0,
            0,
            None,
            1,
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn cms_url_and_hex_color_validation_blocks_xss() {
        assert!(validate_safe_cms_url("https://orbitkernel.dev/hero.png", false).is_ok());
        assert!(validate_safe_cms_url("/api/public/media/med_123", false).is_ok());
        assert!(validate_safe_cms_url("javascript:alert(1)", false).is_err());
        assert!(validate_safe_cms_url("data:image/svg+xml,<svg>", false).is_err());
        assert!(validate_safe_cms_url("//evil.example/x.png", false).is_err());
        assert!(validate_safe_cms_url("http://127.0.0.1:8080/x.png", false).is_err());
        assert!(validate_safe_cms_url("http://127.0.0.1:8080/x.png", true).is_ok());
        assert_eq!(validate_hex_color("#0A84FF").unwrap(), "#0a84ff");
        assert!(validate_hex_color("red").is_err());
    }

    #[test]
    fn image_magic_bytes_accepts_raster_and_rejects_svg() {
        assert_eq!(
            detect_safe_image_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0]),
            Some("image/png")
        );
        assert_eq!(
            detect_safe_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(
            detect_safe_image_mime(b"RIFF1234WEBP...."),
            Some("image/webp")
        );
        assert_eq!(detect_safe_image_mime(b"GIF89a\x01\x00"), Some("image/gif"));
        assert_eq!(detect_safe_image_mime(b"<svg onload=alert(1)>"), None);
    }

    #[test]
    fn csv_escape_neutralizes_formula_injection() {
        assert_eq!(csv_escape_cell("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(csv_escape_cell("+cmd"), "'+cmd");
        assert_eq!(
            csv_escape_cell("hello, \"world\""),
            "\"hello, \"\"world\"\"\""
        );
    }

    #[test]
    fn redact_query_or_kv_handles_quoted_values_and_large_input_linearly() {
        let s = redact_query_or_kv_secrets(
            r#"password="super-secret-value" token='abc123' api_key= rawval"#,
        );
        assert!(!s.contains("super-secret-value"), "got: {s}");
        assert!(!s.contains("abc123"), "got: {s}");
        assert!(!s.contains("rawval"), "got: {s}");
        assert!(s.contains(r#"password="[REDACTED]""#), "got: {s}");

        // Adversarial repeated keys (32 KiB) must finish fast in linear time.
        let big = "token=a&".repeat(4096);
        let redacted = redact_query_or_kv_secrets(&big);
        assert!(!redacted.contains("token=a&"));
    }
}
