//! Pure-Rust in-memory control-plane API rate limiter & 401 brute-force guard.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::auth::AuthMode;

#[derive(Debug, Clone, Copy)]
pub struct ApiRateLimitConfig {
    pub requests_per_sec: u32,
    pub burst: u32,
    pub auth_fail_max_per_min: u32,
}

impl ApiRateLimitConfig {
    #[must_use]
    pub fn from_env(auth_mode: AuthMode) -> Self {
        let requests_per_sec = std::env::var("ORBIT_API_RATE_LIMIT_RPS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        let burst = std::env::var("ORBIT_API_RATE_LIMIT_BURST")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(|| requests_per_sec.saturating_mul(2).max(1));
        let default_fail_max = if auth_mode == AuthMode::Local { 0 } else { 30 };
        let auth_fail_max_per_min = std::env::var("ORBIT_AUTH_FAIL_MAX_PER_MIN")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(default_fail_max);
        Self {
            requests_per_sec,
            burst,
            auth_fail_max_per_min,
        }
    }
}

#[derive(Debug, Clone)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
    last_seen: Instant,
}

/// Thread-safe per-tenant/IP token-bucket rate limiter and per-IP 401 sliding-window guard.
pub struct ApiRateLimiter {
    cfg: ApiRateLimitConfig,
    buckets: Mutex<HashMap<String, TokenBucket>>,
    auth_fails: Mutex<HashMap<String, VecDeque<Instant>>>,
    ops_counter: AtomicU64,
    pub rate_limited_total: AtomicU64,
}

impl ApiRateLimiter {
    #[must_use]
    pub fn new(cfg: ApiRateLimitConfig) -> Self {
        Self {
            cfg,
            buckets: Mutex::new(HashMap::new()),
            auth_fails: Mutex::new(HashMap::new()),
            ops_counter: AtomicU64::new(0),
            rate_limited_total: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn from_env(auth_mode: AuthMode) -> Self {
        Self::new(ApiRateLimitConfig::from_env(auth_mode))
    }

    /// Returns `Ok(())` or `Err(retry_after_secs)` if the IP exceeded the 401 brute-force limit.
    pub fn check_auth_fail_guard(&self, client_ip: &str, now: Instant) -> Result<(), u64> {
        let max_fails = self.cfg.auth_fail_max_per_min;
        if max_fails == 0 {
            return Ok(());
        }
        let window = Duration::from_secs(60);
        let mut guard = self.auth_fails.lock().expect("auth_fails lock poisoned");
        let Some(dq) = guard.get_mut(client_ip) else {
            return Ok(());
        };
        while let Some(&front) = dq.front() {
            if now.duration_since(front) >= window {
                dq.pop_front();
            } else {
                break;
            }
        }
        if dq.len() >= max_fails as usize {
            let oldest = dq.front().copied().unwrap_or(now);
            let retry_after = window
                .saturating_sub(now.duration_since(oldest))
                .as_secs()
                .max(1);
            self.rate_limited_total.fetch_add(1, Ordering::Relaxed);
            return Err(retry_after);
        }
        Ok(())
    }

    /// Records a failed authentication (`401`) for `client_ip`.
    pub fn record_auth_failure(&self, client_ip: &str, now: Instant) {
        if self.cfg.auth_fail_max_per_min == 0 {
            return;
        }
        let window = Duration::from_secs(60);
        let mut guard = self.auth_fails.lock().expect("auth_fails lock poisoned");
        let dq = guard.entry(client_ip.to_string()).or_default();
        while let Some(&front) = dq.front() {
            if now.duration_since(front) >= window {
                dq.pop_front();
            } else {
                break;
            }
        }
        dq.push_back(now);

        if self
            .ops_counter
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(128)
        {
            guard.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < window));
        }
    }

    /// Checks per-tenant / per-IP token bucket. Returns `Ok(())` or `Err(retry_after_secs)`.
    pub fn check_request(&self, key: &str, now: Instant) -> Result<(), u64> {
        let rps = self.cfg.requests_per_sec;
        if rps == 0 {
            return Ok(());
        }
        let burst = f64::from(self.cfg.burst.max(rps).max(1));
        let rate = f64::from(rps);

        let mut guard = self
            .buckets
            .lock()
            .expect("rate_limit buckets lock poisoned");
        let bucket = guard.entry(key.to_string()).or_insert_with(|| TokenBucket {
            tokens: burst,
            last_refill: now,
            last_seen: now,
        });

        let elapsed = now.duration_since(bucket.last_refill).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(burst);
        bucket.last_refill = now;
        bucket.last_seen = now;

        let res = if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let deficit = 1.0 - bucket.tokens;
            let wait_secs = (deficit / rate).ceil().max(1.0) as u64;
            self.rate_limited_total.fetch_add(1, Ordering::Relaxed);
            Err(wait_secs)
        };

        if self
            .ops_counter
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(128)
            && guard.len() > 64
        {
            let stale = Duration::from_secs(300);
            guard.retain(|_, b| now.duration_since(b.last_seen) < stale);
        }

        res
    }
}

/// Shared runtime operational state (rate limiter + GC counters + optional `/metrics` bearer token + license status).
pub struct OpsRuntimeState {
    pub rate_limiter: Arc<ApiRateLimiter>,
    pub gc_runs_total: AtomicU64,
    pub gc_rows_reclaimed_total: AtomicU64,
    pub gc_artifacts_reclaimed_total: AtomicU64,
    pub metrics_bearer_token: Option<String>,
    pub license_status: std::sync::RwLock<orbit_core::LicenseStatus>,
}

impl OpsRuntimeState {
    #[must_use]
    pub fn from_env(auth_mode: AuthMode) -> Self {
        let metrics_bearer_token = std::env::var("ORBIT_METRICS_BEARER_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            rate_limiter: Arc::new(ApiRateLimiter::from_env(auth_mode)),
            gc_runs_total: AtomicU64::new(0),
            gc_rows_reclaimed_total: AtomicU64::new(0),
            gc_artifacts_reclaimed_total: AtomicU64::new(0),
            metrics_bearer_token,
            license_status: std::sync::RwLock::new(orbit_core::LicenseStatus::community()),
        }
    }

    #[must_use]
    pub fn with_rate_limiter(
        rate_limiter: Arc<ApiRateLimiter>,
        metrics_bearer_token: Option<String>,
    ) -> Self {
        Self {
            rate_limiter,
            gc_runs_total: AtomicU64::new(0),
            gc_rows_reclaimed_total: AtomicU64::new(0),
            gc_artifacts_reclaimed_total: AtomicU64::new(0),
            metrics_bearer_token,
            license_status: std::sync::RwLock::new(orbit_core::LicenseStatus::community()),
        }
    }
}

impl Default for OpsRuntimeState {
    fn default() -> Self {
        Self::from_env(AuthMode::Local)
    }
}
