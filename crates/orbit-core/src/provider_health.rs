//! Pure Adaptive Peak-EWMA Provider Health Scorer, 3-State Circuit Breaker,
//! Upstream Error Classifier, and Universal Rate-Limit Header Parser (`orbit-core`, zero I/O).

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use time::format_description::well_known::{Rfc2822, Rfc3339};
use time::{Duration, OffsetDateTime};

use crate::context_builder::sha256_hex;
use crate::ids::WorkflowId;
use crate::routing::ModelCostTier;

const MIN_COOLDOWN_HINT_SECS: u64 = 1;
const MAX_COOLDOWN_HINT_SECS: u64 = 300;

/// Parsed rate-limit and retry hints extracted from HTTP response headers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRateLimitHint {
    pub retry_after_secs: Option<u64>,
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub reset_after_secs: Option<u64>,
}

impl ParsedRateLimitHint {
    /// Effective cooldown delay honoring `retry_after_secs` before `reset_after_secs`.
    #[must_use]
    pub fn effective_cooldown_secs(&self) -> Option<u64> {
        self.retry_after_secs.or(self.reset_after_secs)
    }
}

/// Parses standard, Groq/OpenAI, OpenRouter, and Anthropic rate-limit headers case-insensitively.
#[must_use]
pub fn parse_rate_limit_headers(
    headers: &[(String, String)],
    now: OffsetDateTime,
) -> ParsedRateLimitHint {
    let mut hint = ParsedRateLimitHint::default();
    let mut retry_ms_secs: Option<u64> = None;
    let mut retry_sec_secs: Option<u64> = None;

    for (raw_name, raw_val) in headers {
        let name = raw_name.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }

        match name.as_str() {
            "retry-after-ms" => {
                if let Ok(ms) = val.parse::<f64>() {
                    if ms.is_finite() && ms >= 0.0 {
                        let secs = (ms / 1000.0).ceil() as u64;
                        retry_ms_secs =
                            Some(secs.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS));
                    }
                }
            }
            "retry-after" => {
                if let Ok(secs_f) = val.parse::<f64>() {
                    if secs_f.is_finite() && secs_f >= 0.0 {
                        let secs = secs_f.ceil() as u64;
                        retry_sec_secs =
                            Some(secs.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS));
                    }
                } else if let Ok(dt) = OffsetDateTime::parse(val, &Rfc2822) {
                    if dt > now {
                        let diff_ms = (dt - now).whole_milliseconds();
                        let secs = if diff_ms > 0 {
                            (diff_ms as u64).div_ceil(1000)
                        } else {
                            1
                        };
                        retry_sec_secs =
                            Some(secs.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS));
                    }
                }
            }
            "x-ratelimit-remaining-requests" | "anthropic-ratelimit-requests-remaining" => {
                if let Ok(n) = val.parse::<u64>() {
                    hint.remaining_requests = Some(n);
                }
            }
            "x-ratelimit-remaining-tokens" | "anthropic-ratelimit-tokens-remaining" => {
                if let Ok(n) = val.parse::<u64>() {
                    hint.remaining_tokens = Some(n);
                }
            }
            "x-ratelimit-reset-requests" | "x-ratelimit-reset-tokens" => {
                if let Some(secs) = parse_go_duration_ceil_secs(val) {
                    let clamped = secs.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS);
                    hint.reset_after_secs = Some(
                        hint.reset_after_secs
                            .map_or(clamped, |prev| prev.max(clamped)),
                    );
                }
            }
            "x-ratelimit-reset" => {
                if let Ok(epoch) = val.parse::<u64>() {
                    let now_secs = now.unix_timestamp().max(0) as u64;
                    let delta = if epoch >= 1_000_000_000_000 {
                        let now_ms = (now.unix_timestamp_nanos() / 1_000_000).max(0) as u64;
                        let diff_ms = epoch.saturating_sub(now_ms);
                        diff_ms.div_ceil(1000)
                    } else {
                        epoch.saturating_sub(now_secs)
                    };
                    if delta > 0 {
                        let clamped = delta.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS);
                        hint.reset_after_secs = Some(
                            hint.reset_after_secs
                                .map_or(clamped, |prev| prev.max(clamped)),
                        );
                    }
                }
            }
            "anthropic-ratelimit-requests-reset" | "anthropic-ratelimit-tokens-reset" => {
                if let Ok(dt) = OffsetDateTime::parse(val, &Rfc3339) {
                    if dt > now {
                        let diff_ms = (dt - now).whole_milliseconds();
                        let secs = if diff_ms > 0 {
                            (diff_ms as u64).div_ceil(1000)
                        } else {
                            1
                        };
                        let clamped = secs.clamp(MIN_COOLDOWN_HINT_SECS, MAX_COOLDOWN_HINT_SECS);
                        hint.reset_after_secs = Some(
                            hint.reset_after_secs
                                .map_or(clamped, |prev| prev.max(clamped)),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    hint.retry_after_secs = retry_ms_secs.or(retry_sec_secs);
    hint
}

fn parse_go_duration_ceil_secs(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut total_ms: f64 = 0.0;
    let mut matched_any = false;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let num_start = i;
        let mut saw_digit = false;
        let mut saw_dot = false;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                saw_digit = true;
                i += 1;
            } else if bytes[i] == b'.' && !saw_dot {
                saw_dot = true;
                i += 1;
            } else {
                break;
            }
        }
        if !saw_digit {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let mult_ms = match unit {
            "ms" => 1.0,
            "s" => 1000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            _ => return None,
        };
        total_ms += val * mult_ms;
        matched_any = true;
    }

    if !matched_any || !total_ms.is_finite() || total_ms < 0.0 {
        return None;
    }
    Some((total_ms / 1000.0).ceil() as u64)
}

/// Categorized upstream error used to decide failover, circuit breaking, and cooldowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamErrorKind {
    RateLimited,
    QuotaExhausted,
    Overloaded,
    ServerTransient,
    AuthFailed,
    CallerFault,
}

impl UpstreamErrorKind {
    /// Returns `true` when the failure indicates a provider/key problem rather than a caller mistake.
    #[must_use]
    pub fn is_provider_fault(&self) -> bool {
        !matches!(self, Self::CallerFault)
    }

    /// Returns `true` when ORBIT should fail over to an alternate healthy provider candidate.
    #[must_use]
    pub fn should_failover(&self) -> bool {
        !matches!(self, Self::CallerFault)
    }
}

/// Classifies an upstream HTTP status + response body into [`UpstreamErrorKind`].
#[must_use]
pub fn classify_upstream_error(status: u16, body: &str) -> UpstreamErrorKind {
    let lower = body.to_ascii_lowercase();
    let is_quota_body = lower.contains("credit_balance_exhausted")
        || lower.contains("enforced_spend_limit_reached")
        || lower.contains("insufficient_quota")
        || lower.contains("openrouter_key_limit")
        || lower.contains("openrouter_credits");

    if status == 402 {
        return UpstreamErrorKind::QuotaExhausted;
    }
    if status == 429 {
        return if is_quota_body {
            UpstreamErrorKind::QuotaExhausted
        } else {
            UpstreamErrorKind::RateLimited
        };
    }
    if status == 401 || status == 403 {
        return UpstreamErrorKind::AuthFailed;
    }
    if matches!(status, 400 | 404 | 413 | 422) {
        return UpstreamErrorKind::CallerFault;
    }
    if status == 529 || status == 498 {
        return UpstreamErrorKind::Overloaded;
    }
    if status == 503 {
        if lower.contains("rate_limit") || lower.contains("rate limit") {
            return UpstreamErrorKind::RateLimited;
        }
        return UpstreamErrorKind::Overloaded;
    }
    if status == 0 || status >= 500 {
        if lower.contains("rate_limit") || lower.contains("rate limit") {
            return UpstreamErrorKind::RateLimited;
        }
        if lower.contains("overloaded") {
            return UpstreamErrorKind::Overloaded;
        }
        return UpstreamErrorKind::ServerTransient;
    }

    UpstreamErrorKind::CallerFault
}

/// 3-state circuit breaker state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CircuitState {
    #[default]
    Closed,
    Open {
        #[serde(with = "time::serde::rfc3339")]
        opened_at: OffsetDateTime,
        #[serde(with = "time::serde::rfc3339")]
        cooldown_until: OffsetDateTime,
        reason: UpstreamErrorKind,
    },
    HalfOpen {
        probe_in_flight: bool,
    },
}

/// Simplified circuit state after evaluating `now` against `cooldown_until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveCircuitState {
    Closed,
    Open,
    HalfOpen,
}

/// Result of attempting to acquire a dispatch slot for a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchPermit {
    Allowed,
    HalfOpenProbe,
    BlockedCooldown { retry_after_secs: u64 },
    BlockedProbeInFlight,
}

/// Audit event payload emitted when a provider circuit transitions states.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitTransition {
    pub provider_id: String,
    pub from: EffectiveCircuitState,
    pub to: EffectiveCircuitState,
    pub reason: Option<UpstreamErrorKind>,
    pub cooldown_secs: Option<u64>,
}

/// Configuration for Peak-EWMA latency scoring and 3-state circuit breaking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProviderHealthConfig {
    pub ewma_alpha: f64,
    pub default_latency_ms: f64,
    pub failure_threshold_to_open: u32,
    pub base_cooldown_secs: u64,
    pub max_cooldown_secs: u64,
    pub quota_cooldown_secs: u64,
    pub error_window_size: usize,
}

impl Default for ProviderHealthConfig {
    fn default() -> Self {
        Self {
            ewma_alpha: 0.25,
            default_latency_ms: 800.0,
            failure_threshold_to_open: 3,
            base_cooldown_secs: 5,
            max_cooldown_secs: 300,
            quota_cooldown_secs: 300,
            error_window_size: 20,
        }
    }
}

/// Per-provider deterministic Peak-EWMA & 3-state circuit breaker tracker.
#[derive(Debug, Clone)]
pub struct ProviderHealthState {
    pub provider_id: String,
    pub circuit: CircuitState,
    pub ewma_latency_ms: f64,
    pub has_latency_sample: bool,
    pub ewma_ttft_ms: f64,
    pub has_ttft_sample: bool,
    pub ewma_tpot_ms: f64,
    pub has_tpot_sample: bool,
    pub in_flight: u32,
    pub consecutive_failures: u32,
    pub consecutive_rate_limits: u32,
    pub recent_outcomes: VecDeque<bool>,
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub total_requests: u64,
    pub total_failures: u64,
    pub total_rate_limits: u64,
    pub last_updated_at: Option<OffsetDateTime>,
    pub active_probe_token: Option<u64>,
    pub next_probe_token: u64,
}

impl ProviderHealthState {
    #[must_use]
    pub fn new(provider_id: impl Into<String>, cfg: &ProviderHealthConfig) -> Self {
        Self {
            provider_id: provider_id.into(),
            circuit: CircuitState::Closed,
            ewma_latency_ms: cfg.default_latency_ms.max(1.0),
            has_latency_sample: false,
            ewma_ttft_ms: 0.0,
            has_ttft_sample: false,
            ewma_tpot_ms: 0.0,
            has_tpot_sample: false,
            in_flight: 0,
            consecutive_failures: 0,
            consecutive_rate_limits: 0,
            recent_outcomes: VecDeque::with_capacity(cfg.error_window_size.max(1)),
            remaining_requests: None,
            remaining_tokens: None,
            total_requests: 0,
            total_failures: 0,
            total_rate_limits: 0,
            last_updated_at: None,
            active_probe_token: None,
            next_probe_token: 0,
        }
    }

    /// Logical circuit state at `now`.
    #[must_use]
    pub fn effective_state(&self, now: OffsetDateTime) -> EffectiveCircuitState {
        match &self.circuit {
            CircuitState::Closed => EffectiveCircuitState::Closed,
            CircuitState::Open { cooldown_until, .. } => {
                if now < *cooldown_until {
                    EffectiveCircuitState::Open
                } else {
                    EffectiveCircuitState::HalfOpen
                }
            }
            CircuitState::HalfOpen { .. } => EffectiveCircuitState::HalfOpen,
        }
    }

    /// Attempts to acquire a dispatch permit, enforcing 1 concurrent canary probe in `HalfOpen`.
    pub fn try_acquire_dispatch(&mut self, now: OffsetDateTime) -> DispatchPermit {
        self.try_acquire_dispatch_with_token(now).0
    }

    /// Acquires a dispatch permit and returns the monotonic probe ownership token when granted
    /// `DispatchPermit::HalfOpenProbe`.
    pub fn try_acquire_dispatch_with_token(
        &mut self,
        now: OffsetDateTime,
    ) -> (DispatchPermit, Option<u64>) {
        match &self.circuit {
            CircuitState::Closed => {
                self.in_flight = self.in_flight.saturating_add(1);
                (DispatchPermit::Allowed, None)
            }
            CircuitState::Open { cooldown_until, .. } => {
                if now < *cooldown_until {
                    let rem = ((*cooldown_until - now).whole_seconds().max(1)) as u64;
                    (
                        DispatchPermit::BlockedCooldown {
                            retry_after_secs: rem,
                        },
                        None,
                    )
                } else {
                    self.next_probe_token = self.next_probe_token.wrapping_add(1).max(1);
                    let token = self.next_probe_token;
                    self.active_probe_token = Some(token);
                    self.circuit = CircuitState::HalfOpen {
                        probe_in_flight: true,
                    };
                    self.in_flight = self.in_flight.saturating_add(1);
                    (DispatchPermit::HalfOpenProbe, Some(token))
                }
            }
            CircuitState::HalfOpen { probe_in_flight } => {
                if *probe_in_flight {
                    (DispatchPermit::BlockedProbeInFlight, None)
                } else {
                    self.next_probe_token = self.next_probe_token.wrapping_add(1).max(1);
                    let token = self.next_probe_token;
                    self.active_probe_token = Some(token);
                    self.circuit = CircuitState::HalfOpen {
                        probe_in_flight: true,
                    };
                    self.in_flight = self.in_flight.saturating_add(1);
                    (DispatchPermit::HalfOpenProbe, Some(token))
                }
            }
        }
    }

    /// Records a successful upstream call, updates EWMA latency, and proactively opens cooldown
    /// if `remaining_requests == Some(0)` with a valid reset hint.
    pub fn record_success(
        &mut self,
        latency_ms: f64,
        headers: &ParsedRateLimitHint,
        cfg: &ProviderHealthConfig,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.record_success_with_metrics(latency_ms, None, None, headers, cfg, now)
    }

    /// Records a successful upstream call with optional TTFT (`ttft_ms`) and `completion_tokens`
    /// to update rolling EWMA TTFT and TPOT alongside total latency.
    pub fn record_success_with_metrics(
        &mut self,
        latency_ms: f64,
        ttft_ms: Option<f64>,
        completion_tokens: Option<u64>,
        headers: &ParsedRateLimitHint,
        cfg: &ProviderHealthConfig,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.total_requests = self.total_requests.saturating_add(1);
        self.consecutive_failures = 0;
        self.consecutive_rate_limits = 0;
        self.last_updated_at = Some(now);
        self.push_outcome(true, cfg.error_window_size);

        let clean_lat = if latency_ms.is_finite() && latency_ms > 0.0 {
            latency_ms
        } else {
            1.0
        };
        let alpha = cfg.ewma_alpha.clamp(0.01, 1.0);
        if !self.has_latency_sample {
            self.ewma_latency_ms = clean_lat;
            self.has_latency_sample = true;
        } else {
            self.ewma_latency_ms = alpha * clean_lat + (1.0 - alpha) * self.ewma_latency_ms;
        }

        if let Some(ttft) = ttft_ms.filter(|v| v.is_finite() && *v > 0.0) {
            if !self.has_ttft_sample {
                self.ewma_ttft_ms = ttft;
                self.has_ttft_sample = true;
            } else {
                self.ewma_ttft_ms = alpha * ttft + (1.0 - alpha) * self.ewma_ttft_ms;
            }
        }

        if let Some(tokens) = completion_tokens.filter(|&t| t > 0) {
            let gen_ms = match ttft_ms.filter(|v| v.is_finite() && *v >= 0.0) {
                Some(t) => (clean_lat - t).max(0.0),
                None => clean_lat,
            };
            let tpot = gen_ms / (tokens as f64);
            if tpot.is_finite() && tpot >= 0.0 {
                if !self.has_tpot_sample {
                    self.ewma_tpot_ms = tpot;
                    self.has_tpot_sample = true;
                } else {
                    self.ewma_tpot_ms = alpha * tpot + (1.0 - alpha) * self.ewma_tpot_ms;
                }
            }
        }

        if headers.remaining_requests.is_some() {
            self.remaining_requests = headers.remaining_requests;
        }
        if headers.remaining_tokens.is_some() {
            self.remaining_tokens = headers.remaining_tokens;
        }

        let prev_eff = self.effective_state(now);

        // Proactive pre-throttling: 200 OK with remaining_requests == 0 & reset hint.
        if headers.remaining_requests == Some(0) {
            if let Some(reset_secs) = headers.effective_cooldown_secs() {
                let bounded = reset_secs.clamp(1, cfg.max_cooldown_secs.max(1));
                self.circuit = CircuitState::Open {
                    opened_at: now,
                    cooldown_until: now + Duration::seconds(bounded as i64),
                    reason: UpstreamErrorKind::RateLimited,
                };
                return Some(CircuitTransition {
                    provider_id: self.provider_id.clone(),
                    from: prev_eff,
                    to: EffectiveCircuitState::Open,
                    reason: Some(UpstreamErrorKind::RateLimited),
                    cooldown_secs: Some(bounded),
                });
            }
        }

        if !matches!(self.circuit, CircuitState::Closed) {
            self.circuit = CircuitState::Closed;
            self.active_probe_token = None;
            return Some(CircuitTransition {
                provider_id: self.provider_id.clone(),
                from: prev_eff,
                to: EffectiveCircuitState::Closed,
                reason: None,
                cooldown_secs: None,
            });
        }

        None
    }

    /// Records an upstream failure. Caller faults (`CallerFault`) do NOT penalize provider health.
    pub fn record_failure(
        &mut self,
        err: UpstreamErrorKind,
        headers: &ParsedRateLimitHint,
        cfg: &ProviderHealthConfig,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        let token = self.active_probe_token;
        self.record_failure_for_probe(token, err, headers, cfg, now)
    }

    /// Records an upstream failure, releasing a `HalfOpen` probe flag on `CallerFault` only if
    /// `probe_token` matches the currently active canary probe owner.
    pub fn record_failure_for_probe(
        &mut self,
        probe_token: Option<u64>,
        err: UpstreamErrorKind,
        headers: &ParsedRateLimitHint,
        cfg: &ProviderHealthConfig,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.total_requests = self.total_requests.saturating_add(1);
        self.last_updated_at = Some(now);

        if !err.is_provider_fault() {
            if probe_token.is_some() && probe_token == self.active_probe_token {
                if let CircuitState::HalfOpen { probe_in_flight } = &mut self.circuit {
                    *probe_in_flight = false;
                }
                self.active_probe_token = None;
            }
            return None;
        }

        self.total_failures = self.total_failures.saturating_add(1);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.push_outcome(false, cfg.error_window_size);

        if err == UpstreamErrorKind::RateLimited {
            self.total_rate_limits = self.total_rate_limits.saturating_add(1);
            self.consecutive_rate_limits = self.consecutive_rate_limits.saturating_add(1);
        }

        if headers.remaining_requests.is_some() {
            self.remaining_requests = headers.remaining_requests;
        }
        if headers.remaining_tokens.is_some() {
            self.remaining_tokens = headers.remaining_tokens;
        }

        let prev_eff = self.effective_state(now);
        let was_half_open = matches!(self.circuit, CircuitState::HalfOpen { .. });

        let immediate_open = matches!(
            err,
            UpstreamErrorKind::QuotaExhausted | UpstreamErrorKind::AuthFailed
        ) || (matches!(
            err,
            UpstreamErrorKind::RateLimited | UpstreamErrorKind::Overloaded
        ) && headers.effective_cooldown_secs().is_some());

        let should_open = was_half_open
            || immediate_open
            || self.consecutive_failures >= cfg.failure_threshold_to_open.max(1);

        if !should_open {
            return None;
        }

        let cooldown_secs = match err {
            UpstreamErrorKind::QuotaExhausted | UpstreamErrorKind::AuthFailed => {
                cfg.quota_cooldown_secs.max(1)
            }
            _ => {
                if let Some(hint_secs) = headers.effective_cooldown_secs() {
                    hint_secs.clamp(1, cfg.max_cooldown_secs.max(1))
                } else {
                    let exp = self.consecutive_failures.saturating_sub(1).min(10);
                    let backoff = cfg.base_cooldown_secs.max(1).saturating_mul(1u64 << exp);
                    backoff.min(cfg.max_cooldown_secs.max(1))
                }
            }
        };

        self.circuit = CircuitState::Open {
            opened_at: now,
            cooldown_until: now + Duration::seconds(cooldown_secs as i64),
            reason: err,
        };

        Some(CircuitTransition {
            provider_id: self.provider_id.clone(),
            from: prev_eff,
            to: EffectiveCircuitState::Open,
            reason: Some(err),
            cooldown_secs: Some(cooldown_secs),
        })
    }

    /// Explicitly releases a `HalfOpen` canary probe slot without recording a success or failure
    /// (used for `CallerFault` 4xx, cancellation, or drop-on-panic).
    pub fn release_probe_without_outcome(&mut self, probe_token: Option<u64>, now: OffsetDateTime) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.last_updated_at = Some(now);
        if probe_token.is_some() && probe_token == self.active_probe_token {
            if let CircuitState::HalfOpen { probe_in_flight } = &mut self.circuit {
                *probe_in_flight = false;
            }
            self.active_probe_token = None;
        }
    }

    /// Sliding error rate in `[0.0, 1.0]`.
    #[must_use]
    pub fn error_rate(&self) -> f64 {
        if self.recent_outcomes.is_empty() {
            return 0.0;
        }
        let failures = self.recent_outcomes.iter().filter(|ok| !**ok).count();
        (failures as f64) / (self.recent_outcomes.len() as f64)
    }

    /// Peak-EWMA score (lower is better), weighting interactive TTFT when available:
    /// `(0.65 * ewma_ttft_ms + 0.35 * ewma_latency_ms) * (in_flight + 1) * (1 + 3 * error_rate)`.
    #[must_use]
    pub fn peak_ewma_score(&self) -> f64 {
        self.peak_ewma_score_with_default(ProviderHealthConfig::default().default_latency_ms)
    }

    #[must_use]
    pub fn peak_ewma_score_with_default(&self, default_latency_ms: f64) -> f64 {
        let lat = if self.ewma_latency_ms.is_finite() && self.ewma_latency_ms > 0.0 {
            self.ewma_latency_ms
        } else {
            default_latency_ms.max(1.0)
        };
        let base_lat =
            if self.has_ttft_sample && self.ewma_ttft_ms.is_finite() && self.ewma_ttft_ms > 0.0 {
                0.65 * self.ewma_ttft_ms + 0.35 * lat
            } else {
                lat
            };
        base_lat * (f64::from(self.in_flight) + 1.0) * (1.0 + 3.0 * self.error_rate())
    }

    /// Remaining cooldown seconds at `now` (`0` if not in `Open` cooldown).
    #[must_use]
    pub fn cooldown_remaining_secs(&self, now: OffsetDateTime) -> u64 {
        match &self.circuit {
            CircuitState::Open { cooldown_until, .. } if now < *cooldown_until => {
                ((*cooldown_until - now).whole_seconds().max(1)) as u64
            }
            _ => 0,
        }
    }

    fn push_outcome(&mut self, ok: bool, window_size: usize) {
        let cap = window_size.max(1);
        if self.recent_outcomes.len() >= cap {
            self.recent_outcomes.pop_front();
        }
        self.recent_outcomes.push_back(ok);
    }
}

/// Output of [`rank_candidates_by_health`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedCandidates {
    pub ordered_indices: Vec<usize>,
    pub skipped_indices: Vec<usize>,
    pub min_retry_after_secs: Option<u64>,
}

/// Computes a deterministic prefix-affinity key from `workflow_id` and the leading
/// `system`/`developer` prompt prefix (up to 4 KiB).
#[must_use]
pub fn prefix_affinity_key(
    workflow_id: Option<WorkflowId>,
    messages: &[serde_json::Value],
) -> String {
    let mut buf = String::new();
    if let Some(wf) = workflow_id {
        buf.push_str(&wf.as_uuid().to_string());
        buf.push('\n');
    }
    for msg in messages {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(role, "system" | "developer") {
            break;
        }
        buf.push_str(role);
        buf.push(':');
        if let Some(content) = msg.get("content") {
            let text = match content {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            buf.push_str(&text);
        }
        buf.push('\n');
        if buf.len() >= 4096 {
            buf.truncate(buf.floor_char_boundary(4096));
            break;
        }
    }
    sha256_hex(buf.as_bytes())
}

/// Ranks eligible candidate `(original_index, provider_id, cost_tier)` entries by Peak-EWMA
/// health, excluding `Open` or probe-busy providers and optionally preserving cost-tier order.
#[must_use]
pub fn rank_candidates_by_health(
    candidates: &[(usize, &str, ModelCostTier)],
    health_map: &BTreeMap<String, ProviderHealthState>,
    now: OffsetDateTime,
    preserve_tier_order: bool,
) -> RankedCandidates {
    rank_candidates_with_affinity(
        candidates,
        health_map,
        now,
        preserve_tier_order,
        None,
        1.0,
        u32::MAX,
    )
}

/// Ranks eligible candidates with bounded prefix-affinity sticky routing:
/// when `preferred_provider` has `CircuitState::Closed` and `in_flight < max_sticky_in_flight`,
/// multiplies its Peak-EWMA score by `sticky_bonus_factor` (default `0.75`).
#[must_use]
pub fn rank_candidates_with_affinity(
    candidates: &[(usize, &str, ModelCostTier)],
    health_map: &BTreeMap<String, ProviderHealthState>,
    now: OffsetDateTime,
    preserve_tier_order: bool,
    preferred_provider: Option<&str>,
    sticky_bonus_factor: f64,
    max_sticky_in_flight: u32,
) -> RankedCandidates {
    rank_candidates_with_affinity_and_default(
        candidates,
        health_map,
        now,
        preserve_tier_order,
        preferred_provider,
        sticky_bonus_factor,
        max_sticky_in_flight,
        ProviderHealthConfig::default().default_latency_ms,
    )
}

#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn rank_candidates_with_affinity_and_default(
    candidates: &[(usize, &str, ModelCostTier)],
    health_map: &BTreeMap<String, ProviderHealthState>,
    now: OffsetDateTime,
    preserve_tier_order: bool,
    preferred_provider: Option<&str>,
    sticky_bonus_factor: f64,
    max_sticky_in_flight: u32,
    default_latency_ms: f64,
) -> RankedCandidates {
    let fallback_lat = if default_latency_ms.is_finite() && default_latency_ms > 0.0 {
        default_latency_ms
    } else {
        ProviderHealthConfig::default().default_latency_ms
    };
    let mut tier_order: Vec<ModelCostTier> = Vec::new();
    for (_, _, tier) in candidates {
        if !tier_order.contains(tier) {
            tier_order.push(*tier);
        }
    }

    let bonus = if sticky_bonus_factor.is_finite() {
        sticky_bonus_factor.clamp(0.1, 1.0)
    } else {
        0.75
    };
    let mut dispatchable: Vec<(usize, f64, usize)> = Vec::new();
    let mut skipped_indices: Vec<usize> = Vec::new();
    let mut min_retry_after: Option<u64> = None;

    for (orig_idx, provider_id, tier) in candidates {
        if let Some(st) = health_map.get(*provider_id) {
            let blocked = match &st.circuit {
                CircuitState::Open { cooldown_until, .. } if now < *cooldown_until => {
                    let rem = ((*cooldown_until - now).whole_seconds().max(1)) as u64;
                    min_retry_after = Some(min_retry_after.map_or(rem, |m| m.min(rem)));
                    true
                }
                CircuitState::HalfOpen {
                    probe_in_flight: true,
                } => {
                    min_retry_after = Some(min_retry_after.map_or(1, |m| m.min(1)));
                    true
                }
                _ => false,
            };
            if blocked {
                skipped_indices.push(*orig_idx);
                continue;
            }
            let tier_group = if preserve_tier_order {
                tier_order.iter().position(|t| t == tier).unwrap_or(0)
            } else {
                0
            };
            let mut score = st.peak_ewma_score_with_default(fallback_lat);
            if preferred_provider == Some(*provider_id)
                && matches!(st.circuit, CircuitState::Closed)
                && st.in_flight < max_sticky_in_flight
            {
                score *= bonus;
            }
            dispatchable.push((tier_group, score, *orig_idx));
        } else {
            let tier_group = if preserve_tier_order {
                tier_order.iter().position(|t| t == tier).unwrap_or(0)
            } else {
                0
            };
            let mut score = fallback_lat;
            if preferred_provider == Some(*provider_id) {
                score *= bonus;
            }
            dispatchable.push((tier_group, score, *orig_idx));
        }
    }

    dispatchable.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    RankedCandidates {
        ordered_indices: dispatchable.into_iter().map(|(_, _, idx)| idx).collect(),
        skipped_indices,
        min_retry_after_secs: min_retry_after,
    }
}

/// Cross-replica provider cooldown synchronization signal (legacy seconds-precision payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCooldownSignal {
    pub origin_instance_id: String,
    pub provider_id: String,
    pub cooldown_until_unix_secs: i64,
    pub reason: String,
}

/// Strictly typed JSON payload for multi-replica `pg_notify` provider cooldown sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCooldownNotification {
    pub provider_id: String,
    pub cooldown_until_unix_ms: i64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_replica_id: Option<String>,
}

impl ProviderCooldownNotification {
    #[must_use]
    pub fn from_signal(sig: &ProviderCooldownSignal) -> Self {
        Self {
            provider_id: sig.provider_id.clone(),
            cooldown_until_unix_ms: sig.cooldown_until_unix_secs.saturating_mul(1000),
            reason: sig.reason.clone(),
            source_replica_id: if sig.origin_instance_id.is_empty() {
                None
            } else {
                Some(sig.origin_instance_id.clone())
            },
        }
    }

    #[must_use]
    pub fn to_signal(&self) -> ProviderCooldownSignal {
        ProviderCooldownSignal {
            origin_instance_id: self.source_replica_id.clone().unwrap_or_default(),
            provider_id: self.provider_id.clone(),
            cooldown_until_unix_secs: self.cooldown_until_unix_ms.div_euclid(1000),
            reason: self.reason.clone(),
        }
    }

    /// Parses a JSON payload into [`ProviderCooldownNotification`], returning `None` on
    /// malformed payloads or legacy double-wrapped strings.
    #[must_use]
    pub fn parse_json(payload: &str) -> Option<Self> {
        let trimmed = payload.trim();
        if !trimmed.starts_with('{') {
            return None;
        }
        serde_json::from_str::<Self>(trimmed)
            .ok()
            .filter(|n| !n.provider_id.trim().is_empty())
    }
}

/// Configuration for per-provider AIMD adaptive concurrency control (pure, zero I/O).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AimdConfig {
    pub min_limit: usize,
    pub initial_limit: usize,
    pub max_limit: usize,
    pub additive_step: usize,
    pub multiplicative_beta: f64,
    pub low_remaining_threshold: u32,
}

impl Default for AimdConfig {
    fn default() -> Self {
        Self {
            min_limit: 1,
            initial_limit: 8,
            max_limit: 64,
            additive_step: 1,
            multiplicative_beta: 0.5,
            low_remaining_threshold: 2,
        }
    }
}

/// Pure deterministic per-provider AIMD concurrency limiter state.
#[derive(Debug, Clone)]
pub struct AimdLimiterState {
    cfg: AimdConfig,
    current_limit: usize,
    in_flight: usize,
}

impl AimdLimiterState {
    #[must_use]
    pub fn new(cfg: AimdConfig) -> Self {
        let min_l = cfg.min_limit.max(1);
        let max_l = cfg.max_limit.max(min_l);
        let init_l = cfg.initial_limit.clamp(min_l, max_l);
        Self {
            cfg: AimdConfig {
                min_limit: min_l,
                initial_limit: init_l,
                max_limit: max_l,
                additive_step: cfg.additive_step.max(1),
                multiplicative_beta: if cfg.multiplicative_beta.is_finite() {
                    cfg.multiplicative_beta.clamp(0.1, 0.99)
                } else {
                    0.5
                },
                low_remaining_threshold: cfg.low_remaining_threshold,
            },
            current_limit: init_l,
            in_flight: 0,
        }
    }

    #[must_use]
    pub fn current_limit(&self) -> usize {
        self.current_limit
    }

    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    #[must_use]
    pub fn can_acquire(&self) -> bool {
        self.in_flight < self.current_limit
    }

    pub fn try_acquire(&mut self) -> bool {
        if self.in_flight < self.current_limit {
            self.in_flight = self.in_flight.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn release(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    /// Updates concurrency after an upstream `2xx` response.
    ///
    /// Returns `true` if `remaining_requests == Some(0)` (signaling proactive cooldown needed).
    pub fn on_success(&mut self, remaining_requests: Option<u32>) -> bool {
        if remaining_requests == Some(0) {
            self.current_limit = self.cfg.min_limit;
            return true;
        }
        if let Some(rem) = remaining_requests {
            if rem <= self.cfg.low_remaining_threshold {
                // Hold steady to avoid ramping into an imminent 429.
                return false;
            }
        }
        self.current_limit = self
            .current_limit
            .saturating_add(self.cfg.additive_step)
            .min(self.cfg.max_limit);
        false
    }

    /// Multiplicative decrease on upstream `429` rate limit.
    pub fn on_rate_limited(&mut self) {
        self.multiplicative_decrease();
    }

    /// Multiplicative decrease on upstream `5xx` / transient overload.
    pub fn on_transient_overload(&mut self) {
        self.multiplicative_decrease();
    }

    /// Explicit NO-OP: caller `4xx` faults MUST NOT shrink provider concurrency.
    pub fn on_caller_fault(&mut self) {}

    fn multiplicative_decrease(&mut self) {
        let reduced = ((self.current_limit as f64) * self.cfg.multiplicative_beta).floor() as usize;
        self.current_limit = reduced.max(self.cfg.min_limit);
    }
}

impl Default for AimdLimiterState {
    fn default() -> Self {
        Self::new(AimdConfig::default())
    }
}

impl ProviderHealthState {
    /// Monotonically applies a remote cooldown signal, opening or extending the circuit cooldown
    /// without ever shortening an existing longer cooldown. Returns `true` if updated.
    pub fn apply_remote_cooldown(
        &mut self,
        cooldown_until: OffsetDateTime,
        reason: &str,
        now: OffsetDateTime,
    ) -> bool {
        if cooldown_until <= now {
            return false;
        }
        let parsed_reason = serde_json::from_value::<UpstreamErrorKind>(serde_json::Value::String(
            reason.to_string(),
        ))
        .unwrap_or_else(|_| match reason.to_ascii_lowercase().as_str() {
            "quota_exhausted" | "quotaexhausted" => UpstreamErrorKind::QuotaExhausted,
            "overloaded" => UpstreamErrorKind::Overloaded,
            "server_transient" | "servertransient" => UpstreamErrorKind::ServerTransient,
            "auth_failed" | "authfailed" => UpstreamErrorKind::AuthFailed,
            _ => UpstreamErrorKind::RateLimited,
        });
        match &self.circuit {
            CircuitState::Open {
                cooldown_until: existing,
                ..
            } if *existing >= cooldown_until => false,
            _ => {
                self.circuit = CircuitState::Open {
                    opened_at: now,
                    cooldown_until,
                    reason: parsed_reason,
                };
                true
            }
        }
    }
}
