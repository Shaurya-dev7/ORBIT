//! Global Provider Rate-Limit Shaper (`REQ-RES-003`).
//!
//! Enforces centralized RPM and TPM token buckets per `(provider, model)` in
//! priority order (`critical > high > normal > low`) to prevent `429` burst storms.

use std::collections::{BinaryHeap, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use orbit_protocol::TaskPriority;
use tokio::sync::{Mutex, Notify};
use tokio::time::Instant;

/// Rate-limit configuration for a `(provider, model)` bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub rpm: u32,
    pub tpm: u32,
    /// Refill window (defaults to 60s; configurable for fast tests).
    pub window: Duration,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            rpm: 600,
            tpm: 1_000_000,
            window: Duration::from_secs(60),
        }
    }
}

struct TokenBucket {
    rpm_cap: f64,
    tpm_cap: f64,
    rpm_tokens: f64,
    tpm_tokens: f64,
    window_secs: f64,
    last_refill: Instant,
    next_seq: u64,
    waiters: BinaryHeap<Waiter>,
    notify: Arc<Notify>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Waiter {
    priority: u8,
    seq: u64,
}

impl Ord for Waiter {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Waiter {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl TokenBucket {
    fn new(cfg: RateLimitConfig) -> Self {
        let rpm_cap = f64::from(cfg.rpm.max(1));
        let tpm_cap = f64::from(cfg.tpm.max(1));
        Self {
            rpm_cap,
            tpm_cap,
            rpm_tokens: rpm_cap,
            tpm_tokens: tpm_cap,
            window_secs: cfg.window.as_secs_f64().max(0.001),
            last_refill: Instant::now(),
            next_seq: 0,
            waiters: BinaryHeap::new(),
            notify: Arc::new(Notify::new()),
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        if elapsed <= 0.0 {
            return;
        }
        self.rpm_tokens =
            (self.rpm_tokens + elapsed * (self.rpm_cap / self.window_secs)).min(self.rpm_cap);
        self.tpm_tokens =
            (self.tpm_tokens + elapsed * (self.tpm_cap / self.window_secs)).min(self.tpm_cap);
        self.last_refill = now;
    }

    fn time_until_ready(&self, tokens_needed: f64) -> Duration {
        let rpm_deficit = (1.0 - self.rpm_tokens).max(0.0);
        let tpm_deficit = (tokens_needed - self.tpm_tokens).max(0.0);
        let wait_rpm = rpm_deficit / (self.rpm_cap / self.window_secs);
        let wait_tpm = tpm_deficit / (self.tpm_cap / self.window_secs);
        Duration::from_secs_f64(wait_rpm.max(wait_tpm).max(0.002))
    }
}

type BucketMap = HashMap<(String, String), Arc<Mutex<TokenBucket>>>;

/// Centralized multi-provider, multi-model RPM/TPM rate-limit shaper.
///
/// Maintains independent token buckets per provider (`(provider_id, "*")`) or
/// per `(provider_id, model)` override so a tight free-tier provider (e.g. Groq)
/// never blocks calls routed to another provider (e.g. NVIDIA, OpenRouter, Ollama).
pub struct RateLimitShaper {
    default_config: RateLimitConfig,
    provider_defaults: RwLock<HashMap<String, RateLimitConfig>>,
    overrides: RwLock<HashMap<(String, String), RateLimitConfig>>,
    buckets: Mutex<BucketMap>,
}

impl RateLimitShaper {
    #[must_use]
    pub fn new(default_config: RateLimitConfig) -> Self {
        Self {
            default_config,
            provider_defaults: RwLock::new(HashMap::new()),
            overrides: RwLock::new(HashMap::new()),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Configures independent per-provider RPM/TPM defaults from `ProviderSpec`s
    /// and `ORBIT_PROVIDER_<ID>_RPM` / `ORBIT_PROVIDER_<ID>_TPM` env vars.
    #[must_use]
    pub fn from_env_with_providers(
        default_config: RateLimitConfig,
        providers: &[orbit_core::ProviderSpec],
    ) -> Self {
        let shaper = Self::new(default_config);
        for spec in providers {
            let env_key = spec.provider_id.to_ascii_uppercase().replace('-', "_");
            let rpm = std::env::var(format!("ORBIT_PROVIDER_{env_key}_RPM"))
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .or(spec.default_rpm);
            let tpm = std::env::var(format!("ORBIT_PROVIDER_{env_key}_TPM"))
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .or(spec.default_tpm);
            if rpm.is_some() || tpm.is_some() {
                shaper.set_provider_limit(
                    &spec.provider_id,
                    RateLimitConfig {
                        rpm: rpm.unwrap_or(default_config.rpm),
                        tpm: tpm.unwrap_or(default_config.tpm),
                        window: default_config.window,
                    },
                );
            }
        }
        shaper
    }

    pub fn set_provider_limit(&self, provider: impl Into<String>, cfg: RateLimitConfig) {
        if let Ok(mut guard) = self.provider_defaults.write() {
            guard.insert(provider.into(), cfg);
        }
    }

    pub fn set_limit(
        &self,
        provider: impl Into<String>,
        model: impl Into<String>,
        cfg: RateLimitConfig,
    ) {
        if let Ok(mut guard) = self.overrides.write() {
            guard.insert((provider.into(), model.into()), cfg);
        }
    }

    async fn bucket_for(&self, provider: &str, model: &str) -> Arc<Mutex<TokenBucket>> {
        let exact_override = self
            .overrides
            .read()
            .ok()
            .and_then(|g| g.get(&(provider.to_string(), model.to_string())).copied());

        let (key, cfg) = if let Some(ov) = exact_override {
            ((provider.to_string(), model.to_string()), ov)
        } else {
            let prov_cfg = self
                .provider_defaults
                .read()
                .ok()
                .and_then(|g| g.get(provider).copied())
                .unwrap_or(self.default_config);
            ((provider.to_string(), "*".to_string()), prov_cfg)
        };

        let mut guard = self.buckets.lock().await;
        if let Some(b) = guard.get(&key) {
            return Arc::clone(b);
        }
        let b = Arc::new(Mutex::new(TokenBucket::new(cfg)));
        guard.insert(key, Arc::clone(&b));
        b
    }

    /// Acquires 1 RPM permit and `estimated_tokens` TPM permits in priority order.
    pub async fn acquire(
        &self,
        provider: &str,
        model: &str,
        priority: TaskPriority,
        estimated_tokens: u32,
    ) {
        let bucket = self.bucket_for(provider, model).await;
        let prio = priority as u8;
        let (seq, notify) = {
            let mut b = bucket.lock().await;
            b.next_seq += 1;
            let seq = b.next_seq;
            b.waiters.push(Waiter {
                priority: prio,
                seq,
            });
            (seq, Arc::clone(&b.notify))
        };

        let tokens_needed = f64::from(estimated_tokens.max(1));

        loop {
            let wait_dur = {
                let mut b = bucket.lock().await;
                b.refill(Instant::now());
                let is_head = b.waiters.peek().is_some_and(|w| w.seq == seq);
                let capped_tokens = tokens_needed.min(b.tpm_cap);
                if is_head && b.rpm_tokens >= 1.0 && b.tpm_tokens >= capped_tokens {
                    b.rpm_tokens -= 1.0;
                    b.tpm_tokens -= capped_tokens;
                    b.waiters.pop();
                    notify.notify_waiters();
                    return;
                }
                b.time_until_ready(capped_tokens)
            };

            tokio::select! {
                _ = notify.notified() => {}
                _ = tokio::time::sleep(wait_dur) => {}
            }
        }
    }
}
