//! Kernel-held `SecretVault` (`REQ-SEC-003`).
//!
//! Provider credentials live strictly inside `orbitd` memory, are injected only
//! on outbound requests, and are scrubbed from responses and logs before workers see them.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::RwLock;

use orbit_core::{builtin_provider_presets, ProviderAuthScheme, ProviderSpec};

/// Kernel-only secret store that never prints plaintext secrets in `Debug`.
#[derive(Default)]
pub struct SecretVault {
    secrets: RwLock<HashMap<String, String>>,
    scrub_only: RwLock<HashSet<String>>,
}

impl fmt::Debug for SecretVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.secrets.read().map(|m| m.len()).unwrap_or(0);
        f.debug_struct("SecretVault")
            .field("provider_count", &count)
            .finish()
    }
}

impl SecretVault {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads common provider keys from `orbitd`'s own process environment,
    /// scanning all 24 built-in presets plus `ORBIT_PROVIDER_<ID>_API_KEY`.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_env_all_providers()
    }

    /// Auto-discovers credentials for all 24 built-in provider presets, `ORBIT_LLM_API_KEY`,
    /// and any custom `ORBIT_PROVIDER_<ID>_API_KEY` environment variables.
    #[must_use]
    pub fn from_env_all_providers() -> Self {
        let vault = Self::new();
        if let Ok(val) = std::env::var("ORBIT_LLM_API_KEY") {
            if !val.is_empty() {
                vault.register("default", val);
            }
        }

        for preset in builtin_provider_presets() {
            for env_var in &preset.env_api_key_names {
                if let Ok(val) = std::env::var(env_var) {
                    if !val.is_empty() {
                        vault.register(&preset.provider_id, val);
                        break;
                    }
                }
            }
        }

        for (k, v) in std::env::vars() {
            if v.is_empty() {
                continue;
            }
            if let Some(rest) = k.strip_prefix("ORBIT_PROVIDER_") {
                if let Some(raw_id) = rest.strip_suffix("_API_KEY") {
                    if !raw_id.is_empty() {
                        let pid = raw_id.to_ascii_lowercase();
                        vault.register(&pid, v.clone());
                        if pid.contains('_') {
                            vault.register(pid.replace('_', "-"), v);
                        }
                    }
                }
            }
        }

        // Backwards compatibility: if ORBIT_LLM_API_KEY is unset but NVIDIA_API_KEY is present,
        // also register it as "default" so unprefixed models against ORBIT_LLM_BASE_URL work.
        if vault.get_exact("default").is_none() {
            if let Some(nv) = vault.get_exact("nvidia") {
                vault.register("default", nv);
            }
        }
        if let Ok(mk) = std::env::var("ORBIT_VAULT_MASTER_KEY") {
            let trimmed = mk.trim();
            if !trimmed.is_empty() {
                vault.register_scrub_only(trimmed);
            }
        }
        vault
    }

    /// Registers a secret exclusively for output/log scrubbing (never returned by `get()`).
    pub fn register_scrub_only(&self, secret: impl Into<String>) {
        let s = secret.into();
        if s.len() >= 4 {
            if let Ok(mut guard) = self.scrub_only.write() {
                guard.insert(s);
            }
        }
    }

    /// Registers or updates a provider secret.
    pub fn register(&self, provider: impl Into<String>, secret: impl Into<String>) {
        if let Ok(mut guard) = self.secrets.write() {
            guard.insert(provider.into(), secret.into());
        }
    }

    /// Returns `true` if a credential is explicitly registered for `provider` (no `"default"` fallback).
    #[must_use]
    pub fn has_secret(&self, provider: &str) -> bool {
        self.secrets
            .read()
            .ok()
            .is_some_and(|g| g.contains_key(provider))
    }

    /// Retrieves an exact secret for `provider` without falling back to `"default"`.
    #[must_use]
    pub fn get_exact(&self, provider: &str) -> Option<String> {
        self.secrets.read().ok()?.get(provider).cloned()
    }

    /// Retrieves a secret for outbound header injection (falls back to `"default"`).
    #[must_use]
    pub fn get(&self, provider: &str) -> Option<String> {
        let guard = self.secrets.read().ok()?;
        guard
            .get(provider)
            .or_else(|| guard.get("default"))
            .cloned()
    }

    /// Returns whether `provider` is configured with credentials (or `AuthScheme::None`).
    #[must_use]
    pub fn is_provider_configured(&self, spec: &ProviderSpec) -> bool {
        if !spec.enabled {
            return false;
        }
        match spec.auth_scheme {
            ProviderAuthScheme::None => true,
            ProviderAuthScheme::Bearer | ProviderAuthScheme::ApiKeyHeader { .. } => {
                self.has_secret(&spec.provider_id)
            }
        }
    }

    /// Returns sorted `provider_id`s that are enabled and configured.
    #[must_use]
    pub fn configured_provider_ids(&self, providers: &[ProviderSpec]) -> Vec<String> {
        let mut out: Vec<String> = providers
            .iter()
            .filter(|p| self.is_provider_configured(p))
            .map(|p| p.provider_id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Redacts all registered secrets (longest-first, length >= 4) and boundary-aware,
    /// format-validated secret prefixes from any text returned to workers or written to logs.
    #[must_use]
    pub fn redact(&self, input: &str) -> String {
        let mut out = input.to_string();
        if let Ok(guard) = self.secrets.read() {
            let mut secrets: Vec<&str> = guard
                .values()
                .map(String::as_str)
                .filter(|s| s.len() >= 4)
                .collect();
            secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
            for secret in secrets {
                out = out.replace(secret, "[REDACTED_SECRET]");
            }
        }
        if let Ok(guard) = self.scrub_only.read() {
            let mut secrets: Vec<&str> = guard.iter().map(String::as_str).collect();
            secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
            for secret in secrets {
                out = out.replace(secret, "[REDACTED_SECRET]");
            }
        }
        redact_prefixed_tokens(&out)
    }
}

/// Ordered longest/most-specific prefix first with minimum valid body length.
const SECRET_PREFIX_RULES: &[(&str, usize)] = &[
    // Structured sub-prefixes (min body len >= 6)
    ("sk-svcacct-", 6),
    ("sk-proj-", 6),
    ("sk-live-", 6),
    ("sk-test-", 6),
    ("sk-ant-", 6),
    ("sk-or-", 6),
    ("orb_wt_", 6),
    ("orb_rel_", 6),
    ("orb_live_", 6),
    ("orb_test_", 6),
    ("orb_lic_", 6),
    // Distinct vendor prefixes (min body len >= 10)
    ("nvapi-", 10),
    ("gsk_", 10),
    ("csk-", 10),
    ("pplx-", 10),
    ("AIza", 10),
    ("AKIA", 10),
    ("hf_", 10),
    // Ambiguous short prefixes (min body len >= 16)
    ("sk-", 16),
    ("fw_", 16),
    ("xai-", 16),
    ("orb_", 16),
];

#[inline]
fn is_secret_body_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'
}

#[inline]
fn is_left_token_boundary(s: &str, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    s[..idx]
        .chars()
        .next_back()
        .is_some_and(|prev| !prev.is_ascii_alphanumeric() && prev != '_')
}

fn candidate_token_end(after: &str, min_body_len: usize) -> Option<usize> {
    let mut raw_end = after.len();
    for (byte_idx, ch) in after.char_indices() {
        if !is_secret_body_char(ch) {
            raw_end = byte_idx;
            break;
        }
    }
    // Stop before trailing sentence/punctuation characters ('.', '-')
    let mut trimmed_end = raw_end;
    while trimmed_end > 0 {
        let last = after[..trimmed_end].chars().next_back()?;
        if last == '.' || last == '-' {
            trimmed_end -= last.len_utf8();
        } else {
            break;
        }
    }
    if trimmed_end >= min_body_len {
        Some(trimmed_end)
    } else {
        None
    }
}

fn find_next_secret_span(s: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for &(prefix, min_body_len) in SECRET_PREFIX_RULES {
        let mut search_start = 0usize;
        while let Some(rel_idx) = s[search_start..].find(prefix) {
            let idx = search_start + rel_idx;
            if let Some((b_start, _)) = best {
                if idx >= b_start {
                    break;
                }
            }
            if is_left_token_boundary(s, idx) {
                let body_start = idx + prefix.len();
                if let Some(body_len) = candidate_token_end(&s[body_start..], min_body_len) {
                    let end = body_start + body_len;
                    best = Some((idx, end));
                    break;
                }
            }
            // Advance safely to the next UTF-8 char boundary after `idx`.
            let step = s[idx..].chars().next().map_or(1, char::len_utf8);
            search_start = idx + step;
        }
    }
    best
}

fn redact_prefixed_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some((start, end)) = find_next_secret_span(rest) {
        out.push_str(&rest[..start]);
        out.push_str("[REDACTED_KEY]");
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_prose_and_punctuation_never_corrupted() {
        let vault = SecretVault::new();
        let cases = [
            "prioritize model selection based on task-specific reasoning thresholds",
            "risk-adjusted, disk-backed, flask-api, mask-rcnn, ask-mode, desk-reject, brisk-pace",
            "locale sk-SK and flag sk-dev and label my_orb_state and file_hf_cache",
            "Cost-per-verified-solution — ±0.4% × 2.1× (λ=200) [arxiv:2606.27866] doi:10.1000/xyz \\cite{arxiv_2606_27866}",
        ];
        for case in cases {
            assert_eq!(vault.redact(case), case, "corrupted benign prose: {case}");
        }
    }

    #[test]
    fn positive_real_and_registered_keys_redacted_across_delimiters() {
        let vault = SecretVault::new();
        vault.register("custom", "my-unusual-custom-secret-value-999");
        vault.register("short_sub", "custom-999");

        let samples = [
            "token=sk-proj-abc1234567890xyz",
            "Bearer sk-ant-api03-abcdef123456",
            "\"sk-or-v1-b3aef61a8ad97ce1a50680\"",
            "(nvapi-ce974Zr7_juntqJu7ySkx48)",
            "'gsk_A2sYGqZogVymhOZmOuqJWGdy'",
            "key:orb_wt_abcdef123456;",
            "orb_abcdef1234567890",
            "AIzaSyDummyKeyValue1234567890",
            "AKIAIOSFODNN7EXAMPLE123",
            "hf_abcdefghijklmnopqrstuvwxyz",
            "xai-abcdef1234567890xyz",
            "pplx-abcdef1234567890xyz",
            "fw_abcdef1234567890xyz",
            "csk-abcdef1234567890",
            "auth=my-unusual-custom-secret-value-999.",
        ];
        for s in samples {
            let r = vault.redact(s);
            assert!(
                r.contains("[REDACTED_KEY]") || r.contains("[REDACTED_SECRET]"),
                "failed to redact: {s} -> {r}"
            );
        }

        // Mixed benign prose + real secret on same line
        let mixed = "Use task-specific routing, never leak sk-proj-abc1234567890.";
        assert_eq!(
            vault.redact(mixed),
            "Use task-specific routing, never leak [REDACTED_KEY]."
        );
    }
}
