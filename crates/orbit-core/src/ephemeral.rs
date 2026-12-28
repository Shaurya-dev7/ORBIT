//! RAM-only ephemeral provider key pass-through domain types (`orbit-core`, zero I/O).
//!
//! Developers can optionally supply provider API keys per request via:
//! - `X-Orbit-Provider-Key` (single default key)
//! - `X-Orbit-Provider` (explicit provider slug)
//! - `X-Orbit-Provider-Keys` (flat JSON object `{ "<provider>": "<key>" }`, max 8 entries)
//!
//! Secrets are never formatted by `Debug`, never echoed in error messages, and overwritten
//! with zeroes on `Drop` using safe Rust + `std::hint::black_box`.

use std::collections::BTreeMap;
use std::fmt;

/// Maximum byte length of a single ephemeral provider API key.
pub const MAX_EPHEMERAL_KEY_BYTES: usize = 512;

/// Maximum byte length of the `X-Orbit-Provider-Keys` JSON header.
pub const MAX_EPHEMERAL_KEYS_HEADER_BYTES: usize = 4096;

/// Maximum number of provider entries permitted in `X-Orbit-Provider-Keys`.
pub const MAX_EPHEMERAL_KEY_ENTRIES: usize = 8;

/// Maximum length of a normalized provider slug.
pub const MAX_PROVIDER_SLUG_LEN: usize = 32;

/// RAM-only secret wrapper that always redacts in `Debug` and zeroes bytes on `Drop`.
#[derive(Clone, PartialEq, Eq)]
pub struct EphemeralSecret {
    bytes: Vec<u8>,
}

impl EphemeralSecret {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        let s: String = raw.into();
        Self {
            bytes: s.into_bytes(),
        }
    }

    /// Exposes the secret strictly for in-memory outbound Authorization header construction.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl fmt::Debug for EphemeralSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Drop for EphemeralSecret {
    fn drop(&mut self) {
        self.bytes.fill(0);
        std::hint::black_box(self.bytes.as_slice());
        self.bytes.clear();
    }
}

/// Validated per-request ephemeral provider credentials (never persisted).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EphemeralProviderKeys {
    pub default_key: Option<EphemeralSecret>,
    pub explicit_provider: Option<String>,
    pub provider_keys: BTreeMap<String, EphemeralSecret>,
}

impl fmt::Debug for EphemeralProviderKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let providers: Vec<&str> = self.provider_keys.keys().map(String::as_str).collect();
        f.debug_struct("EphemeralProviderKeys")
            .field(
                "default_key",
                &self.default_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("explicit_provider", &self.explicit_provider)
            .field("provider_keys", &providers)
            .finish()
    }
}

impl EphemeralProviderKeys {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.default_key.is_none() && self.provider_keys.is_empty()
    }

    /// Returns all raw secret values for request-scoped error/log redaction.
    /// Never persist or log the returned strings.
    #[must_use]
    pub fn secret_values(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.provider_keys.len() + 1);
        if let Some(ref k) = self.default_key {
            let s = k.expose_secret();
            if !s.is_empty() {
                out.push(s);
            }
        }
        for k in self.provider_keys.values() {
            let s = k.expose_secret();
            if !s.is_empty() {
                out.push(s);
            }
        }
        out
    }

    /// Resolves the ephemeral key to use for a specific provider slug `provider`.
    /// `provider_keys` wins first; otherwise `default_key` applies when `explicit_provider`
    /// is unset or matches `provider`.
    #[must_use]
    pub fn key_for_provider(&self, provider: &str) -> Option<&EphemeralSecret> {
        let p = provider.trim().to_ascii_lowercase();
        if let Some(k) = self.provider_keys.get(&p) {
            return Some(k);
        }
        if let Some(ref def) = self.default_key {
            match self.explicit_provider.as_deref() {
                None => return Some(def),
                Some(exp) if exp == p => return Some(def),
                Some(_) => {}
            }
        }
        None
    }

    /// Lists all distinct provider slugs that have an ephemeral key available (sorted).
    #[must_use]
    pub fn available_providers(&self) -> Vec<String> {
        let mut out: Vec<String> = self.provider_keys.keys().cloned().collect();
        if self.default_key.is_some() {
            if let Some(ref exp) = self.explicit_provider {
                if !out.contains(exp) {
                    out.push(exp.clone());
                    out.sort();
                }
            }
        }
        out
    }

    /// Label recorded in response header `X-Orbit-Selected-Key-Name` and run metadata.
    /// Never includes any raw secret or suffix.
    #[must_use]
    pub fn display_label(provider: &str) -> String {
        format!("ephemeral:{}", provider.trim().to_ascii_lowercase())
    }
}

/// Fail-closed validation & governance errors for ephemeral provider keys.
/// Error messages NEVER echo raw header values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EphemeralKeyError {
    #[error("Invalid X-Orbit-Provider-Key or X-Orbit-Provider header (must be non-empty, <=512 bytes, no control characters, and provider slug [a-z0-9_-]{{1,32}}).")]
    InvalidKey,
    #[error("Invalid X-Orbit-Provider-Keys header (must be a flat JSON object of <=8 provider slugs to non-empty strings, <=4096 bytes total).")]
    InvalidKeyMap,
    #[error("Specify a concrete model (e.g. gpt-4o-mini, openrouter/free) or pass X-Orbit-Provider: <provider> when using X-Orbit-Provider-Key with model: auto.")]
    ProviderRequired,
    #[error("This project enforces pinned Vault provider keys and disallows ephemeral X-Orbit-Provider-Key pass-through.")]
    DisallowedByPinning,
}

impl EphemeralKeyError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidKey => "INVALID_EPHEMERAL_PROVIDER_KEY",
            Self::InvalidKeyMap => "INVALID_EPHEMERAL_PROVIDER_KEYS",
            Self::ProviderRequired => "EPHEMERAL_PROVIDER_REQUIRED",
            Self::DisallowedByPinning => "EPHEMERAL_KEY_DISALLOWED_BY_PINNING",
        }
    }

    #[must_use]
    pub const fn status_code(&self) -> u16 {
        match self {
            Self::InvalidKey | Self::InvalidKeyMap | Self::ProviderRequired => 400,
            Self::DisallowedByPinning => 403,
        }
    }

    #[must_use]
    pub const fn should_failover(&self) -> bool {
        false
    }
}

/// Validates and normalizes an ephemeral provider slug (`[a-z0-9_-]{1,32}`).
pub fn normalize_ephemeral_provider_slug(raw: &str) -> Result<String, EphemeralKeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PROVIDER_SLUG_LEN
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(EphemeralKeyError::InvalidKey);
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_secret_str(raw: &str) -> Result<EphemeralSecret, EphemeralKeyError> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(EphemeralKeyError::InvalidKey);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EPHEMERAL_KEY_BYTES {
        return Err(EphemeralKeyError::InvalidKey);
    }
    Ok(EphemeralSecret::new(trimmed.to_string()))
}

/// Parses and validates the optional ephemeral provider key HTTP headers.
/// Returns `Ok(None)` when none of the ephemeral key headers were supplied.
pub fn parse_ephemeral_provider_keys(
    raw_default_key: Option<&str>,
    raw_explicit_provider: Option<&str>,
    raw_provider_keys_json: Option<&str>,
) -> Result<Option<EphemeralProviderKeys>, EphemeralKeyError> {
    if raw_default_key.is_none()
        && raw_explicit_provider.is_none()
        && raw_provider_keys_json.is_none()
    {
        return Ok(None);
    }

    let explicit_provider = match raw_explicit_provider {
        Some(raw) => {
            if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Err(EphemeralKeyError::InvalidKey);
            }
            Some(normalize_ephemeral_provider_slug(raw)?)
        }
        None => None,
    };

    let mut provider_keys: BTreeMap<String, EphemeralSecret> = BTreeMap::new();
    if let Some(raw_json) = raw_provider_keys_json {
        if raw_json.len() > MAX_EPHEMERAL_KEYS_HEADER_BYTES
            || raw_json.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(EphemeralKeyError::InvalidKeyMap);
        }
        let parsed: serde_json::Value =
            serde_json::from_str(raw_json).map_err(|_| EphemeralKeyError::InvalidKeyMap)?;
        let Some(obj) = parsed.as_object() else {
            return Err(EphemeralKeyError::InvalidKeyMap);
        };
        if obj.is_empty() || obj.len() > MAX_EPHEMERAL_KEY_ENTRIES {
            return Err(EphemeralKeyError::InvalidKeyMap);
        }
        for (raw_slug, val) in obj {
            let slug = normalize_ephemeral_provider_slug(raw_slug)
                .map_err(|_| EphemeralKeyError::InvalidKeyMap)?;
            let Some(val_str) = val.as_str() else {
                return Err(EphemeralKeyError::InvalidKeyMap);
            };
            let secret =
                validate_secret_str(val_str).map_err(|_| EphemeralKeyError::InvalidKeyMap)?;
            provider_keys.insert(slug, secret);
        }
    }

    let default_key = match raw_default_key {
        Some(raw) => Some(validate_secret_str(raw)?),
        None => None,
    };

    // Merge rule: if both X-Orbit-Provider-Keys and X-Orbit-Provider-Key + X-Orbit-Provider
    // target the same provider, X-Orbit-Provider-Key wins for that provider.
    if let (Some(ref exp), Some(ref def)) = (&explicit_provider, &default_key) {
        provider_keys.insert(exp.clone(), def.clone());
    }

    if default_key.is_none() && provider_keys.is_empty() {
        // Only X-Orbit-Provider was sent with no key — ignore cleanly as no ephemeral key.
        return Ok(None);
    }

    Ok(Some(EphemeralProviderKeys {
        default_key,
        explicit_provider,
        provider_keys,
    }))
}

/// Resolution outcome for an ephemeral key check against project governance and model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EphemeralRouteDecision {
    /// No ephemeral key applies (use Vault keys as usual).
    NotApplicable,
    /// Use the ephemeral key for the resolved provider slug.
    UseProvider(String),
    /// For `model == "auto"` with a JSON map, route strictly across these providers.
    RouteAcrossProviders(Vec<String>),
}

/// Evaluates pinning governance, named Vault alias protection, and `model: "auto"` ambiguity.
pub fn evaluate_ephemeral_key_policy(
    ephemeral: &EphemeralProviderKeys,
    raw_model: &str,
    resolved_provider: Option<&str>,
    has_pinned_vault_keys: bool,
    allow_model_override: bool,
) -> Result<EphemeralRouteDecision, EphemeralKeyError> {
    if ephemeral.is_empty() {
        return Ok(EphemeralRouteDecision::NotApplicable);
    }
    // 1. Governance / Pinning check FIRST.
    if has_pinned_vault_keys && !allow_model_override {
        return Err(EphemeralKeyError::DisallowedByPinning);
    }
    let trimmed_model = raw_model.trim();
    // 2. Named Vault alias (@<alias>/<model>) explicitly targets a saved Vault key.
    if trimmed_model.starts_with('@') {
        return Ok(EphemeralRouteDecision::NotApplicable);
    }
    // 3. `model == "auto"` ambiguity guard.
    if trimmed_model.eq_ignore_ascii_case("auto") {
        if let Some(ref exp) = ephemeral.explicit_provider {
            if ephemeral.key_for_provider(exp).is_some() {
                return Ok(EphemeralRouteDecision::UseProvider(exp.clone()));
            }
        }
        let avail = ephemeral.available_providers();
        if !avail.is_empty() {
            return Ok(EphemeralRouteDecision::RouteAcrossProviders(avail));
        }
        return Err(EphemeralKeyError::ProviderRequired);
    }
    // 4. Concrete model or explicit X-Orbit-Provider.
    if let Some(p) = resolved_provider {
        let p_norm = p.trim().to_ascii_lowercase();
        if ephemeral.key_for_provider(&p_norm).is_some() {
            return Ok(EphemeralRouteDecision::UseProvider(p_norm));
        }
    } else if let Some(ref exp) = ephemeral.explicit_provider {
        if ephemeral.key_for_provider(exp).is_some() {
            return Ok(EphemeralRouteDecision::UseProvider(exp.clone()));
        }
    }
    Ok(EphemeralRouteDecision::NotApplicable)
}

/// Scrubs all supplied ephemeral secret strings from `text` (longest-first to prevent
/// partial suffix leaks when one secret is a prefix of another).
#[must_use]
pub fn redact_ephemeral_secrets(text: &str, secrets: &[&str]) -> String {
    let mut non_empty: Vec<&str> = secrets.iter().copied().filter(|s| !s.is_empty()).collect();
    if non_empty.is_empty() || !non_empty.iter().any(|s| text.contains(s)) {
        return text.to_string();
    }
    non_empty.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_string();
    for secret in non_empty {
        if out.contains(secret) {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_drop_never_leak_secret() {
        let raw = "sk-test-ephemeral-super-secret-value-12345";
        let secret = EphemeralSecret::new(raw);
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert!(!format!("{secret:?}").contains(raw));

        let keys = parse_ephemeral_provider_keys(Some(raw), Some("OpenAI"), None)
            .unwrap()
            .unwrap();
        let dbg = format!("{keys:?}");
        assert!(!dbg.contains(raw));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("openai"));
    }

    #[test]
    fn merge_precedence_and_validation_rejects_bad_inputs() {
        let merged = parse_ephemeral_provider_keys(
            Some("sk-override-openai"),
            Some("openai"),
            Some(r#"{"openai":"sk-old-openai","openrouter":"sk-or-test"}"#),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            merged.key_for_provider("openai").unwrap().expose_secret(),
            "sk-override-openai"
        );
        assert_eq!(
            merged
                .key_for_provider("openrouter")
                .unwrap()
                .expose_secret(),
            "sk-or-test"
        );

        // Malformed JSON must never echo secret
        let bad_json = "sk-secret-value-never-echo";
        let err = parse_ephemeral_provider_keys(None, None, Some(bad_json)).unwrap_err();
        assert_eq!(err.code(), "INVALID_EPHEMERAL_PROVIDER_KEYS");
        assert_eq!(err.status_code(), 400);
        assert!(!err.should_failover());
        assert!(!err.to_string().contains(bad_json));

        // CRLF injection rejected
        let crlf =
            parse_ephemeral_provider_keys(Some("sk-abc\r\nX-Injected: 1"), None, None).unwrap_err();
        assert_eq!(crlf.code(), "INVALID_EPHEMERAL_PROVIDER_KEY");

        // > 512 byte single key rejected
        let long_key = "k".repeat(513);
        assert_eq!(
            parse_ephemeral_provider_keys(Some(&long_key), None, None)
                .unwrap_err()
                .code(),
            "INVALID_EPHEMERAL_PROVIDER_KEY"
        );

        // > 8 provider entries rejected
        let too_many = (0..9)
            .map(|i| format!(r#""p{i}":"sk-{i}""#))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            parse_ephemeral_provider_keys(None, None, Some(&format!("{{{too_many}}}")))
                .unwrap_err()
                .code(),
            "INVALID_EPHEMERAL_PROVIDER_KEYS"
        );

        // > 4096 byte header rejected
        let huge = format!(r#"{{"openai":"{}"}}"#, "a".repeat(4090));
        assert_eq!(
            parse_ephemeral_provider_keys(None, None, Some(&huge))
                .unwrap_err()
                .code(),
            "INVALID_EPHEMERAL_PROVIDER_KEYS"
        );
    }

    #[test]
    fn policy_enforces_pinning_alias_and_auto_ambiguity() {
        let def_only = parse_ephemeral_provider_keys(Some("sk-def"), None, None)
            .unwrap()
            .unwrap();
        // Pinning blocks ephemeral when allow_model_override == false
        let err =
            evaluate_ephemeral_key_policy(&def_only, "gpt-4o-mini", Some("openai"), true, false)
                .unwrap_err();
        assert_eq!(err.code(), "EPHEMERAL_KEY_DISALLOWED_BY_PINNING");
        assert_eq!(err.status_code(), 403);
        assert!(!err.should_failover());

        // Named Vault alias @work/gpt-4o-mini is never spoofed
        assert_eq!(
            evaluate_ephemeral_key_policy(
                &def_only,
                "@work/gpt-4o-mini",
                Some("openai"),
                false,
                true
            )
            .unwrap(),
            EphemeralRouteDecision::NotApplicable
        );

        // model: auto without explicit provider fails fast 400
        let ambig =
            evaluate_ephemeral_key_policy(&def_only, "auto", None, false, true).unwrap_err();
        assert_eq!(ambig.code(), "EPHEMERAL_PROVIDER_REQUIRED");
        assert_eq!(ambig.status_code(), 400);

        // Multi-key JSON map with model: auto routes strictly across provided providers
        let multi = parse_ephemeral_provider_keys(
            None,
            None,
            Some(r#"{"openrouter":"sk-or-1","nvidia":"nvapi-1"}"#),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            evaluate_ephemeral_key_policy(&multi, "auto", None, false, true).unwrap(),
            EphemeralRouteDecision::RouteAcrossProviders(vec![
                "nvidia".to_string(),
                "openrouter".to_string()
            ])
        );
    }
}
