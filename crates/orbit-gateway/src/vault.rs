//! Kernel-held `SecretVault` (`REQ-SEC-003`).
//!
//! Provider credentials live strictly inside `orbitd` memory, are injected only
//! on outbound requests, and are scrubbed from responses and logs before workers see them.

use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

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

    /// Loads common provider keys from `orbitd`'s own process environment.
    #[must_use]
    pub fn from_env() -> Self {
        let vault = Self::new();
        for (env_var, provider) in [
            ("ORBIT_LLM_API_KEY", "default"),
            ("OPENAI_API_KEY", "openai"),
            ("ANTHROPIC_API_KEY", "anthropic"),
            ("GEMINI_API_KEY", "gemini"),
            ("NVIDIA_API_KEY", "nvidia"),
        ] {
            if let Ok(val) = std::env::var(env_var) {
                if !val.is_empty() {
                    vault.register(provider, val);
                }
            }
        }
        // If ORBIT_LLM_API_KEY is unset but NVIDIA_API_KEY is present, also set it as "default"
        // so models registered with arbitrary provider labels can still authenticate out-of-band.
        if vault.get("default").is_none() {
            if let Some(nv) = vault.get("nvidia") {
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

    /// Retrieves a secret for outbound header injection (falls back to `"default"`).
    #[must_use]
    pub fn get(&self, provider: &str) -> Option<String> {
        let guard = self.secrets.read().ok()?;
        guard
            .get(provider)
            .or_else(|| guard.get("default"))
            .cloned()
    }

    /// Redacts all registered secrets (length >= 4) and common key prefixes (`sk-`, `AIza`)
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
    let prefixes = ["sk-ant-", "nvapi-", "orb_", "sk-", "AIza", "AKIA"];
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
