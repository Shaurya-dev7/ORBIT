//! Authentication, API-key hashing, and OIDC/JWT validation for `orbit-api`.

use axum::http::{header, HeaderMap};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use orbit_core::{
    verify_tenant_active, AuthMethod, AuthPrincipal, CoreError, ProjectId, Role, TenantId,
};
use orbit_state::StateStore;
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

/// Authentication mode for the `orbitd` HTTP control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    /// Zero-config local mode: no auth headers required, all calls run as `default` Admin.
    #[default]
    Local,
    /// Require `orb_...` hashed API keys.
    ApiKey,
    /// Require OIDC/JWT bearer tokens.
    OidcJwt,
    /// Accept both `orb_...` API keys and OIDC/JWT bearer tokens.
    Hybrid,
}

impl AuthMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::ApiKey => "api_key",
            Self::OidcJwt => "oidc_jwt",
            Self::Hybrid => "hybrid",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "api_key" | "apikey" => Ok(Self::ApiKey),
            "oidc_jwt" | "oidc" | "jwt" => Ok(Self::OidcJwt),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(format!(
                "invalid auth mode '{other}' (expected: local, api_key, oidc_jwt, hybrid)"
            )),
        }
    }
}

/// OIDC / JWT verification configuration.
#[derive(Debug, Clone, Default)]
pub struct OidcConfig {
    pub issuer: Option<String>,
    pub audience: Option<String>,
    pub hs256_secret: Option<String>,
    pub rs256_public_key_pem: Option<String>,
    pub tenant_claim: String,
    pub roles_claim: String,
}

impl OidcConfig {
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            issuer: std::env::var("ORBIT_OIDC_ISSUER")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            audience: std::env::var("ORBIT_OIDC_AUDIENCE")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            hs256_secret: std::env::var("ORBIT_OIDC_HS256_SECRET")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            rs256_public_key_pem: std::env::var("ORBIT_OIDC_PUBLIC_KEY_PEM")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            tenant_claim: std::env::var("ORBIT_OIDC_TENANT_CLAIM")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "tenant_id".to_string()),
            roles_claim: std::env::var("ORBIT_OIDC_ROLES_CLAIM")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "roles".to_string()),
        }
    }
}

/// Control-plane authentication configuration.
#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub oidc: OidcConfig,
    /// Shared daemon worker credential used to authenticate worker LLM/tool syscalls.
    pub worker_secret: Option<String>,
}

impl AuthConfig {
    #[must_use]
    pub fn from_env() -> Self {
        let mode = std::env::var("ORBIT_AUTH_MODE")
            .ok()
            .and_then(|v| AuthMode::parse(&v).ok())
            .unwrap_or(AuthMode::Local);
        Self {
            mode,
            oidc: OidcConfig::from_env(),
            worker_secret: std::env::var("ORBIT_WORKER_AUTH_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty()),
        }
    }
}

/// Generates a new scoped `orb_proj_...` or `orb_ws_...` API key returning
/// `(plaintext_key, key_prefix, key_suffix, key_hash_sha256)`.
#[must_use]
pub fn generate_scoped_orbit_api_key(is_project_locked: bool) -> (String, String, String, String) {
    let tag = if is_project_locked {
        "orb_proj_"
    } else {
        "orb_ws_"
    };
    let rand = Uuid::new_v4().simple().to_string();
    let plaintext = format!("{tag}{rand}");
    let prefix: String = plaintext.chars().take(tag.len() + 4).collect();
    let suffix: String = rand
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let hash = hash_api_key(&plaintext);
    (plaintext, prefix, suffix, hash)
}

/// Generates a new `orb_...` API key returning `(plaintext_key, key_prefix, key_hash_sha256)`.
#[must_use]
pub fn generate_orbit_api_key() -> (String, String, String) {
    let plaintext = format!("orb_{}", Uuid::new_v4().simple());
    let prefix = plaintext.chars().take(12).collect::<String>();
    let hash = hash_api_key(&plaintext);
    (plaintext, prefix, hash)
}

/// Computes lowercase hex SHA-256 of a raw API key.
#[must_use]
pub fn hash_api_key(plaintext: &str) -> String {
    hex::encode(Sha256::digest(plaintext.as_bytes()))
}

pub(crate) fn extract_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(auth_val) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = auth_val
            .strip_prefix("Bearer ")
            .or_else(|| auth_val.strip_prefix("bearer "))
        {
            let trimmed = bearer.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    if let Some(api_key) = headers
        .get("x-api-key")
        .or_else(|| headers.get("x-orbit-api-key"))
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = api_key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    None
}

fn parse_role(raw: &str) -> Option<Role> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" => Some(Role::Admin),
        "operator" => Some(Role::Operator),
        "developer" => Some(Role::Developer),
        "viewer" => Some(Role::Viewer),
        "worker" => Some(Role::Worker),
        _ => None,
    }
}

/// Authenticates an incoming HTTP request into a validated [`AuthPrincipal`].
pub async fn authenticate_request(
    headers: &HeaderMap,
    store: &dyn StateStore,
    auth: &AuthConfig,
    legacy_api_key: Option<&str>,
    now: OffsetDateTime,
) -> Result<AuthPrincipal, CoreError> {
    let presented = extract_token(headers);

    if auth.mode == AuthMode::Local {
        if let Some(expected) = legacy_api_key {
            match presented {
                Some(tok)
                    if orbit_core::constant_time_eq_bytes(tok.as_bytes(), expected.as_bytes()) =>
                {
                    return Ok(AuthPrincipal::local_admin())
                }
                _ => {
                    return Err(CoreError::Unauthenticated {
                        reason: "missing or invalid API key".to_string(),
                    })
                }
            }
        }
        return Ok(AuthPrincipal::local_admin());
    }

    let token = presented.ok_or_else(|| CoreError::Unauthenticated {
        reason: "missing Authorization Bearer token or X-Api-Key header".to_string(),
    })?;

    if token.starts_with("orb_") {
        if !matches!(auth.mode, AuthMode::ApiKey | AuthMode::Hybrid) {
            return Err(CoreError::Unauthenticated {
                reason: "API key authentication is disabled in current auth mode".to_string(),
            });
        }
        let hash = hash_api_key(token);
        let stored = store
            .lookup_api_key_by_hash(&hash)
            .await
            .map_err(|e| CoreError::Unauthenticated {
                reason: format!("API key lookup failed: {e}"),
            })?
            .ok_or_else(|| CoreError::ApiKeyInvalid {
                reason: "unknown API key".to_string(),
            })?;

        if stored.revoked_at.is_some() {
            return Err(CoreError::ApiKeyInvalid {
                reason: "API key has been revoked".to_string(),
            });
        }
        if stored.expires_at.is_some_and(|exp| exp <= now) {
            return Err(CoreError::ApiKeyInvalid {
                reason: "API key has expired".to_string(),
            });
        }

        let tenant = store
            .get_tenant(&stored.tenant_id)
            .await
            .map_err(|e| CoreError::Unauthenticated {
                reason: format!("tenant lookup failed: {e}"),
            })?
            .ok_or_else(|| CoreError::TenantNotFound {
                tenant_id: stored.tenant_id.to_string(),
            })?;
        verify_tenant_active(&tenant)?;

        return Ok(AuthPrincipal {
            subject: format!("key:{}", stored.key_id),
            tenant_id: stored.tenant_id,
            project_id: stored
                .project_id
                .as_deref()
                .and_then(|s| ProjectId::new(s).ok()),
            roles: stored.roles,
            auth_method: AuthMethod::ApiKey,
        });
    }

    if !matches!(auth.mode, AuthMode::OidcJwt | AuthMode::Hybrid) {
        return Err(CoreError::Unauthenticated {
            reason: "OIDC/JWT authentication is disabled in current auth mode".to_string(),
        });
    }

    let header = decode_header(token).map_err(|e| CoreError::Unauthenticated {
        reason: format!("invalid JWT header: {e}"),
    })?;

    let (alg, key) =
        match header.alg {
            Algorithm::HS256 => {
                let secret = auth.oidc.hs256_secret.as_deref().ok_or_else(|| {
                    CoreError::Unauthenticated {
                        reason: "HS256 OIDC secret not configured".to_string(),
                    }
                })?;
                (
                    Algorithm::HS256,
                    DecodingKey::from_secret(secret.as_bytes()),
                )
            }
            Algorithm::RS256 => {
                let pem = auth.oidc.rs256_public_key_pem.as_deref().ok_or_else(|| {
                    CoreError::Unauthenticated {
                        reason: "RS256 OIDC public key PEM not configured".to_string(),
                    }
                })?;
                let decoding = DecodingKey::from_rsa_pem(pem.as_bytes()).map_err(|e| {
                    CoreError::Unauthenticated {
                        reason: format!("invalid RS256 public key PEM: {e}"),
                    }
                })?;
                (Algorithm::RS256, decoding)
            }
            other => {
                return Err(CoreError::Unauthenticated {
                    reason: format!("unsupported JWT algorithm: {other:?}"),
                })
            }
        };

    let mut validation = Validation::new(alg);
    validation.validate_exp = true;
    validation.leeway = 0;
    if let Some(iss) = &auth.oidc.issuer {
        validation.set_issuer(&[iss]);
    }
    if let Some(aud) = &auth.oidc.audience {
        validation.set_audience(&[aud]);
    } else {
        validation.validate_aud = false;
    }

    let token_data =
        decode::<Value>(token, &key, &validation).map_err(|e| CoreError::Unauthenticated {
            reason: format!("JWT validation failed: {e}"),
        })?;
    let claims = token_data.claims;

    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .unwrap_or("oidc-user")
        .to_string();

    let tenant_claim_name = if auth.oidc.tenant_claim.is_empty() {
        "tenant_id"
    } else {
        auth.oidc.tenant_claim.as_str()
    };
    let tenant_id = match claims
        .get(tenant_claim_name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => TenantId::new(raw)?,
        None => {
            return Err(CoreError::Unauthenticated {
                reason: format!("missing required JWT tenant claim '{tenant_claim_name}'"),
            });
        }
    };

    let roles_claim_name = if auth.oidc.roles_claim.is_empty() {
        "roles"
    } else {
        auth.oidc.roles_claim.as_str()
    };
    let mut roles = Vec::new();
    if let Some(arr) = claims.get(roles_claim_name).and_then(Value::as_array) {
        for item in arr {
            if let Some(r_str) = item.as_str() {
                if let Some(role) = parse_role(r_str) {
                    roles.push(role);
                }
            }
        }
    }
    if roles.is_empty() {
        roles.push(Role::Viewer);
    }

    let tenant = store
        .get_tenant(&tenant_id)
        .await
        .map_err(|e| CoreError::Unauthenticated {
            reason: format!("tenant lookup failed: {e}"),
        })?
        .ok_or_else(|| CoreError::TenantNotFound {
            tenant_id: tenant_id.to_string(),
        })?;
    verify_tenant_active(&tenant)?;

    Ok(AuthPrincipal {
        subject,
        tenant_id,
        project_id: None,
        roles,
        auth_method: AuthMethod::OidcJwt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};

    #[tokio::test]
    async fn oidc_jwt_missing_or_blank_tenant_claim_is_rejected() {
        let secret = "batch1-test-hs256-secret-32-bytes-ok";
        let dir = tempfile::TempDir::new().expect("tempdir");
        let store = orbit_state::SqliteStore::connect(&dir.path().join("auth_test.db"), false)
            .await
            .expect("sqlite");
        let auth = AuthConfig {
            mode: AuthMode::OidcJwt,
            oidc: OidcConfig {
                hs256_secret: Some(secret.to_string()),
                tenant_claim: "tenant_id".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let now = time::OffsetDateTime::now_utc();
        let exp = (now.unix_timestamp() + 300) as usize;

        for claims in [
            serde_json::json!({ "sub": "u1", "exp": exp }),
            serde_json::json!({ "sub": "u1", "tenant_id": "   ", "exp": exp }),
        ] {
            let token = encode(
                &Header::new(Algorithm::HS256),
                &claims,
                &EncodingKey::from_secret(secret.as_bytes()),
            )
            .expect("encode jwt");
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::AUTHORIZATION,
                format!("Bearer {token}").parse().expect("header value"),
            );
            let err = authenticate_request(&headers, &store, &auth, None, now)
                .await
                .expect_err("JWT without tenant_id must fail closed");
            assert!(
                matches!(err, CoreError::Unauthenticated { .. }),
                "expected Unauthenticated, got {err:?}"
            );
        }
    }
}
