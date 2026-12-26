//! Database backend selection, URL parsing, credential redaction, and PostgreSQL pool config.

use std::path::PathBuf;
use std::str::FromStr;

use sqlx::postgres::PgConnectOptions;

use crate::error::StateError;
use crate::sqlite::SqliteConfig;

/// Selected durable persistence backend (`ORBIT_DATABASE_URL`).
#[derive(Debug, Clone)]
pub enum DatabaseBackend {
    Sqlite { path: String, config: SqliteConfig },
    Postgres(PostgresConfig),
}

/// Configuration for [`crate::postgres::PostgresStore`] connection pooling and PgBouncer mode.
#[derive(Debug, Clone)]
pub struct PostgresConfig {
    pub url: String,
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    pub pgbouncer_compatible: bool,
    pub run_migrations: bool,
    pub mailbox_rate_limit_max: usize,
    pub mailbox_rate_limit_window_secs: i64,
}

impl PostgresConfig {
    #[must_use]
    pub fn from_url(url: impl Into<String>) -> Self {
        let max_connections = std::env::var("ORBIT_PG_MAX_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(20);
        let min_connections = std::env::var("ORBIT_PG_MIN_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2)
            .min(max_connections);
        let acquire_timeout_secs = std::env::var("ORBIT_PG_ACQUIRE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(10);
        let idle_timeout_secs = std::env::var("ORBIT_PG_IDLE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(300);
        let max_lifetime_secs = std::env::var("ORBIT_PG_MAX_LIFETIME_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1800);
        let pgbouncer_compatible = std::env::var("ORBIT_PG_PGBOUNCER")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let mailbox_rate_limit_max = std::env::var("ORBIT_MAILBOX_RATE_MAX")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50);
        let mailbox_rate_limit_window_secs = std::env::var("ORBIT_MAILBOX_RATE_WINDOW_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        Self {
            url: url.into(),
            max_connections,
            min_connections,
            acquire_timeout_secs,
            idle_timeout_secs,
            max_lifetime_secs,
            pgbouncer_compatible,
            run_migrations: true,
            mailbox_rate_limit_max,
            mailbox_rate_limit_window_secs,
        }
    }

    /// Validates bounded connection pool settings, rejecting zero limits cleanly.
    pub fn validate(&self) -> Result<(), StateError> {
        if self.max_connections == 0 {
            return Err(StateError::InvalidState(
                "PostgresConfig.max_connections must be > 0".to_string(),
            ));
        }
        if self.min_connections > self.max_connections {
            return Err(StateError::InvalidState(
                "PostgresConfig.min_connections cannot exceed max_connections".to_string(),
            ));
        }
        if self.acquire_timeout_secs == 0
            || self.idle_timeout_secs == 0
            || self.max_lifetime_secs == 0
        {
            return Err(StateError::InvalidState(
                "PostgresConfig pool timeouts/max_lifetime_secs must be > 0".to_string(),
            ));
        }
        Ok(())
    }

    /// Builds `sqlx::postgres::PgConnectOptions`, disabling prepared statement caching when
    /// running behind transaction poolers such as PgBouncer.
    pub fn connect_options(&self) -> Result<PgConnectOptions, StateError> {
        let mut opts = PgConnectOptions::from_str(&self.url)
            .map_err(|e| StateError::InvalidState(format!("invalid postgres URL: {e}")))?;
        if self.pgbouncer_compatible {
            opts = opts.statement_cache_capacity(0);
        }
        Ok(opts)
    }
}

/// Parses `ORBIT_DATABASE_URL` into a concrete [`DatabaseBackend`].
///
/// Supported schemes:
/// - `sqlite://path/to/orbit.db` (or `sqlite::memory:`)
/// - `postgres://user:pass@host:port/db`
/// - `postgresql://user:pass@host:port/db`
pub fn parse_database_url(url: &str) -> Result<DatabaseBackend, StateError> {
    let trimmed = url.trim();
    if let Some(rest) = trimmed.strip_prefix("sqlite://") {
        let path = if rest.is_empty() {
            "orbit.db".to_string()
        } else {
            rest.to_string()
        };
        return Ok(DatabaseBackend::Sqlite {
            path,
            config: SqliteConfig::default(),
        });
    }
    if trimmed == "sqlite::memory:" {
        return Ok(DatabaseBackend::Sqlite {
            path: ":memory:".to_string(),
            config: SqliteConfig::default(),
        });
    }
    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        return Ok(DatabaseBackend::Postgres(PostgresConfig::from_url(trimmed)));
    }
    Err(StateError::InvalidState(format!(
        "unsupported database URL scheme: '{}'",
        redact_database_url(trimmed)
    )))
}

/// Redacts any userinfo password from a database URL so secrets never leak into logs,
/// error messages, or `GET /v1/health`.
#[must_use]
pub fn redact_database_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    if let Some((user, _pass)) = userinfo.split_once(':') {
        format!("{scheme}://{user}:***@{host}{suffix}")
    } else {
        format!("{scheme}://***@{host}{suffix}")
    }
}

/// Selected content-addressed artifact storage backend (`ORBIT_ARTIFACT_STORE_URL`).
#[derive(Debug, Clone)]
pub enum ArtifactBackend {
    Local(PathBuf),
    S3(S3ArtifactConfig),
}

/// Configuration for S3-compatible object storage (AWS S3, Cloudflare R2, MinIO, GCS S3-Interop, LocalStack).
#[derive(Debug, Clone)]
pub struct S3ArtifactConfig {
    pub bucket: String,
    pub prefix: String,
    pub region: String,
    pub endpoint: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub allow_http: bool,
    pub virtual_hosted_style: bool,
    pub multipart_threshold_bytes: usize,
}

impl Default for S3ArtifactConfig {
    fn default() -> Self {
        Self {
            bucket: String::new(),
            prefix: "orbit-artifacts".to_string(),
            region: std::env::var("ORBIT_S3_REGION")
                .or_else(|_| std::env::var("AWS_REGION"))
                .unwrap_or_else(|_| "us-east-1".to_string()),
            endpoint: std::env::var("ORBIT_S3_ENDPOINT")
                .ok()
                .filter(|s| !s.is_empty()),
            access_key_id: std::env::var("ORBIT_S3_ACCESS_KEY_ID")
                .or_else(|_| std::env::var("AWS_ACCESS_KEY_ID"))
                .ok()
                .filter(|s| !s.is_empty()),
            secret_access_key: std::env::var("ORBIT_S3_SECRET_ACCESS_KEY")
                .or_else(|_| std::env::var("AWS_SECRET_ACCESS_KEY"))
                .ok()
                .filter(|s| !s.is_empty()),
            allow_http: std::env::var("ORBIT_S3_ALLOW_HTTP")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
            virtual_hosted_style: std::env::var("ORBIT_S3_VIRTUAL_HOSTED_STYLE")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
            multipart_threshold_bytes: 8 * 1024 * 1024,
        }
    }
}

/// Parses `ORBIT_ARTIFACT_STORE_URL` into an [`ArtifactBackend`].
///
/// Supported schemes:
/// - `local:///path/to/dir` or `local://relative/path`
/// - `file:///path/to/dir`
/// - `s3://bucket/optional/prefix`
pub fn parse_artifact_store_url(url: &str) -> Result<ArtifactBackend, StateError> {
    let trimmed = url.trim();
    if let Some(rest) = trimmed
        .strip_prefix("local://")
        .or_else(|| trimmed.strip_prefix("file://"))
    {
        let normalized = rest.strip_prefix('/').unwrap_or(rest);
        let path = if rest.starts_with('/') && !normalized.contains(':') {
            PathBuf::from(rest)
        } else if normalized.is_empty() {
            PathBuf::from(".orbit-data")
        } else {
            PathBuf::from(normalized)
        };
        return Ok(ArtifactBackend::Local(path));
    }
    if let Some(rest) = trimmed.strip_prefix("s3://") {
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            return Err(StateError::InvalidState(
                "s3:// artifact URL must include a bucket name".to_string(),
            ));
        }
        let (bucket, prefix) = match rest.split_once('/') {
            Some((b, p)) => (b.to_string(), p.trim_matches('/').to_string()),
            None => (rest.to_string(), "orbit-artifacts".to_string()),
        };
        let mut cfg = S3ArtifactConfig {
            bucket,
            ..Default::default()
        };
        if !prefix.is_empty() {
            cfg.prefix = prefix;
        }
        return Ok(ArtifactBackend::S3(cfg));
    }
    Err(StateError::InvalidState(format!(
        "unsupported artifact store URL scheme: '{}'",
        redact_presigned_url(trimmed)
    )))
}

/// Returns a redacted human-readable summary of [`S3ArtifactConfig`] safe for logs and health output.
#[must_use]
pub fn redact_artifact_config(cfg: &S3ArtifactConfig) -> String {
    let endpoint = cfg
        .endpoint
        .as_deref()
        .map(redact_database_url)
        .unwrap_or_else(|| "default".to_string());
    let has_key = cfg.access_key_id.is_some();
    let has_secret = cfg.secret_access_key.is_some();
    format!(
        "s3://{}/{} (region={}, endpoint={}, static_creds={})",
        cfg.bucket,
        cfg.prefix,
        cfg.region,
        endpoint,
        has_key && has_secret
    )
}

/// Redacts sensitive AWS SigV4 query parameters (`X-Amz-Signature`, `X-Amz-Credential`,
/// `X-Amz-Security-Token`, etc.) from any presigned URL before logging or returning errors.
#[must_use]
pub fn redact_presigned_url(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return redact_database_url(url);
    };
    let redacted_pairs: Vec<String> = query
        .split('&')
        .map(|pair| {
            let Some((k, _v)) = pair.split_once('=') else {
                return pair.to_string();
            };
            let kl = k.to_ascii_lowercase();
            if kl == "x-amz-signature"
                || kl == "x-amz-credential"
                || kl == "x-amz-security-token"
                || kl == "awsaccesskeyid"
                || kl == "signature"
            {
                format!("{k}=[REDACTED]")
            } else {
                pair.to_string()
            }
        })
        .collect();
    format!("{}?{}", redact_database_url(base), redacted_pairs.join("&"))
}
