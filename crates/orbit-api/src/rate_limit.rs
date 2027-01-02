//! Pure-Rust in-memory control-plane API rate limiter & 401 brute-force guard.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use orbit_core::{
    ip_matches_rule, is_rule_active, IpAccessRuleRecord, TenantRateLimitOverrideRecord,
};
use time::OffsetDateTime;

use crate::auth::AuthMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpRuleVerdict {
    Allow,
    Block,
    None,
}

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

/// Thread-safe per-tenant/IP token-bucket rate limiter, per-IP 401 sliding-window guard,
/// and cached live IP rules / per-tenant surge overrides.
pub struct ApiRateLimiter {
    cfg: ApiRateLimitConfig,
    buckets: Mutex<HashMap<String, TokenBucket>>,
    auth_fails: Mutex<HashMap<String, VecDeque<Instant>>>,
    ip_rules: RwLock<Vec<IpAccessRuleRecord>>,
    tenant_overrides: RwLock<HashMap<String, TenantRateLimitOverrideRecord>>,
    policy_synced_at: RwLock<Option<Instant>>,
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
            ip_rules: RwLock::new(Vec::new()),
            tenant_overrides: RwLock::new(HashMap::new()),
            policy_synced_at: RwLock::new(None),
            ops_counter: AtomicU64::new(0),
            rate_limited_total: AtomicU64::new(0),
        }
    }

    /// Returns true if the cached IP rules / tenant overrides should be refreshed from durable state.
    #[must_use]
    pub fn policy_cache_stale(&self, now: Instant) -> bool {
        let guard = self
            .policy_synced_at
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30))
    }

    /// Replaces the in-memory IP rules and tenant overrides caches atomically.
    pub fn replace_policies(
        &self,
        rules: Vec<IpAccessRuleRecord>,
        overrides: Vec<TenantRateLimitOverrideRecord>,
        now: Instant,
    ) {
        if let Ok(mut g) = self.ip_rules.write() {
            *g = rules;
        }
        if let Ok(mut g) = self.tenant_overrides.write() {
            *g = overrides
                .into_iter()
                .map(|o| (o.tenant_id.clone(), o))
                .collect();
        }
        if let Ok(mut g) = self.policy_synced_at.write() {
            *g = Some(now);
        }
    }

    /// Evaluates active IP allow/block rules against `client_ip` (`allow` wins over `block`).
    #[must_use]
    pub fn check_ip_rule(&self, client_ip: &str, now_utc: OffsetDateTime) -> IpRuleVerdict {
        let Ok(rules) = self.ip_rules.read() else {
            return IpRuleVerdict::None;
        };
        let mut blocked = false;
        for r in rules.iter() {
            if !is_rule_active(r.expires_at, now_utc) {
                continue;
            }
            if ip_matches_rule(client_ip, &r.ip_or_cidr) {
                if r.action == "allow" {
                    return IpRuleVerdict::Allow;
                }
                if r.action == "block" {
                    blocked = true;
                }
            }
        }
        if blocked {
            IpRuleVerdict::Block
        } else {
            IpRuleVerdict::None
        }
    }

    /// Returns the active non-expired override for `tenant_id`, if any.
    #[must_use]
    pub fn active_override(
        &self,
        tenant_id: &str,
        now_utc: OffsetDateTime,
    ) -> Option<TenantRateLimitOverrideRecord> {
        let g = self.tenant_overrides.read().ok()?;
        let ov = g.get(tenant_id)?;
        if is_rule_active(ov.expires_at, now_utc) {
            Some(ov.clone())
        } else {
            None
        }
    }

    /// Immediately clears active token buckets and/or 401 failure windows for a tenant or IP.
    pub fn reset_bucket(&self, tenant_id: Option<&str>, client_ip: Option<&str>) -> (u64, u64) {
        let mut cleared_buckets = 0u64;
        let mut cleared_auth_fails = 0u64;
        if let Ok(mut b) = self.buckets.lock() {
            if let Some(tid) = tenant_id.filter(|s| !s.is_empty()) {
                if b.remove(tid).is_some() {
                    cleared_buckets += 1;
                }
            }
            if let Some(ip) = client_ip.filter(|s| !s.is_empty()) {
                if b.remove(ip).is_some() {
                    cleared_buckets += 1;
                }
            }
            if tenant_id.is_none() && client_ip.is_none() {
                cleared_buckets = b.len() as u64;
                b.clear();
            }
        }
        if let Ok(mut af) = self.auth_fails.lock() {
            if let Some(ip) = client_ip.filter(|s| !s.is_empty()) {
                if af.remove(ip).is_some() {
                    cleared_auth_fails += 1;
                }
            } else if tenant_id.is_none() {
                cleared_auth_fails = af.len() as u64;
                af.clear();
            }
        }
        (cleared_buckets, cleared_auth_fails)
    }

    /// Checks per-tenant / per-IP token bucket respecting active per-tenant overrides.
    /// Returns `Ok(())` or `Err((retry_after_secs, observed_rpm_approx, limit_rpm))`.
    pub fn check_request_with_override(
        &self,
        key: &str,
        tenant_id: Option<&str>,
        now: Instant,
        now_utc: OffsetDateTime,
    ) -> Result<(), (u64, i64, i64)> {
        let ov = tenant_id.and_then(|tid| self.active_override(tid, now_utc));
        if ov.as_ref().is_some_and(|o| o.bypass_rate_limit) {
            return Ok(());
        }
        let (rate_per_sec, burst, limit_rpm) = if let Some(ref o) = ov {
            if let Some(rpm) = o.rpm_limit.filter(|&v| v > 0) {
                let r = (rpm as f64 / 60.0).max(1.0 / 60.0);
                let b = o.burst_limit.filter(|&v| v > 0).unwrap_or(rpm.max(1)) as f64;
                (r, b, rpm)
            } else {
                let rps = self.cfg.requests_per_sec;
                if rps == 0 {
                    return Ok(());
                }
                (
                    f64::from(rps),
                    f64::from(self.cfg.burst.max(rps).max(1)),
                    i64::from(rps) * 60,
                )
            }
        } else {
            let rps = self.cfg.requests_per_sec;
            if rps == 0 {
                return Ok(());
            }
            (
                f64::from(rps),
                f64::from(self.cfg.burst.max(rps).max(1)),
                i64::from(rps) * 60,
            )
        };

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
        bucket.tokens = (bucket.tokens + elapsed * rate_per_sec).min(burst);
        bucket.last_refill = now;
        bucket.last_seen = now;

        let res = if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let deficit = 1.0 - bucket.tokens;
            let wait_secs = (deficit / rate_per_sec).ceil().max(1.0) as u64;
            self.rate_limited_total.fetch_add(1, Ordering::Relaxed);
            Err((wait_secs, limit_rpm + 1, limit_rpm))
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

pub const HTTP_LATENCY_BUCKETS_SECS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

#[derive(Debug, Clone, Default)]
pub struct HttpLatencySnapshot {
    pub bucket_counts: [u64; 11],
    pub total_count: u64,
    pub sum_secs: f64,
    pub count_2xx: u64,
    pub count_4xx: u64,
    pub count_5xx: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub error_rate_pct: f64,
}

#[derive(Debug)]
pub struct HttpLatencyTracker {
    bucket_counts: [u64; 11],
    total_count: u64,
    sum_secs: f64,
    count_2xx: u64,
    count_4xx: u64,
    count_5xx: u64,
    recent_ms: VecDeque<f64>,
}

impl Default for HttpLatencyTracker {
    fn default() -> Self {
        Self {
            bucket_counts: [0; 11],
            total_count: 0,
            sum_secs: 0.0,
            count_2xx: 0,
            count_4xx: 0,
            count_5xx: 0,
            recent_ms: VecDeque::with_capacity(512),
        }
    }
}

impl HttpLatencyTracker {
    pub fn record(&mut self, duration_secs: f64, status_code: u16) {
        self.total_count += 1;
        self.sum_secs += duration_secs;
        for (idx, bound) in HTTP_LATENCY_BUCKETS_SECS.iter().enumerate() {
            if duration_secs <= *bound {
                self.bucket_counts[idx] += 1;
            }
        }
        match status_code {
            500..=599 => self.count_5xx += 1,
            400..=499 => self.count_4xx += 1,
            _ => self.count_2xx += 1,
        }
        if self.recent_ms.len() >= 512 {
            self.recent_ms.pop_front();
        }
        self.recent_ms.push_back(duration_secs * 1000.0);
    }

    #[must_use]
    pub fn snapshot(&self) -> HttpLatencySnapshot {
        let mut sorted: Vec<f64> = self.recent_ms.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let pct = |q: f64| -> f64 {
            if sorted.is_empty() {
                return 0.0;
            }
            let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
            sorted[idx.min(sorted.len() - 1)]
        };
        let error_rate_pct = if self.total_count == 0 {
            0.0
        } else {
            (self.count_5xx as f64 / self.total_count as f64) * 100.0
        };
        HttpLatencySnapshot {
            bucket_counts: self.bucket_counts,
            total_count: self.total_count,
            sum_secs: self.sum_secs,
            count_2xx: self.count_2xx,
            count_4xx: self.count_4xx,
            count_5xx: self.count_5xx,
            p50_ms: pct(0.50),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            error_rate_pct,
        }
    }
}

/// Shared runtime operational state (rate limiter + GC counters + optional `/metrics` bearer token + license guard).
pub struct OpsRuntimeState {
    pub rate_limiter: Arc<ApiRateLimiter>,
    pub http_latency: Arc<Mutex<HttpLatencyTracker>>,
    pub gc_runs_total: AtomicU64,
    pub gc_rows_reclaimed_total: AtomicU64,
    pub gc_artifacts_reclaimed_total: AtomicU64,
    pub metrics_bearer_token: Option<String>,
    pub clock: Arc<dyn orbit_core::OrbitClock>,
    pub license_token: std::sync::RwLock<Option<String>>,
    pub license_keyring: std::sync::RwLock<Vec<(String, [u8; 32])>>,
    pub deployment_id: std::sync::RwLock<Option<String>>,
    pub license_status: std::sync::RwLock<orbit_core::LicenseStatus>,
    pub vault_master_key: std::sync::RwLock<Option<[u8; 32]>>,
    pub cloud_credits_enabled: std::sync::atomic::AtomicBool,
    pub credit_pricing: std::sync::RwLock<orbit_core::CreditPricingSchedule>,
    pub kill_switches: std::sync::RwLock<orbit_core::PlatformKillSwitches>,
    pub sandbox_disabled: Arc<std::sync::atomic::AtomicBool>,
    pub rate_overrides: std::sync::RwLock<orbit_core::PlatformRateOverrides>,
    pub started_at: std::time::Instant,
    pub sysinfo_system: Arc<std::sync::Mutex<sysinfo::System>>,
    pub receipt_signer: std::sync::RwLock<Option<Arc<dyn orbit_signer::ReceiptSigner>>>,
    /// Dedicated HMAC secret for Gatekeeper one-shot release tokens (`ORBIT_GATEKEEPER_SECRET`).
    /// Never shares `worker_secret` and never uses a static hardcoded literal.
    pub gatekeeper_secret: Option<String>,
    /// Bounded backpressure guard for fire-and-forget error / rate-limit telemetry writes.
    pub telemetry_permits: Arc<tokio::sync::Semaphore>,
}

fn gatekeeper_secret_from_env(auth_mode: AuthMode) -> Option<String> {
    if let Ok(raw) = std::env::var("ORBIT_GATEKEEPER_SECRET") {
        let trimmed = raw.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    if auth_mode == AuthMode::Local {
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_ok() {
            return Some(hex::encode(bytes));
        }
    }
    None
}

use orbit_gateway::vault_master_key_from_env;

fn cloud_credits_from_env() -> bool {
    std::env::var("ORBIT_CLOUD_CREDITS_ENABLED")
        .map(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn default_keyring_vec() -> Vec<(String, [u8; 32])> {
    orbit_core::VERIFYING_KEY_RING
        .iter()
        .map(|e| (e.kid.to_string(), e.public_key))
        .collect()
}

impl OpsRuntimeState {
    #[must_use]
    pub fn from_env(auth_mode: AuthMode) -> Self {
        let metrics_bearer_token = std::env::var("ORBIT_METRICS_BEARER_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let deployment_id = std::env::var("ORBIT_DEPLOYMENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let now = time::OffsetDateTime::now_utc();
        let mut sys = sysinfo::System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        Self {
            rate_limiter: Arc::new(ApiRateLimiter::from_env(auth_mode)),
            http_latency: Arc::new(Mutex::new(HttpLatencyTracker::default())),
            gc_runs_total: AtomicU64::new(0),
            gc_rows_reclaimed_total: AtomicU64::new(0),
            gc_artifacts_reclaimed_total: AtomicU64::new(0),
            metrics_bearer_token,
            clock: Arc::new(orbit_state::SystemClock),
            license_token: std::sync::RwLock::new(None),
            license_keyring: std::sync::RwLock::new(default_keyring_vec()),
            deployment_id: std::sync::RwLock::new(deployment_id),
            license_status: std::sync::RwLock::new(orbit_core::LicenseStatus::community()),
            vault_master_key: std::sync::RwLock::new(vault_master_key_from_env()),
            cloud_credits_enabled: std::sync::atomic::AtomicBool::new(cloud_credits_from_env()),
            credit_pricing: std::sync::RwLock::new(orbit_core::CreditPricingSchedule::default()),
            kill_switches: std::sync::RwLock::new(orbit_core::PlatformKillSwitches::default_at(
                now,
            )),
            sandbox_disabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rate_overrides: std::sync::RwLock::new(orbit_core::PlatformRateOverrides::default_at(
                now,
            )),
            started_at: std::time::Instant::now(),
            sysinfo_system: Arc::new(std::sync::Mutex::new(sys)),
            receipt_signer: std::sync::RwLock::new(None),
            gatekeeper_secret: gatekeeper_secret_from_env(auth_mode),
            telemetry_permits: Arc::new(tokio::sync::Semaphore::new(32)),
        }
    }

    /// Configures a custom [`orbit_signer::ReceiptSigner`] (e.g. `IsolatedSocketSigner` or `ExternalKmsSigner`).
    pub fn set_receipt_signer(&self, signer: Arc<dyn orbit_signer::ReceiptSigner>) {
        if let Ok(mut guard) = self.receipt_signer.write() {
            *guard = Some(signer);
        }
    }

    /// Returns the configured [`orbit_signer::ReceiptSigner`], lazily initializing a
    /// `LocalDevSigner` stamped `SignerTrustTier::LocalDev` if none was configured.
    pub fn receipt_signer(
        &self,
    ) -> Result<Arc<dyn orbit_signer::ReceiptSigner>, orbit_core::CoreError> {
        if let Ok(guard) = self.receipt_signer.read() {
            if let Some(ref s) = *guard {
                return Ok(Arc::clone(s));
            }
        }
        let mut guard = self
            .receipt_signer
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref s) = *guard {
            return Ok(Arc::clone(s));
        }
        let dev =
            Arc::new(orbit_signer::LocalDevSigner::new_ephemeral().map_err(|e| e.into_core())?);
        let dyn_signer: Arc<dyn orbit_signer::ReceiptSigner> = dev;
        *guard = Some(Arc::clone(&dyn_signer));
        Ok(dyn_signer)
    }

    #[must_use]
    pub fn with_rate_limiter(
        rate_limiter: Arc<ApiRateLimiter>,
        metrics_bearer_token: Option<String>,
    ) -> Self {
        let now = time::OffsetDateTime::now_utc();
        let mut sys = sysinfo::System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        Self {
            rate_limiter,
            http_latency: Arc::new(Mutex::new(HttpLatencyTracker::default())),
            gc_runs_total: AtomicU64::new(0),
            gc_rows_reclaimed_total: AtomicU64::new(0),
            gc_artifacts_reclaimed_total: AtomicU64::new(0),
            metrics_bearer_token,
            clock: Arc::new(orbit_state::SystemClock),
            license_token: std::sync::RwLock::new(None),
            license_keyring: std::sync::RwLock::new(default_keyring_vec()),
            deployment_id: std::sync::RwLock::new(None),
            license_status: std::sync::RwLock::new(orbit_core::LicenseStatus::community()),
            vault_master_key: std::sync::RwLock::new(vault_master_key_from_env()),
            cloud_credits_enabled: std::sync::atomic::AtomicBool::new(cloud_credits_from_env()),
            credit_pricing: std::sync::RwLock::new(orbit_core::CreditPricingSchedule::default()),
            kill_switches: std::sync::RwLock::new(orbit_core::PlatformKillSwitches::default_at(
                now,
            )),
            sandbox_disabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rate_overrides: std::sync::RwLock::new(orbit_core::PlatformRateOverrides::default_at(
                now,
            )),
            started_at: std::time::Instant::now(),
            sysinfo_system: Arc::new(std::sync::Mutex::new(sys)),
            receipt_signer: std::sync::RwLock::new(None),
            gatekeeper_secret: gatekeeper_secret_from_env(AuthMode::Local),
            telemetry_permits: Arc::new(tokio::sync::Semaphore::new(32)),
        }
    }

    pub fn apply_kill_switches(&self, ks: orbit_core::PlatformKillSwitches) {
        self.sandbox_disabled.store(
            ks.sandbox_execution_disabled,
            std::sync::atomic::Ordering::Relaxed,
        );
        if let Ok(mut guard) = self.kill_switches.write() {
            *guard = ks;
        }
    }

    #[must_use]
    pub fn kill_switches_snapshot(&self) -> orbit_core::PlatformKillSwitches {
        self.kill_switches
            .read()
            .expect("kill_switches lock poisoned")
            .clone()
    }

    #[must_use]
    pub fn drain_mode_reason(&self) -> Option<String> {
        let guard = self
            .kill_switches
            .read()
            .expect("kill_switches lock poisoned");
        if guard.global_drain_mode {
            Some(
                guard
                    .drain_reason
                    .clone()
                    .unwrap_or_else(|| "platform is in global drain mode".to_string()),
            )
        } else {
            None
        }
    }

    #[must_use]
    pub fn is_sandbox_disabled(&self) -> bool {
        self.sandbox_disabled
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn apply_rate_overrides(&self, ro: orbit_core::PlatformRateOverrides) {
        let schedule = match &ro.credit_schedule {
            Some(ov) => ov.apply_to(orbit_core::CreditPricingSchedule::default()),
            None => orbit_core::CreditPricingSchedule::default(),
        };
        if let Ok(mut p) = self.credit_pricing.write() {
            *p = schedule;
        }
        if let Ok(mut guard) = self.rate_overrides.write() {
            *guard = ro;
        }
    }

    #[must_use]
    pub fn rate_overrides_snapshot(&self) -> orbit_core::PlatformRateOverrides {
        self.rate_overrides
            .read()
            .expect("rate_overrides lock poisoned")
            .clone()
    }

    #[must_use]
    pub fn credit_pricing_snapshot(&self) -> orbit_core::CreditPricingSchedule {
        *self
            .credit_pricing
            .read()
            .expect("credit_pricing lock poisoned")
    }

    #[must_use]
    pub fn vault_master_key(&self) -> Option<[u8; 32]> {
        *self
            .vault_master_key
            .read()
            .expect("vault_master_key lock poisoned")
    }

    #[must_use]
    pub fn with_vault_master_key(self, key: Option<[u8; 32]>) -> Self {
        *self
            .vault_master_key
            .write()
            .expect("vault_master_key lock poisoned") = key;
        self
    }

    #[must_use]
    pub fn with_cloud_credits_enabled(self, enabled: bool) -> Self {
        self.cloud_credits_enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        self
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn orbit_core::OrbitClock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn with_sandbox_disabled_flag(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.sandbox_disabled = flag;
        self
    }

    /// Configures the active offline license token, verifying key ring, deployment binding, and initial status.
    pub fn configure_license(
        &self,
        token: Option<String>,
        keyring: Vec<(String, [u8; 32])>,
        deployment_id: Option<String>,
        status: orbit_core::LicenseStatus,
    ) {
        *self
            .license_token
            .write()
            .expect("license_token lock poisoned") = token;
        *self
            .license_keyring
            .write()
            .expect("license_keyring lock poisoned") = keyring;
        *self
            .deployment_id
            .write()
            .expect("deployment_id lock poisoned") = deployment_id;
        *self
            .license_status
            .write()
            .expect("license_status lock poisoned") = status;
    }

    /// Re-verifies the configured offline license against `self.clock.now()` and the durable DB
    /// `clock_watermark`, updating `license_status` and advancing the watermark on success.
    pub async fn verify_and_enforce_license(
        &self,
        store: &dyn orbit_state::StateStore,
    ) -> Result<orbit_core::LicenseStatus, orbit_core::CoreError> {
        let token_opt = self
            .license_token
            .read()
            .expect("license_token lock poisoned")
            .clone();

        let Some(raw_token) = token_opt else {
            if cfg!(feature = "commercial") {
                return Err(orbit_core::CoreError::LicenseInvalid {
                    reason: "ORBIT_LICENSE_KEY is required in commercial builds".to_string(),
                });
            }
            return Ok(self
                .license_status
                .read()
                .expect("license_status lock poisoned")
                .clone());
        };

        let now = self.clock.now();
        let watermark = store.get_clock_watermark().await.ok().flatten();
        let deployment_id = self
            .deployment_id
            .read()
            .expect("deployment_id lock poisoned")
            .clone();
        let ctx = orbit_core::LicenseEvalContext {
            now,
            clock_watermark: watermark,
            orbit_version: env!("CARGO_PKG_VERSION").to_string(),
            deployment_id,
            max_clock_skew_secs: orbit_core::DEFAULT_MAX_CLOCK_SKEW_SECS,
        };

        let keyring_owned = self
            .license_keyring
            .read()
            .expect("license_keyring lock poisoned")
            .clone();
        let keyring_refs: Vec<(&str, [u8; 32])> = keyring_owned
            .iter()
            .map(|(kid, pk)| (kid.as_str(), *pk))
            .collect();

        match orbit_core::verify_license_against_keyring(&raw_token, &keyring_refs, &ctx) {
            Ok(status) => {
                *self
                    .license_status
                    .write()
                    .expect("license_status lock poisoned") = status.clone();
                if let Some(ref lid) = status.license_id {
                    let _ = store.advance_clock_watermark(now, lid).await;
                }
                Ok(status)
            }
            Err(err) => {
                {
                    let mut guard = self
                        .license_status
                        .write()
                        .expect("license_status lock poisoned");
                    guard.valid = false;
                    guard.detail = Some(err.code().to_string());
                }
                Err(err)
            }
        }
    }
}

impl Default for OpsRuntimeState {
    fn default() -> Self {
        Self::from_env(AuthMode::Local)
    }
}
