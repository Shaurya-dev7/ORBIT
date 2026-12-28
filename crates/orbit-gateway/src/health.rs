//! Thread-safe kernel-wide `ProviderHealthRegistry` with RAII `DispatchGuard`
//! backed by `orbit_core::provider_health` (`Peak-EWMA` + 3-state circuit breaker).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use orbit_core::{
    CircuitState, CircuitTransition, DispatchPermit, EffectiveCircuitState, ModelCostTier,
    OrbitClock, ParsedRateLimitHint, ProviderCircuitMode, ProviderCircuitOverride,
    ProviderCooldownSignal, ProviderHealthConfig, ProviderHealthState, RankedCandidates,
    UpstreamErrorKind,
};
use orbit_state::SystemClock;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub type CooldownPublisher = Arc<dyn Fn(ProviderCooldownSignal) + Send + Sync>;

/// Read-only point-in-time health snapshot for a single provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderHealthSnapshot {
    pub provider_id: String,
    pub circuit_state: String,
    pub ewma_latency_ms: f64,
    pub ewma_ttft_ms: f64,
    pub ewma_tpot_ms: f64,
    pub error_rate: f64,
    pub in_flight: u32,
    pub cooldown_remaining_secs: u64,
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub total_requests: u64,
    pub total_failures: u64,
    pub total_rate_limits: u64,
    pub peak_ewma_score: f64,
}

/// Thread-safe kernel-wide provider health registry shared across all concurrent tasks.
pub struct ProviderHealthRegistry {
    instance_id: String,
    cfg: ProviderHealthConfig,
    states: Arc<RwLock<BTreeMap<String, ProviderHealthState>>>,
    manual_overrides: Arc<RwLock<BTreeMap<String, ProviderCircuitOverride>>>,
    publisher: RwLock<Option<CooldownPublisher>>,
    clock: Arc<dyn OrbitClock>,
}

impl Default for ProviderHealthRegistry {
    fn default() -> Self {
        Self::new(ProviderHealthConfig::default())
    }
}

impl ProviderHealthRegistry {
    #[must_use]
    pub fn new(cfg: ProviderHealthConfig) -> Self {
        Self::with_instance_id(Uuid::new_v4().to_string(), cfg)
    }

    #[must_use]
    pub fn with_instance_id(instance_id: impl Into<String>, cfg: ProviderHealthConfig) -> Self {
        Self {
            instance_id: instance_id.into(),
            cfg,
            states: Arc::new(RwLock::new(BTreeMap::new())),
            manual_overrides: Arc::new(RwLock::new(BTreeMap::new())),
            publisher: RwLock::new(None),
            clock: Arc::new(SystemClock),
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn OrbitClock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn clock(&self) -> &Arc<dyn OrbitClock> {
        &self.clock
    }

    #[must_use]
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn set_cooldown_publisher(&self, publisher: CooldownPublisher) {
        if let Ok(mut guard) = self.publisher.write() {
            *guard = Some(publisher);
        }
    }

    /// Applies a remote [`ProviderCooldownSignal`], ignoring self-echoes and never shortening
    /// an existing longer cooldown.
    pub fn apply_remote_cooldown(
        &self,
        signal: &ProviderCooldownSignal,
        now: OffsetDateTime,
    ) -> bool {
        if signal.origin_instance_id == self.instance_id {
            return false;
        }
        let Ok(cooldown_until) =
            OffsetDateTime::from_unix_timestamp(signal.cooldown_until_unix_secs)
        else {
            return false;
        };
        let mut guard = self.states.write().expect("provider health lock poisoned");
        let entry = guard
            .entry(signal.provider_id.clone())
            .or_insert_with(|| ProviderHealthState::new(&signal.provider_id, &self.cfg));
        entry.apply_remote_cooldown(cooldown_until, &signal.reason, now)
    }

    #[must_use]
    pub fn config(&self) -> ProviderHealthConfig {
        self.cfg
    }

    /// Sets or clears a manual circuit override for `override_cfg.provider_id`.
    pub fn set_manual_override(&self, override_cfg: ProviderCircuitOverride) {
        let mut guard = self
            .manual_overrides
            .write()
            .expect("manual_overrides lock poisoned");
        if override_cfg.mode == ProviderCircuitMode::Auto {
            guard.remove(&override_cfg.provider_id);
        } else {
            guard.insert(override_cfg.provider_id.clone(), override_cfg);
        }
    }

    /// Returns the active (unexpired) manual override for `provider_id`, if any.
    #[must_use]
    pub fn get_manual_override(
        &self,
        provider_id: &str,
        now: OffsetDateTime,
    ) -> Option<ProviderCircuitOverride> {
        let guard = self
            .manual_overrides
            .read()
            .expect("manual_overrides lock poisoned");
        guard
            .get(provider_id)
            .filter(|ov| ov.expires_at.map(|exp| exp > now).unwrap_or(true))
            .cloned()
    }

    /// Lists live health snapshots alongside any active manual override for each provider ID.
    #[must_use]
    pub fn list_provider_admin_statuses(
        &self,
        provider_ids: &[String],
        now: OffsetDateTime,
    ) -> Vec<(ProviderHealthSnapshot, Option<ProviderCircuitOverride>)> {
        let mut all_ids: std::collections::BTreeSet<String> =
            provider_ids.iter().cloned().collect();
        if let Ok(states) = self.states.read() {
            all_ids.extend(states.keys().cloned());
        }
        if let Ok(ov) = self.manual_overrides.read() {
            all_ids.extend(ov.keys().cloned());
        }
        all_ids
            .into_iter()
            .map(|pid| {
                let snap = self.snapshot_provider(&pid, now);
                let ov = self.get_manual_override(&pid, now);
                (snap, ov)
            })
            .collect()
    }

    /// Attempts to acquire a dispatch permit for `provider_id`, returning an RAII [`DispatchGuard`].
    pub fn try_acquire(
        &self,
        provider_id: &str,
        now: OffsetDateTime,
    ) -> Result<DispatchGuard, DispatchPermit> {
        if let Some(ov) = self.get_manual_override(provider_id, now) {
            match ov.mode {
                ProviderCircuitMode::ForceOpen => {
                    let retry_after_secs = ov
                        .expires_at
                        .map(|e| (e - now).whole_seconds().max(1) as u64)
                        .unwrap_or(300);
                    return Err(DispatchPermit::BlockedCooldown { retry_after_secs });
                }
                ProviderCircuitMode::ForceClosed => {
                    let mut guard = self.states.write().expect("provider health lock poisoned");
                    let entry = guard
                        .entry(provider_id.to_string())
                        .or_insert_with(|| ProviderHealthState::new(provider_id, &self.cfg));
                    entry.in_flight = entry.in_flight.saturating_add(1);
                    let pub_cb = self.publisher.read().ok().and_then(|g| g.clone());
                    return Ok(DispatchGuard {
                        provider_id: provider_id.to_string(),
                        instance_id: self.instance_id.clone(),
                        probe_token: None,
                        cfg: self.cfg,
                        states: Arc::clone(&self.states),
                        publisher: pub_cb,
                        finished: false,
                    });
                }
                ProviderCircuitMode::Auto => {}
            }
        }
        let mut guard = self.states.write().expect("provider health lock poisoned");
        let entry = guard
            .entry(provider_id.to_string())
            .or_insert_with(|| ProviderHealthState::new(provider_id, &self.cfg));
        match entry.try_acquire_dispatch_with_token(now) {
            (DispatchPermit::Allowed | DispatchPermit::HalfOpenProbe, probe_token) => {
                let pub_cb = self.publisher.read().ok().and_then(|g| g.clone());
                Ok(DispatchGuard {
                    provider_id: provider_id.to_string(),
                    instance_id: self.instance_id.clone(),
                    probe_token,
                    cfg: self.cfg,
                    states: Arc::clone(&self.states),
                    publisher: pub_cb,
                    finished: false,
                })
            }
            (blocked, _) => Err(blocked),
        }
    }

    /// Re-ranks eligible `(original_index, provider_id, cost_tier)` candidates by Peak-EWMA health.
    #[must_use]
    pub fn rank_candidates(
        &self,
        candidates: &[(usize, String, ModelCostTier)],
        now: OffsetDateTime,
        preserve_tier_order: bool,
    ) -> RankedCandidates {
        self.rank_candidates_with_affinity(
            candidates,
            now,
            preserve_tier_order,
            None,
            1.0,
            u32::MAX,
        )
    }

    /// Re-ranks eligible candidates with bounded prefix-affinity sticky routing.
    #[must_use]
    pub fn rank_candidates_with_affinity(
        &self,
        candidates: &[(usize, String, ModelCostTier)],
        now: OffsetDateTime,
        preserve_tier_order: bool,
        preferred_provider: Option<&str>,
        sticky_bonus_factor: f64,
        max_sticky_in_flight: u32,
    ) -> RankedCandidates {
        let mut skipped_force_open: Vec<usize> = Vec::new();
        let mut min_force_open_retry: Option<u64> = None;
        let filtered: Vec<(usize, String, ModelCostTier)> = candidates
            .iter()
            .filter(|(idx, pid, _)| {
                if let Some(ov) = self.get_manual_override(pid, now) {
                    if matches!(ov.mode, ProviderCircuitMode::ForceOpen) {
                        let rem = ov
                            .expires_at
                            .map(|e| (e - now).whole_seconds().max(1) as u64)
                            .unwrap_or(300);
                        min_force_open_retry =
                            Some(min_force_open_retry.map_or(rem, |m| m.min(rem)));
                        skipped_force_open.push(*idx);
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();
        if filtered.is_empty() {
            return RankedCandidates {
                ordered_indices: Vec::new(),
                skipped_indices: skipped_force_open,
                min_retry_after_secs: min_force_open_retry,
            };
        }
        let borrowed: Vec<(usize, &str, ModelCostTier)> = filtered
            .iter()
            .map(|(idx, pid, tier)| (*idx, pid.as_str(), *tier))
            .collect();
        let guard = self.states.read().expect("provider health lock poisoned");
        let mut ranked = orbit_core::rank_candidates_with_affinity_and_default(
            &borrowed,
            &guard,
            now,
            preserve_tier_order,
            preferred_provider,
            sticky_bonus_factor,
            max_sticky_in_flight,
            self.cfg.default_latency_ms,
        );
        if !skipped_force_open.is_empty() {
            ranked.skipped_indices.extend(skipped_force_open);
            ranked.min_retry_after_secs = match (ranked.min_retry_after_secs, min_force_open_retry)
            {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        ranked
    }

    /// Returns a point-in-time health snapshot for `provider_id`.
    #[must_use]
    pub fn snapshot_provider(
        &self,
        provider_id: &str,
        now: OffsetDateTime,
    ) -> ProviderHealthSnapshot {
        let guard = self.states.read().expect("provider health lock poisoned");
        if let Some(st) = guard.get(provider_id) {
            state_to_snapshot(st, now)
        } else {
            let fresh = ProviderHealthState::new(provider_id, &self.cfg);
            state_to_snapshot(&fresh, now)
        }
    }

    /// Returns point-in-time health snapshots for all tracked providers.
    #[must_use]
    pub fn snapshot_all(&self, now: OffsetDateTime) -> BTreeMap<String, ProviderHealthSnapshot> {
        let guard = self.states.read().expect("provider health lock poisoned");
        guard
            .iter()
            .map(|(k, st)| (k.clone(), state_to_snapshot(st, now)))
            .collect()
    }
}

/// RAII dispatch guard ensuring `in_flight` and `HalfOpen` probe slots never leak on drop/cancel.
pub struct DispatchGuard {
    provider_id: String,
    instance_id: String,
    probe_token: Option<u64>,
    cfg: ProviderHealthConfig,
    states: Arc<RwLock<BTreeMap<String, ProviderHealthState>>>,
    publisher: Option<CooldownPublisher>,
    finished: bool,
}

impl DispatchGuard {
    /// Marks the upstream call as successful and updates EWMA latency + proactive cooldowns.
    pub fn finish_success(
        self,
        latency_ms: f64,
        headers: &ParsedRateLimitHint,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.finish_success_with_metrics(latency_ms, None, None, headers, now)
    }

    fn build_cooldown_signal(
        instance_id: &str,
        provider_id: &str,
        entry: &ProviderHealthState,
        tr: &Option<CircuitTransition>,
    ) -> Option<ProviderCooldownSignal> {
        let t = tr.as_ref()?;
        if t.to != EffectiveCircuitState::Open {
            return None;
        }
        let CircuitState::Open { cooldown_until, .. } = &entry.circuit else {
            return None;
        };
        let reason_str = t
            .reason
            .and_then(|r| serde_json::to_value(r).ok())
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "rate_limited".to_string());
        Some(ProviderCooldownSignal {
            origin_instance_id: instance_id.to_string(),
            provider_id: provider_id.to_string(),
            cooldown_until_unix_secs: cooldown_until.unix_timestamp(),
            reason: reason_str,
        })
    }

    /// Marks the upstream call as successful with optional TTFT and completion token count
    /// to update rolling EWMA TTFT and TPOT alongside total latency.
    pub fn finish_success_with_metrics(
        mut self,
        latency_ms: f64,
        ttft_ms: Option<f64>,
        completion_tokens: Option<u64>,
        headers: &ParsedRateLimitHint,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.finished = true;
        let (transition, cooldown_signal) = {
            let mut guard = self.states.write().expect("provider health lock poisoned");
            let entry = guard
                .entry(self.provider_id.clone())
                .or_insert_with(|| ProviderHealthState::new(&self.provider_id, &self.cfg));
            let tr = entry.record_success_with_metrics(
                latency_ms,
                ttft_ms,
                completion_tokens,
                headers,
                &self.cfg,
                now,
            );
            let sig = Self::build_cooldown_signal(&self.instance_id, &self.provider_id, entry, &tr);
            (tr, sig)
        };
        if let (Some(sig), Some(pub_cb)) = (cooldown_signal, self.publisher.as_ref()) {
            pub_cb(sig);
        }
        transition
    }

    /// Marks the upstream call as failed and updates circuit state if `err.is_provider_fault()`.
    pub fn finish_failure(
        mut self,
        err: UpstreamErrorKind,
        headers: &ParsedRateLimitHint,
        now: OffsetDateTime,
    ) -> Option<CircuitTransition> {
        self.finished = true;
        let (transition, cooldown_signal) = {
            let mut guard = self.states.write().expect("provider health lock poisoned");
            let entry = guard
                .entry(self.provider_id.clone())
                .or_insert_with(|| ProviderHealthState::new(&self.provider_id, &self.cfg));
            let tr = entry.record_failure_for_probe(self.probe_token, err, headers, &self.cfg, now);
            let sig = Self::build_cooldown_signal(&self.instance_id, &self.provider_id, entry, &tr);
            (tr, sig)
        };
        if let (Some(sig), Some(pub_cb)) = (cooldown_signal, self.publisher.as_ref()) {
            pub_cb(sig);
        }
        transition
    }
}

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Ok(mut guard) = self.states.write() {
            if let Some(entry) = guard.get_mut(&self.provider_id) {
                entry.in_flight = entry.in_flight.saturating_sub(1);
                if self.probe_token.is_some() && self.probe_token == entry.active_probe_token {
                    if let CircuitState::HalfOpen { probe_in_flight } = &mut entry.circuit {
                        *probe_in_flight = false;
                    }
                    entry.active_probe_token = None;
                }
            }
        }
    }
}

fn state_to_snapshot(st: &ProviderHealthState, now: OffsetDateTime) -> ProviderHealthSnapshot {
    let circuit_state = match st.effective_state(now) {
        EffectiveCircuitState::Closed => "closed",
        EffectiveCircuitState::Open => "open",
        EffectiveCircuitState::HalfOpen => "half_open",
    }
    .to_string();

    ProviderHealthSnapshot {
        provider_id: st.provider_id.clone(),
        circuit_state,
        ewma_latency_ms: st.ewma_latency_ms,
        ewma_ttft_ms: st.ewma_ttft_ms,
        ewma_tpot_ms: st.ewma_tpot_ms,
        error_rate: st.error_rate(),
        in_flight: st.in_flight,
        cooldown_remaining_secs: st.cooldown_remaining_secs(now),
        remaining_requests: st.remaining_requests,
        remaining_tokens: st.remaining_tokens,
        total_requests: st.total_requests,
        total_failures: st.total_failures,
        total_rate_limits: st.total_rate_limits,
        peak_ewma_score: st.peak_ewma_score(),
    }
}
