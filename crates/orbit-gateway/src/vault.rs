//! Kernel-held `SecretVault` (`REQ-SEC-003`).
//!
//! Provider credentials live strictly inside `orbitd` memory, are injected only
//! on outbound requests, and are scrubbed from responses and logs before workers see them.

use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

use orbit_core::{builtin_provider_presets, ProviderAuthScheme, ProviderSpec};

/// Kernel-only secret store that never prints plaintext secrets in `Debug`.
#[derive(Default)]
pub struct SecretVault {
    secrets: RwLock<HashMap<String, String>>,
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
        vault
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

    /// Redacts all registered secrets (length >= 4) and common key prefixes (`sk-`, `sk-ant-`,
    /// `nvapi-`, `sk-or-`, `gsk_`, `csk-`, `fw_`, `pplx-`, `hf_`, `xai-`, `AIza`, `AKIA`, `orb_`)
    /// from any text returned to workers or written to logs.
    #[must_use]
    pub fn redact(&self, input: &str) -> String {
        let mut out = input.to_string();
        if let Ok(guard) = self.secrets.read() {
            for secret in guard.values() {
                if secret.len() >= 4 {
                    out = out.replace(secret, "[REDACTED_SECRET]");
                }
            }
        }
        redact_prefixed_tokens(&out)
    }
}

fn redact_prefixed_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_secret_prefix(rest) {
        out.push_str(&rest[..pos]);
        out.push_str("[REDACTED_KEY]");
        let after = &rest[pos..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn find_secret_prefix(s: &str) -> Option<usize> {
    let prefixes = [
        "sk-ant-", "nvapi-", "sk-or-", "orb_", "gsk_", "csk-", "fw_", "pplx-", "hf_", "xai-",
        "sk-", "AIza", "AKIA",
    ];
    let mut best: Option<usize> = None;
    for p in prefixes {
        if let Some(idx) = s.find(p) {
            let after = &s[idx + p.len()..];
            let token_len = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .count();
            if token_len >= 8 {
                best = Some(best.map_or(idx, |b| b.min(idx)));
            }
        }
    }
    best
}
