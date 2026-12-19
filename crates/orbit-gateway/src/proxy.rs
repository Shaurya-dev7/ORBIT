//! Mandatory Out-of-Band LLM Syscall Gateway (`REQ-TSK-003`, `REQ-RES-002`, `REQ-RES-003`, `REQ-REC-003`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::{
    builtin_provider_presets, compute_llm_cache_key, evaluate_budget_pressure, is_cache_eligible,
    resolve_provider_and_model, select_model, BudgetDelta, BudgetLimits, BudgetPolicyThresholds,
    BudgetPressureState, BudgetScope, BudgetThresholds, BudgetTier, CallFingerprint, Capability,
    CheckpointKind, CheckpointRecord, ContentDigest, CoreError, EventKind, ExecutionMode,
    ModelSpec, NanoUsd, PayloadRef, ProviderAuthScheme, ProviderProtocol, ProviderQuirks,
    ProviderSpec, ReservationId, RoutingDecision, RoutingMode, RoutingPreference, StepKey, TaskId,
    TaskState, TaskTransitionTrigger, ThresholdCrossed, UsageSource, WatchdogConfig,
    WatchdogOperationKind, WatchdogVerdict, WildcardPolicy, WorkflowId,
};
use orbit_protocol::{LlmCachePolicy, TaskPriority};
use orbit_state::{
    PutCachedLlmParams, RecordEventParams, SettleLlmCallParams, StateError, StateStore,
    UsageRecordParams,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use time::OffsetDateTime;
use tokio::sync::Mutex;
use tracing::Instrument;
use uuid::Uuid;

use crate::breaker::{CircuitBreakerTripped, LoopCircuitBreaker, VelocityWatchdog};
use crate::pricing::{ModelRate, PricingTable};
use crate::shaper::RateLimitShaper;
use crate::vault::SecretVault;

#[derive(Debug, Error)]
pub enum GatewayError {
    #[error(transparent)]
    Core(#[from] CoreError),

    #[error(transparent)]
    State(#[from] StateError),

    #[error("circuit breaker tripped for task {0:?}: {1} consecutive identical calls")]
    CircuitBreakerTripped(TaskId, u32),

    #[error("upstream provider error ({status}): {message}")]
    Upstream {
        status: u16,
        message: String,
        retryable: bool,
    },
}

/// Request passed to [`LlmGateway::chat_completions`].
#[derive(Debug, Clone)]
pub struct LlmProxyRequest {
    pub task_id: TaskId,
    pub attempt_epoch: orbit_core::AttemptEpoch,
    pub step_key: Option<StepKey>,
    pub priority: TaskPriority,
    pub body: serde_json::Value,
}

/// Response returned by [`LlmGateway::chat_completions`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmProxyResponse {
    pub body: serde_json::Value,
    pub replayed: bool,
    pub cache_hit: bool,
    pub selected_model: String,
    pub fallback_used: bool,
    pub execution_mode: ExecutionMode,
    pub cost_nano_usd: NanoUsd,
}

/// Gateway configuration.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub upstream_url: String,
    pub provider_name: String,
    pub fleet_limits: BudgetLimits,
    pub thresholds: BudgetThresholds,
    pub max_identical_calls: u32,
    pub default_max_output_tokens: u64,
    pub request_timeout_ms: u64,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            upstream_url: "https://api.openai.com/v1".to_string(),
            provider_name: "openai".to_string(),
            fleet_limits: BudgetLimits::default(),
            thresholds: BudgetThresholds::new(Some(70), Some(85), Some(100))
                .expect("valid default thresholds"),
            max_identical_calls: 3,
            default_max_output_tokens: 256,
            request_timeout_ms: 120_000,
        }
    }
}

struct ActiveReservation {
    workflow_id: WorkflowId,
    task_id: TaskId,
    estimated: BudgetDelta,
}

/// Thread-safe, atomic 3-tier (`Fleet -> Workflow -> Task`) budget coordinator.
pub struct BudgetCoordinator {
    fleet: BudgetTier,
    workflows: HashMap<WorkflowId, BudgetTier>,
    tasks: HashMap<TaskId, BudgetTier>,
    active: HashMap<ReservationId, ActiveReservation>,
    thresholds: BudgetThresholds,
}

impl BudgetCoordinator {
    pub fn new(
        fleet_limits: BudgetLimits,
        thresholds: BudgetThresholds,
    ) -> Result<Self, CoreError> {
        let fleet = BudgetTier::new(BudgetScope::Fleet, fleet_limits, thresholds)?;
        Ok(Self {
            fleet,
            workflows: HashMap::new(),
            tasks: HashMap::new(),
            active: HashMap::new(),
            thresholds,
        })
    }

    pub fn reserve(
        &mut self,
        res_id: ReservationId,
        workflow_id: WorkflowId,
        task_id: TaskId,
        wf_limits: BudgetLimits,
        task_limits: BudgetLimits,
        estimated: BudgetDelta,
    ) -> Result<(), CoreError> {
        if !self.workflows.contains_key(&workflow_id) {
            self.workflows.insert(
                workflow_id,
                BudgetTier::new(BudgetScope::Workflow, wf_limits, self.thresholds)?,
            );
        }
        if !self.tasks.contains_key(&task_id) {
            self.tasks.insert(
                task_id,
                BudgetTier::new(BudgetScope::Task, task_limits, self.thresholds)?,
            );
        }

        // Phase 1: Validate all 3 tiers read-only BEFORE mutating any tier
        self.tasks[&task_id].check_reserve(estimated)?;
        self.workflows[&workflow_id].check_reserve(estimated)?;
        self.fleet.check_reserve(estimated)?;

        // Phase 2: Commit reservation atomically
        self.tasks.get_mut(&task_id).unwrap().reserved =
            self.tasks[&task_id].reserved.checked_add(estimated)?;
        self.workflows.get_mut(&workflow_id).unwrap().reserved = self.workflows[&workflow_id]
            .reserved
            .checked_add(estimated)?;
        self.fleet.reserved = self.fleet.reserved.checked_add(estimated)?;
        self.active.insert(
            res_id,
            ActiveReservation {
                workflow_id,
                task_id,
                estimated,
            },
        );
        Ok(())
    }

    pub fn settle(
        &mut self,
        res_id: ReservationId,
        actual: BudgetDelta,
    ) -> Result<(BudgetDelta, Vec<ThresholdCrossed>), CoreError> {
        let res = self
            .active
            .remove(&res_id)
            .ok_or(CoreError::BudgetReservationNotFound {
                reservation_id: res_id,
            })?;

        let t = self.tasks.get_mut(&res.task_id).unwrap();
        let w = self.workflows.get_mut(&res.workflow_id).unwrap();
        let f = &mut self.fleet;

        t.reserved = t.reserved.checked_sub(res.estimated)?;
        t.spent = t.spent.checked_add(actual)?;
        t.overage = t
            .overage
            .checked_add(actual.saturating_sub(res.estimated))?;

        w.reserved = w.reserved.checked_sub(res.estimated)?;
        w.spent = w.spent.checked_add(actual)?;
        w.overage = w
            .overage
            .checked_add(actual.saturating_sub(res.estimated))?;

        f.reserved = f.reserved.checked_sub(res.estimated)?;
        f.spent = f.spent.checked_add(actual)?;
        f.overage = f
            .overage
            .checked_add(actual.saturating_sub(res.estimated))?;

        let mut events = Vec::new();
        events.extend(eval_thresholds(t));
        events.extend(eval_thresholds(w));
        events.extend(eval_thresholds(f));

        Ok((res.estimated.saturating_sub(actual), events))
    }

    pub fn release(&mut self, res_id: ReservationId) -> Result<BudgetDelta, CoreError> {
        let res = self
            .active
            .remove(&res_id)
            .ok_or(CoreError::BudgetReservationNotFound {
                reservation_id: res_id,
            })?;

        let t = self.tasks.get_mut(&res.task_id).unwrap();
        let w = self.workflows.get_mut(&res.workflow_id).unwrap();
        let f = &mut self.fleet;

        t.reserved = t.reserved.checked_sub(res.estimated)?;
        w.reserved = w.reserved.checked_sub(res.estimated)?;
        f.reserved = f.reserved.checked_sub(res.estimated)?;

        Ok(res.estimated)
    }

    /// Returns total committed/spent `NanoUsd` for a workflow (used in tests/metrics).
    #[must_use]
    pub fn workflow_spent_nano_usd(&self, workflow_id: WorkflowId) -> u64 {
        self.workflows
            .get(&workflow_id)
            .map(|w| w.spent.cost_nano_usd.as_u64())
            .unwrap_or(0)
    }
}

fn eval_thresholds(tier: &mut BudgetTier) -> Vec<ThresholdCrossed> {
    let mut events = Vec::new();
    let configured = [
        (orbit_core::ThresholdKind::Warn, tier.thresholds.warn_pct),
        (
            orbit_core::ThresholdKind::RestrictExpensiveModels,
            tier.thresholds.restrict_expensive_models_pct,
        ),
        (
            orbit_core::ThresholdKind::HardStop,
            tier.thresholds.hard_stop_pct,
        ),
    ];

    for dim in orbit_core::BudgetDimension::ALL {
        let Some(cap) = tier.limits.limit_for(dim) else {
            continue;
        };
        if cap == 0 {
            continue;
        }
        let spent_val = tier.spent.get(dim);
        let pct_u128 = (u128::from(spent_val) * 100) / u128::from(cap);
        let pct = u8::try_from(pct_u128.min(100)).unwrap_or(100);

        for (kind, opt_threshold) in configured {
            let Some(threshold) = opt_threshold else {
                continue;
            };
            if pct >= threshold && tier.fired_thresholds.insert((dim, kind)) {
                events.push(ThresholdCrossed {
                    scope: tier.scope,
                    dimension: dim,
                    kind,
                    pct,
                });
            }
        }
    }
    events
}

/// Pure helper checking whether internal JSON calls should inject `chat_template_kwargs.enable_thinking = false`.
#[must_use]
pub fn should_disable_thinking_for_url(upstream_url: &str) -> bool {
    upstream_url.to_ascii_lowercase().contains("nvidia.com")
        || std::env::var("ORBIT_LLM_DISABLE_THINKING_ON_JSON")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Mandatory Out-of-Band LLM Syscall Gateway.
pub struct LlmGateway<S: StateStore + ?Sized> {
    store: Arc<S>,
    config: GatewayConfig,
    vault: Arc<SecretVault>,
    shaper: Arc<RateLimitShaper>,
    breaker: LoopCircuitBreaker,
    watchdog: Arc<VelocityWatchdog>,
    pricing: PricingTable,
    budget: Mutex<BudgetCoordinator>,
    http: reqwest::Client,
}

impl<S: StateStore + ?Sized + 'static> LlmGateway<S> {
    pub fn new(
        store: Arc<S>,
        config: GatewayConfig,
        vault: Arc<SecretVault>,
        shaper: Arc<RateLimitShaper>,
        pricing: PricingTable,
    ) -> Result<Self, CoreError> {
        let budget = BudgetCoordinator::new(config.fleet_limits, config.thresholds)?;
        let breaker = LoopCircuitBreaker::new(config.max_identical_calls);
        let wd_cfg = WatchdogConfig {
            max_identical_calls: config.max_identical_calls,
            max_stall_calls_without_progress: 12.max(config.max_identical_calls),
            ..Default::default()
        };
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(
                config.request_timeout_ms.max(1_000),
            ))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Ok(Self {
            store,
            config,
            vault,
            shaper,
            breaker,
            watchdog: Arc::new(VelocityWatchdog::new(wd_cfg)),
            pricing,
            budget: Mutex::new(budget),
            http,
        })
    }

    #[must_use]
    pub fn with_watchdog(mut self, watchdog: Arc<VelocityWatchdog>) -> Self {
        self.watchdog = watchdog;
        self
    }

    #[must_use]
    pub fn watchdog(&self) -> &Arc<VelocityWatchdog> {
        &self.watchdog
    }

    #[must_use]
    pub fn upstream_url(&self) -> &str {
        &self.config.upstream_url
    }

    #[must_use]
    pub fn vault(&self) -> &Arc<SecretVault> {
        &self.vault
    }

    #[must_use]
    pub fn shaper(&self) -> &Arc<RateLimitShaper> {
        &self.shaper
    }

    /// Returns all built-in provider presets merged with DB overrides/custom providers
    /// and environment variable overrides (`ORBIT_PROVIDER_<ID>_BASE_URL`, etc.).
    pub async fn effective_providers(&self) -> Vec<ProviderSpec> {
        let mut merged = builtin_provider_presets();
        if let Ok(db_providers) = self.store.list_providers(None).await {
            for stored in db_providers {
                if let Some(existing) = merged
                    .iter_mut()
                    .find(|p| p.provider_id == stored.spec.provider_id)
                {
                    let env_keys = existing.env_api_key_names.clone();
                    let prefixes = existing.secret_prefixes.clone();
                    *existing = stored.spec;
                    existing.env_api_key_names = env_keys;
                    existing.secret_prefixes = prefixes;
                    existing.builtin = true;
                } else {
                    merged.push(stored.spec);
                }
            }
        }
        let mut resolved: Vec<ProviderSpec> =
            merged.into_iter().map(resolve_provider_env).collect();
        // Preserve backwards compatibility for local mock/test GatewayConfig { upstream_url: "http://127.0.0.1:..." }
        // when calling unprefixed OpenAI-family models like "gpt-4o-mini" without explicit DB/env override.
        let is_loopback_cfg = self.config.upstream_url.starts_with("http://127.0.0.1")
            || self.config.upstream_url.starts_with("http://localhost");
        if is_loopback_cfg
            && std::env::var("ORBIT_PROVIDER_OPENAI_BASE_URL")
                .ok()
                .is_none_or(|v| v.is_empty())
        {
            let db_has_openai = self
                .store
                .get_provider("openai")
                .await
                .ok()
                .flatten()
                .is_some();
            if !db_has_openai {
                if let Some(oai) = resolved.iter_mut().find(|p| p.provider_id == "openai") {
                    oai.base_url = self.config.upstream_url.clone();
                }
            }
        }
        resolved
    }

    /// Returns `true` when internal JSON-only calls (`PlanningEngine`, `VerificationEngine`)
    /// should disable hosted reasoning/thinking prose (`enable_thinking: false`).
    #[must_use]
    pub fn should_disable_thinking_on_json(&self) -> bool {
        should_disable_thinking_for_url(&self.config.upstream_url)
    }

    pub fn budget(&self) -> &Mutex<BudgetCoordinator> {
        &self.budget
    }

    /// Executes the 8-step out-of-band LLM syscall pipeline.
    pub async fn chat_completions(
        &self,
        req: LlmProxyRequest,
    ) -> Result<LlmProxyResponse, GatewayError> {
        let model_hint = req
            .body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("gpt-4o-mini")
            .to_string();

        let span = tracing::info_span!(
            "orbit.llm.chat",
            "gen_ai.operation.name" = "chat",
            "gen_ai.provider.name" = %self.config.provider_name,
            "gen_ai.request.model" = %model_hint,
            "gen_ai.response.model" = tracing::field::Empty,
            "gen_ai.usage.input_tokens" = tracing::field::Empty,
            "gen_ai.usage.output_tokens" = tracing::field::Empty,
            "orbit.task_id" = %req.task_id,
            "orbit.workflow_id" = tracing::field::Empty,
            "orbit.attempt_epoch" = req.attempt_epoch.as_u64(),
            "orbit.usage_source" = tracing::field::Empty,
            "orbit.replayed" = tracing::field::Empty,
            "orbit.kernel_overhead_us" = tracing::field::Empty,
        );

        self.chat_completions_inner(req).instrument(span).await
    }

    async fn chat_completions_inner(
        &self,
        req: LlmProxyRequest,
    ) -> Result<LlmProxyResponse, GatewayError> {
        let req_start = Instant::now();
        let now = OffsetDateTime::now_utc();

        // 1. Authenticate & Fence
        let stored_task = self
            .store
            .get_task(req.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", req.task_id)))?;
        let wf_id = stored_task.record.workflow_id;
        tracing::Span::current().record("orbit.workflow_id", tracing::field::display(wf_id));
        let exec_mode = stored_task.execution_mode;

        if stored_task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: stored_task.record.state,
                to: TaskState::Running,
                reason: "LLM gateway calls require task to be in RUNNING state".to_string(),
            }
            .into());
        }

        if let Err(err) = stored_task.record.verify_epoch(req.attempt_epoch) {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(stored_task.record.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": stored_task.record.attempt_epoch,
                        "presented_epoch": req.attempt_epoch,
                    }),
                })
                .await?;
            return Err(err.into());
        }

        let wf_limits = self
            .store
            .get_workflow_limits(wf_id)
            .await?
            .unwrap_or_default();
        let cap_set = self.store.list_capability_grants(req.task_id).await?;

        // Extract optional ORBIT routing & cache policies while keeping upstream payload clean.
        let mut upstream_body = req.body.clone();
        let routing_policy_opt: Option<RoutingMode> = upstream_body
            .as_object_mut()
            .and_then(|m| m.remove("routing_policy"))
            .map(serde_json::from_value)
            .transpose()
            .map_err(StateError::Serialization)?;
        let cache_policy: LlmCachePolicy = upstream_body
            .as_object_mut()
            .and_then(|m| m.remove("cache_policy"))
            .map(serde_json::from_value)
            .transpose()
            .map_err(StateError::Serialization)?
            .unwrap_or_default();

        let requested_model = upstream_body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("gpt-4o-mini")
            .to_string();

        let effective_policy = if let Some(pol) = routing_policy_opt {
            Some(pol)
        } else if requested_model == "auto" {
            Some(RoutingMode::Automatic {
                required_capabilities: Vec::new(),
                min_context_tokens: 0,
                max_cost_tier: None,
                prefer: RoutingPreference::LowestCost,
            })
        } else {
            None
        };

        let mut catalog_models: Vec<ModelSpec> = if effective_policy.is_some() {
            self.store
                .list_models()
                .await?
                .into_iter()
                .map(|m| m.spec)
                .collect()
        } else {
            Vec::new()
        };

        let mut routing_decision: Option<RoutingDecision> = None;
        let model = if let Some(ref pol) = effective_policy {
            let policy_thresholds = BudgetPolicyThresholds {
                warn_pct: self.config.thresholds.warn_pct.unwrap_or(70),
                restrict_premium_pct: self
                    .config
                    .thresholds
                    .restrict_expensive_models_pct
                    .unwrap_or(85),
                hard_stop_pct: self.config.thresholds.hard_stop_pct.unwrap_or(100),
            };
            let task_pressure = evaluate_budget_pressure(
                stored_task.budget_usage.cost_nano_usd.as_u64(),
                stored_task.budget_limits.cost_nano_usd.map(|n| n.as_u64()),
                policy_thresholds,
            );
            let wf_spent = {
                let b = self.budget.lock().await;
                b.workflow_spent_nano_usd(wf_id)
            };
            let wf_pressure = evaluate_budget_pressure(
                wf_spent,
                wf_limits.cost_nano_usd.map(|n| n.as_u64()),
                policy_thresholds,
            );
            let restrict_premium = task_pressure == BudgetPressureState::RestrictPremium
                || wf_pressure == BudgetPressureState::RestrictPremium;

            let dec = select_model(&catalog_models, pol, &cap_set, restrict_premium, now)?;
            if let Some(obj) = upstream_body.as_object_mut() {
                obj.insert(
                    "model".to_string(),
                    serde_json::Value::String(dec.selected_model_id.clone()),
                );
            }
            let selected = dec.selected_model_id.clone();
            routing_decision = Some(dec);
            selected
        } else {
            requested_model
        };

        if !catalog_models.iter().any(|m| m.model_id == model) {
            if let Some(stored_m) = self.store.get_model(&model).await? {
                catalog_models.push(stored_m.spec);
            }
        }

        let mut decision_fallback_used = routing_decision.as_ref().is_some_and(|d| d.fallback_used);
        let selected_provider = routing_decision
            .as_ref()
            .map(|d| d.provider.clone())
            .or_else(|| {
                catalog_models
                    .iter()
                    .find(|m| m.model_id == model)
                    .map(|m| m.provider.clone())
            })
            .unwrap_or_else(|| self.config.provider_name.clone());
        let selected_rate_override = catalog_models
            .iter()
            .find(|m| m.model_id == model)
            .map(|m| ModelRate {
                input_nano_usd_per_1m: m.input_nano_usd_per_token.saturating_mul(1_000_000),
                output_nano_usd_per_1m: m.output_nano_usd_per_token.saturating_mul(1_000_000),
            });

        // 2. Capability Check
        let cap = Capability::llm(&model, WildcardPolicy::Deny)?;
        let decision = cap_set.authorize(&cap, now);
        if !decision.is_allowed() {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::CapabilityDenied,
                    detail: serde_json::json!({ "capability": cap.canonical(), "decision": decision }),
                })
                .await?;
            return Err(CoreError::CapabilityDenied {
                reason: format!("task {} lacks capability {}", req.task_id, cap.canonical()),
            }
            .into());
        }
        let cap_auth_event = RecordEventParams {
            ts: now,
            workflow_id: wf_id,
            task_id: Some(req.task_id),
            attempt_epoch: Some(req.attempt_epoch),
            execution_mode: exec_mode,
            kind: EventKind::CapabilityAuthorized,
            detail: serde_json::json!({ "capability": cap.canonical(), "grant_id": decision.grant_id() }),
        };

        let req_bytes = serde_json::to_vec(&upstream_body).map_err(StateError::Serialization)?;
        let req_digest = ContentDigest::new(hex::encode(Sha256::digest(&req_bytes)))?;

        // 3. Replay & Recorded-LLM Check ($0 Recovery / Zero-Network Replay)
        match exec_mode {
            ExecutionMode::RecordedReplay => {
                let step_key = req
                    .step_key
                    .as_ref()
                    .ok_or(CoreError::ReplayNetworkForbidden)?;
                let source_id = stored_task.source_task_id.ok_or_else(|| {
                    CoreError::ReplayRecordingMissing {
                        step_key: step_key.as_str().to_string(),
                    }
                })?;
                let source_cps = self.store.list_checkpoints(source_id).await?;
                let Some(cp) = source_cps
                    .into_iter()
                    .find(|c| &c.step_key == step_key && c.kind == CheckpointKind::LlmResponse)
                else {
                    self.store
                        .record_event(RecordEventParams {
                            ts: now,
                            workflow_id: wf_id,
                            task_id: Some(req.task_id),
                            attempt_epoch: Some(req.attempt_epoch),
                            execution_mode: exec_mode,
                            kind: EventKind::ReplayDivergenceDetected,
                            detail: serde_json::json!({
                                "reason": "recording_missing",
                                "step_key": step_key,
                                "source_task_id": source_id,
                            }),
                        })
                        .await?;
                    return Err(CoreError::ReplayRecordingMissing {
                        step_key: step_key.as_str().to_string(),
                    }
                    .into());
                };
                if let PayloadRef::Inline { body, .. } = &cp.payload_ref {
                    let observed =
                        ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
                    if let Err(err) =
                        cp.validate_for_replay(cp.schema_version, &observed, Some(&req_digest))
                    {
                        self.store
                            .record_event(RecordEventParams {
                                ts: now,
                                workflow_id: wf_id,
                                task_id: Some(req.task_id),
                                attempt_epoch: Some(req.attempt_epoch),
                                execution_mode: exec_mode,
                                kind: EventKind::ReplayDivergenceDetected,
                                detail: serde_json::json!({
                                    "reason": err.code(),
                                    "step_key": step_key,
                                    "source_task_id": source_id,
                                }),
                            })
                            .await?;
                        return Err(err.into());
                    }
                    let cached_json: serde_json::Value =
                        serde_json::from_str(body).map_err(StateError::Serialization)?;
                    let overhead_us = req_start.elapsed().as_micros() as u64;
                    tracing::Span::current().record("orbit.replayed", true);
                    tracing::Span::current().record("orbit.usage_source", "estimated");
                    tracing::Span::current().record("orbit.kernel_overhead_us", overhead_us);
                    let _ = self.store.record_event(cap_auth_event).await;
                    let _ = self
                        .store
                        .record_usage(UsageRecordParams {
                            record_id: Uuid::new_v4(),
                            workflow_id: wf_id,
                            task_id: req.task_id,
                            attempt_epoch: req.attempt_epoch,
                            operation_kind: "llm".to_string(),
                            provider: self.config.provider_name.clone(),
                            target_name: model.clone(),
                            usage_source: UsageSource::Estimated,
                            input_tokens: 0,
                            output_tokens: 0,
                            cost_nano_usd: cp.cost_nano_usd,
                            replayed: true,
                            kernel_overhead_us: overhead_us,
                            upstream_latency_ms: 0,
                            cache_hit: false,
                            fallback_used: false,
                            created_at: now,
                        })
                        .await;
                    return Ok(LlmProxyResponse {
                        body: cached_json,
                        replayed: true,
                        cache_hit: false,
                        selected_model: model.clone(),
                        fallback_used: false,
                        execution_mode: exec_mode,
                        cost_nano_usd: NanoUsd::ZERO,
                    });
                }
                return Err(CoreError::ReplayRecordingMissing {
                    step_key: step_key.as_str().to_string(),
                }
                .into());
            }
            ExecutionMode::HybridFork => {
                if let Some(ref step_key) = req.step_key {
                    // Check own checkpoints first (in-run recovery past fork point)
                    let own_cps = self.store.list_checkpoints(req.task_id).await?;
                    if let Some(cp) = own_cps
                        .into_iter()
                        .find(|c| &c.step_key == step_key && c.kind == CheckpointKind::LlmResponse)
                    {
                        if let PayloadRef::Inline { body, .. } = &cp.payload_ref {
                            let observed =
                                ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
                            cp.validate_for_resume(cp.schema_version, &observed)?;
                            let cached_json: serde_json::Value =
                                serde_json::from_str(body).map_err(StateError::Serialization)?;
                            return Ok(LlmProxyResponse {
                                body: cached_json,
                                replayed: true,
                                cache_hit: false,
                                selected_model: model.clone(),
                                fallback_used: false,
                                execution_mode: exec_mode,
                                cost_nano_usd: NanoUsd::ZERO,
                            });
                        }
                    }

                    // Otherwise check source prefix up through fork_after_step
                    if let (Some(source_id), Some(ref fork_step)) =
                        (stored_task.source_task_id, &stored_task.fork_after_step)
                    {
                        let source_cps = self.store.list_checkpoints(source_id).await?;
                        if let Some(fork_idx) = source_cps
                            .iter()
                            .position(|c| c.step_key.as_str() == fork_step.as_str())
                        {
                            if let Some((idx, cp)) = source_cps.iter().enumerate().find(|(_, c)| {
                                &c.step_key == step_key && c.kind == CheckpointKind::LlmResponse
                            }) {
                                if idx <= fork_idx {
                                    if let PayloadRef::Inline { body, .. } = &cp.payload_ref {
                                        let observed = ContentDigest::new(hex::encode(
                                            Sha256::digest(body.as_bytes()),
                                        ))?;
                                        if let Err(err) = cp.validate_for_replay(
                                            cp.schema_version,
                                            &observed,
                                            Some(&req_digest),
                                        ) {
                                            self.store
                                                .record_event(RecordEventParams {
                                                    ts: now,
                                                    workflow_id: wf_id,
                                                    task_id: Some(req.task_id),
                                                    attempt_epoch: Some(req.attempt_epoch),
                                                    execution_mode: exec_mode,
                                                    kind: EventKind::ReplayDivergenceDetected,
                                                    detail: serde_json::json!({
                                                        "reason": err.code(),
                                                        "step_key": step_key,
                                                        "source_task_id": source_id,
                                                    }),
                                                })
                                                .await?;
                                            return Err(err.into());
                                        }
                                        let cached_json: serde_json::Value =
                                            serde_json::from_str(body)
                                                .map_err(StateError::Serialization)?;
                                        return Ok(LlmProxyResponse {
                                            body: cached_json,
                                            replayed: true,
                                            cache_hit: false,
                                            selected_model: model.clone(),
                                            fallback_used: false,
                                            execution_mode: exec_mode,
                                            cost_nano_usd: NanoUsd::ZERO,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            ExecutionMode::Live => {
                if let Some(ref step_key) = req.step_key {
                    let cps = self.store.list_checkpoints(req.task_id).await?;
                    if let Some(cp) = cps
                        .into_iter()
                        .find(|c| &c.step_key == step_key && c.kind == CheckpointKind::LlmResponse)
                    {
                        if let PayloadRef::Inline { body, .. } = &cp.payload_ref {
                            let observed =
                                ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
                            cp.validate_for_resume(cp.schema_version, &observed)?;
                            let cached_json: serde_json::Value =
                                serde_json::from_str(body).map_err(StateError::Serialization)?;
                            let overhead_us = req_start.elapsed().as_micros() as u64;
                            tracing::Span::current().record("orbit.replayed", true);
                            tracing::Span::current().record("orbit.usage_source", "estimated");
                            tracing::Span::current()
                                .record("orbit.kernel_overhead_us", overhead_us);
                            let _ = self
                                .store
                                .record_usage(UsageRecordParams {
                                    record_id: Uuid::new_v4(),
                                    workflow_id: wf_id,
                                    task_id: req.task_id,
                                    attempt_epoch: req.attempt_epoch,
                                    operation_kind: "llm".to_string(),
                                    provider: self.config.provider_name.clone(),
                                    target_name: model.clone(),
                                    usage_source: UsageSource::Estimated,
                                    input_tokens: 0,
                                    output_tokens: 0,
                                    cost_nano_usd: cp.cost_nano_usd,
                                    replayed: true,
                                    kernel_overhead_us: overhead_us,
                                    upstream_latency_ms: 0,
                                    cache_hit: false,
                                    fallback_used: false,
                                    created_at: now,
                                })
                                .await;
                            return Ok(LlmProxyResponse {
                                body: cached_json,
                                replayed: true,
                                cache_hit: false,
                                selected_model: model.clone(),
                                fallback_used: false,
                                execution_mode: exec_mode,
                                cost_nano_usd: NanoUsd::ZERO,
                            });
                        }
                    }
                }
            }
        }

        // 3b. Safe Opt-In Exact-Key Cache Lookup (Live Mode Only)
        let temperature_milli = upstream_body
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|t| (t.max(0.0) * 1000.0).round() as u32)
            .unwrap_or(1000);
        let cache_eligible =
            is_cache_eligible(temperature_milli, cache_policy.enabled, cache_policy.force);
        let cache_key_opt = if exec_mode == ExecutionMode::Live && cache_eligible {
            let msgs_val = upstream_body
                .get("messages")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let tools_val = upstream_body
                .get("tools")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            Some(compute_llm_cache_key(
                &selected_provider,
                &model,
                cache_policy.model_version.as_deref().unwrap_or("default"),
                temperature_milli,
                &msgs_val,
                &tools_val,
                cache_policy.context_digest.as_deref().unwrap_or(""),
            ))
        } else {
            None
        };

        if let Some(ref cache_key) = cache_key_opt {
            if let Some(cached) = self.store.get_cached_llm_response(cache_key, now).await? {
                let overhead_us = req_start.elapsed().as_micros() as u64;
                tracing::Span::current().record("gen_ai.response.model", model.as_str());
                tracing::Span::current().record("orbit.replayed", false);
                tracing::Span::current().record("orbit.kernel_overhead_us", overhead_us);
                self.store
                    .record_events_batch(vec![
                        cap_auth_event,
                        RecordEventParams {
                            ts: now,
                            workflow_id: wf_id,
                            task_id: Some(req.task_id),
                            attempt_epoch: Some(req.attempt_epoch),
                            execution_mode: exec_mode,
                            kind: EventKind::LlmCacheHit,
                            detail: serde_json::json!({
                                "cache_key": cache_key.as_str(),
                                "model": model,
                                "hit_count": cached.hit_count,
                                "saved_cost_nano_usd": cached.saved_cost_nano_usd,
                            }),
                        },
                    ])
                    .await?;
                self.store
                    .record_usage(UsageRecordParams {
                        record_id: Uuid::new_v4(),
                        workflow_id: wf_id,
                        task_id: req.task_id,
                        attempt_epoch: req.attempt_epoch,
                        operation_kind: "llm".to_string(),
                        provider: selected_provider.clone(),
                        target_name: model.clone(),
                        usage_source: UsageSource::Estimated,
                        input_tokens: cached.input_tokens,
                        output_tokens: cached.output_tokens,
                        cost_nano_usd: NanoUsd::try_from_u64(cached.saved_cost_nano_usd)?,
                        replayed: false,
                        kernel_overhead_us: overhead_us,
                        upstream_latency_ms: 0,
                        cache_hit: true,
                        fallback_used: decision_fallback_used,
                        created_at: now,
                    })
                    .await?;
                return Ok(LlmProxyResponse {
                    body: cached.response_json,
                    replayed: false,
                    cache_hit: true,
                    selected_model: model,
                    fallback_used: decision_fallback_used,
                    execution_mode: exec_mode,
                    cost_nano_usd: NanoUsd::ZERO,
                });
            }
        }

        // 4. Loop Circuit Breaker
        if let Err(CircuitBreakerTripped {
            task_id,
            consecutive_count,
            max_identical_calls,
        }) = self.breaker.check_and_record(req.task_id, &req_digest)
        {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::BudgetExceeded,
                    detail: serde_json::json!({
                        "event": "CIRCUIT_BREAKER_TRIPPED",
                        "consecutive_count": consecutive_count,
                        "max_identical_calls": max_identical_calls,
                    }),
                })
                .await?;
            return Err(GatewayError::CircuitBreakerTripped(
                task_id,
                consecutive_count,
            ));
        }

        // 5. Atomic Budget Pre-Reservation (estimate first so watchdog can track spend)
        let max_out_tokens = req
            .body
            .get("max_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(self.config.default_max_output_tokens);
        let est_in_tokens = ((req_bytes.len() as u64) / 4).max(1);
        let est_cost = self.pricing.compute_cost_with_rate(
            selected_rate_override.unwrap_or_else(|| self.pricing.rate_for(&model)),
            est_in_tokens,
            max_out_tokens,
        )?;

        // Progress-aware velocity watchdog (oscillating loops & zero-progress stalls)
        if let WatchdogVerdict::PauseForInspection {
            pattern,
            detail,
            calls_since_progress,
            spend_since_progress_nano_usd,
        } = self.watchdog.evaluate_call(
            req.task_id,
            CallFingerprint {
                operation_kind: WatchdogOperationKind::Llm,
                target_name: model.clone(),
                request_digest: req_digest.clone(),
                structural_key: format!("llm:{model}"),
            },
            est_cost.as_u64(),
        ) {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::VelocityWatchdogTripped,
                    detail: serde_json::json!({
                        "pattern": pattern,
                        "detail": detail,
                        "calls_since_progress": calls_since_progress,
                        "spend_since_progress_nano_usd": spend_since_progress_nano_usd,
                    }),
                })
                .await?;
            let _ = self
                .store
                .transition_task(
                    req.task_id,
                    TaskTransitionTrigger::Paused {
                        reason: detail.clone(),
                    },
                    None,
                    now,
                )
                .await;
            return Err(CoreError::VelocityWatchdogTripped { reason: detail }.into());
        }
        let estimated_delta = BudgetDelta {
            cost_nano_usd: est_cost,
            input_tokens: est_in_tokens,
            output_tokens: max_out_tokens,
            model_calls: 1,
            tool_calls: 0,
            runtime_seconds: 0,
        };

        let res_id = ReservationId::from_uuid(Uuid::new_v4());

        {
            let mut b = self.budget.lock().await;
            if let Err(err) = b.reserve(
                res_id,
                wf_id,
                req.task_id,
                wf_limits,
                stored_task.budget_limits,
                estimated_delta,
            ) {
                drop(b);
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(req.task_id),
                        attempt_epoch: Some(req.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::BudgetExceeded,
                        detail: serde_json::json!({ "error": err.to_string() }),
                    })
                    .await?;
                return Err(err.into());
            }
        }
        let mut pre_events = vec![
            cap_auth_event,
            RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(req.task_id),
                attempt_epoch: Some(req.attempt_epoch),
                execution_mode: exec_mode,
                kind: EventKind::BudgetReserved,
                detail: serde_json::json!({
                    "reservation_id": res_id,
                    "estimated_nano_usd": est_cost.as_u64(),
                }),
            },
        ];
        if let Some(ref rd) = routing_decision {
            pre_events.push(RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(req.task_id),
                attempt_epoch: Some(req.attempt_epoch),
                execution_mode: exec_mode,
                kind: EventKind::ModelRouted,
                detail: serde_json::to_value(rd).unwrap_or(serde_json::Value::Null),
            });
            if rd.budget_tier_restricted {
                pre_events.push(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::BudgetTierRestricted,
                    detail: serde_json::json!({
                        "selected_model": rd.selected_model_id,
                        "reason": rd.reason,
                    }),
                });
            }
            if rd.fallback_used {
                pre_events.push(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ModelFallbackTriggered,
                    detail: serde_json::json!({
                        "selected_model": rd.selected_model_id,
                        "reason": rd.reason,
                    }),
                });
            }
        }
        self.store.record_events_batch(pre_events).await?;

        // 6. Per-Provider TPM/RPM Shaping + 7. Outbound Dispatch & Secret Injection
        let est_total_tokens = u32::try_from(est_in_tokens + max_out_tokens).unwrap_or(u32::MAX);
        let providers = self.effective_providers().await;
        let clamp_zero_temp =
            std::env::var("ORBIT_LLM_CLAMP_ZERO_TEMP").ok().as_deref() == Some("1");

        let candidate_chain: Vec<String> = routing_decision
            .as_ref()
            .map(|d| d.candidate_chain.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| vec![model.clone()]);

        let mut active_model = model.clone();
        let mut active_provider = selected_provider.clone();
        let mut raw_text_opt: Option<String> = None;
        let mut latency_ms = 0u64;
        let mut last_err: Option<(u16, String, bool)> = None;

        for (idx, candidate_model) in candidate_chain.iter().enumerate() {
            active_model = candidate_model.clone();
            let reg_model = catalog_models
                .iter()
                .find(|m| m.model_id == *candidate_model);
            let (cand_provider, cand_upstream_model) =
                resolve_provider_and_model(candidate_model, reg_model, &providers);
            active_provider = cand_provider.clone();

            let cand_spec = providers.iter().find(|p| p.provider_id == cand_provider);
            let (cand_base_url, cand_protocol, cand_auth, cand_headers, cand_quirks) =
                if let Some(p) = cand_spec {
                    (
                        p.base_url.clone(),
                        p.protocol,
                        p.auth_scheme.clone(),
                        p.default_headers.clone(),
                        p.quirks.clone(),
                    )
                } else {
                    (
                        self.config.upstream_url.clone(),
                        ProviderProtocol::OpenAiCompatible,
                        ProviderAuthScheme::Bearer,
                        std::collections::BTreeMap::new(),
                        ProviderQuirks::default(),
                    )
                };

            // Acquire independent per-provider RPM/TPM permit for this candidate
            self.shaper
                .acquire(
                    &cand_provider,
                    &cand_upstream_model,
                    req.priority,
                    est_total_tokens,
                )
                .await;

            let (target_url, outbound_body) = match cand_protocol {
                ProviderProtocol::AnthropicMessages => {
                    let anthropic_ver = cand_headers
                        .get("anthropic-version")
                        .map(String::as_str)
                        .unwrap_or("2023-06-01");
                    let translated = crate::anthropic::openai_to_anthropic_request(
                        &req.body,
                        &cand_upstream_model,
                        anthropic_ver,
                        cand_quirks.strip_sampling_params,
                    );
                    (
                        format!("{}/messages", cand_base_url.trim_end_matches('/')),
                        translated,
                    )
                }
                ProviderProtocol::OpenAiCompatible => {
                    let mut b = upstream_body.clone();
                    if let Some(obj) = b.as_object_mut() {
                        obj.insert(
                            "model".to_string(),
                            serde_json::Value::String(cand_upstream_model.clone()),
                        );
                    }
                    sanitize_upstream_body(
                        &mut b,
                        &cand_base_url,
                        clamp_zero_temp || cand_quirks.clamp_zero_temp_to.is_some(),
                    );
                    (
                        format!("{}/chat/completions", cand_base_url.trim_end_matches('/')),
                        b,
                    )
                }
            };

            let has_more_fallbacks = idx + 1 < candidate_chain.len();
            let max_attempts = if has_more_fallbacks { 1 } else { 3 };

            for attempt in 0..max_attempts {
                let start = Instant::now();
                let mut http_req = self.http.post(&target_url).json(&outbound_body);
                for (hk, hv) in &cand_headers {
                    http_req = http_req.header(hk.as_str(), hv.as_str());
                }
                match &cand_auth {
                    ProviderAuthScheme::None => {}
                    ProviderAuthScheme::Bearer => {
                        if let Some(secret) = self.vault.get(&cand_provider) {
                            http_req = http_req.bearer_auth(secret);
                        }
                    }
                    ProviderAuthScheme::ApiKeyHeader { header_name } => {
                        if let Some(secret) = self.vault.get(&cand_provider) {
                            http_req = http_req.header(header_name.as_str(), secret);
                        }
                    }
                }
                let resp_res = http_req.send().await;
                latency_ms = start.elapsed().as_millis() as u64;

                match resp_res {
                    Ok(r) if r.status().is_success() => match r.text().await {
                        Ok(t) => {
                            let normalized_text = match cand_protocol {
                                ProviderProtocol::AnthropicMessages => {
                                    match serde_json::from_str::<serde_json::Value>(&t) {
                                        Ok(anth_val) => {
                                            let oai =
                                                crate::anthropic::anthropic_to_openai_response(
                                                    &anth_val,
                                                    &cand_upstream_model,
                                                );
                                            serde_json::to_string(&oai).unwrap_or(t)
                                        }
                                        Err(_) => t,
                                    }
                                }
                                ProviderProtocol::OpenAiCompatible => t,
                            };
                            if idx > 0 {
                                decision_fallback_used = true;
                                let _ = self
                                    .store
                                    .record_event(RecordEventParams {
                                        ts: OffsetDateTime::now_utc(),
                                        workflow_id: wf_id,
                                        task_id: Some(req.task_id),
                                        attempt_epoch: Some(req.attempt_epoch),
                                        execution_mode: exec_mode,
                                        kind: EventKind::ModelFallbackTriggered,
                                        detail: serde_json::json!({
                                            "failed_primary": candidate_chain[0],
                                            "fallback_model": active_model,
                                            "fallback_provider": active_provider,
                                        }),
                                    })
                                    .await;
                            }
                            raw_text_opt = Some(normalized_text);
                            break;
                        }
                        Err(e) => {
                            last_err = Some((502, self.vault.redact(&e.to_string()), true));
                        }
                    },
                    Ok(r) => {
                        let status = r.status().as_u16();
                        let retry_after_ms = r
                            .headers()
                            .get(reqwest::header::RETRY_AFTER)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.trim().parse::<u64>().ok())
                            .map(|secs| secs.saturating_mul(1000).min(5_000));
                        let body_txt = r.text().await.unwrap_or_default();
                        let redacted_msg = self.vault.redact(&body_txt);
                        let summary = format!(
                            "upstream HTTP {status}: {}",
                            truncate_str(&redacted_msg, 512)
                        );
                        let is_transient = matches!(status, 429 | 502 | 503 | 504);
                        last_err = Some((status, summary, is_transient));
                        if !is_transient {
                            break;
                        }
                        if attempt + 1 < max_attempts {
                            let backoff_ms = retry_after_ms.unwrap_or_else(|| {
                                (500u64.saturating_mul(3u64.saturating_pow(attempt as u32)))
                                    .min(5_000)
                            });
                            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        }
                    }
                    Err(e) => {
                        let redacted = self.vault.redact(&e.to_string());
                        last_err = Some((502, truncate_str(&redacted, 512), true));
                        if attempt + 1 < max_attempts {
                            let backoff_ms = (500u64
                                .saturating_mul(3u64.saturating_pow(attempt as u32)))
                            .min(5_000);
                            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        }
                    }
                }
            }
            if raw_text_opt.is_some() {
                break;
            }
            if let Some((_, _, retryable)) = &last_err {
                if !retryable {
                    break;
                }
            }
        }

        let raw_text = match raw_text_opt {
            Some(t) => t,
            None => {
                let (status, message, retryable) =
                    last_err.unwrap_or((502, "upstream dispatch failed".to_string(), true));
                self.release_and_audit(
                    res_id,
                    wf_id,
                    req.task_id,
                    req.attempt_epoch,
                    exec_mode,
                    &message,
                )
                .await;
                return Err(GatewayError::Upstream {
                    status,
                    message,
                    retryable,
                });
            }
        };

        // 8. Redact secrets, meter usage, settle budget, emit threshold/checkpoint events
        let redacted_text = self.vault.redact(&raw_text);
        let parsed_json: serde_json::Value =
            serde_json::from_str(&redacted_text).map_err(StateError::Serialization)?;

        let active_rate_override = match catalog_models.iter().find(|m| m.model_id == active_model)
        {
            Some(m) => Some(ModelRate {
                input_nano_usd_per_1m: m.input_nano_usd_per_token.saturating_mul(1_000_000),
                output_nano_usd_per_1m: m.output_nano_usd_per_token.saturating_mul(1_000_000),
            }),
            None => self
                .store
                .get_model(&active_model)
                .await?
                .map(|s| ModelRate {
                    input_nano_usd_per_1m: s
                        .spec
                        .input_nano_usd_per_token
                        .saturating_mul(1_000_000),
                    output_nano_usd_per_1m: s
                        .spec
                        .output_nano_usd_per_token
                        .saturating_mul(1_000_000),
                }),
        };
        let usage = self.pricing.extract_usage_with_rate(
            &active_model,
            active_rate_override,
            &parsed_json,
            latency_ms,
            est_in_tokens,
        )?;
        self.watchdog.record_settled_spend(
            req.task_id,
            usage.cost_nano_usd.as_u64(),
            est_cost.as_u64(),
        );
        let actual_delta = BudgetDelta {
            cost_nano_usd: usage.cost_nano_usd,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            model_calls: 1,
            tool_calls: 0,
            runtime_seconds: 0,
        };

        let (refunded, thresholds) = {
            let mut b = self.budget.lock().await;
            b.settle(res_id, actual_delta)?
        };

        let settle_now = OffsetDateTime::now_utc();
        let checkpoint = if let Some(step_key) = req.step_key {
            let canonical_body =
                serde_json::to_string(&parsed_json).map_err(StateError::Serialization)?;
            let digest =
                ContentDigest::new(hex::encode(Sha256::digest(canonical_body.as_bytes())))?;
            Some(CheckpointRecord {
                task_id: req.task_id,
                step_key,
                attempt_epoch: req.attempt_epoch,
                schema_version: 1,
                kind: CheckpointKind::LlmResponse,
                payload_ref: PayloadRef::Inline {
                    media_type: "application/json".to_string(),
                    body: canonical_body,
                },
                payload_digest: digest,
                request_digest: Some(req_digest),
                cost_nano_usd: usage.cost_nano_usd,
                created_at: settle_now,
            })
        } else {
            None
        };

        let total_elapsed_us = req_start.elapsed().as_micros() as u64;
        let upstream_us = latency_ms.saturating_mul(1000);
        let kernel_overhead_us = total_elapsed_us.saturating_sub(upstream_us);
        let usage_src_str = match usage.usage_source {
            UsageSource::Measured => "measured",
            UsageSource::Estimated => "estimated",
        };
        let span = tracing::Span::current();
        span.record("gen_ai.response.model", active_model.as_str());
        span.record("gen_ai.usage.input_tokens", usage.input_tokens);
        span.record("gen_ai.usage.output_tokens", usage.output_tokens);
        span.record("orbit.usage_source", usage_src_str);
        span.record("orbit.replayed", false);
        span.record("orbit.kernel_overhead_us", kernel_overhead_us);

        let raw_usage = serde_json::to_value(&usage).map_err(StateError::Serialization)?;
        self.store
            .settle_llm_call_atomic(SettleLlmCallParams {
                ts: settle_now,
                workflow_id: wf_id,
                task_id: req.task_id,
                attempt_epoch: req.attempt_epoch,
                execution_mode: exec_mode,
                reservation_id: res_id,
                actual_delta,
                refunded_nano_usd: refunded.cost_nano_usd.as_u64(),
                raw_usage,
                thresholds,
                usage: UsageRecordParams {
                    record_id: Uuid::new_v4(),
                    workflow_id: wf_id,
                    task_id: req.task_id,
                    attempt_epoch: req.attempt_epoch,
                    operation_kind: "llm".to_string(),
                    provider: active_provider.clone(),
                    target_name: active_model.clone(),
                    usage_source: usage.usage_source,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cost_nano_usd: usage.cost_nano_usd,
                    replayed: false,
                    kernel_overhead_us,
                    upstream_latency_ms: latency_ms,
                    cache_hit: false,
                    fallback_used: decision_fallback_used,
                    created_at: settle_now,
                },
                checkpoint,
            })
            .await?;

        if let Some(cache_key) = cache_key_opt {
            let _ = self
                .store
                .put_cached_llm_response(PutCachedLlmParams {
                    cache_key,
                    model_id: active_model.clone(),
                    provider: selected_provider,
                    response_json: parsed_json.clone(),
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    saved_cost_nano_usd: usage.cost_nano_usd.as_u64(),
                    ttl_seconds: cache_policy.ttl_seconds,
                    now: settle_now,
                })
                .await;
        }

        Ok(LlmProxyResponse {
            body: parsed_json,
            replayed: false,
            cache_hit: false,
            selected_model: active_model,
            fallback_used: decision_fallback_used,
            execution_mode: exec_mode,
            cost_nano_usd: usage.cost_nano_usd,
        })
    }

    async fn release_and_audit(
        &self,
        res_id: ReservationId,
        wf_id: WorkflowId,
        task_id: TaskId,
        epoch: orbit_core::AttemptEpoch,
        execution_mode: ExecutionMode,
        reason: &str,
    ) {
        let _ = {
            let mut b = self.budget.lock().await;
            b.release(res_id)
        };
        let _ = self
            .store
            .record_event(RecordEventParams {
                ts: OffsetDateTime::now_utc(),
                workflow_id: wf_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode,
                kind: EventKind::BudgetReleased,
                detail: serde_json::json!({ "reservation_id": res_id, "reason": reason }),
            })
            .await;
    }
}

/// Sanitizes an outbound `/chat/completions` JSON payload before forwarding to
/// upstream OpenAI-compatible / NVIDIA NIM providers:
/// - Strips ORBIT-only control fields (`routing_policy`, `cache_policy`, `orbit_*`).
/// - Forces `"stream": false` when omitted or null.
/// - Clamps `temperature == 0.0` to `0.01` for NVIDIA NIM providers (or when `clamp_zero_temp` is set).
pub fn sanitize_upstream_body(
    body: &mut serde_json::Value,
    upstream_url: &str,
    clamp_zero_temp: bool,
) {
    let Some(map) = body.as_object_mut() else {
        return;
    };
    map.remove("routing_policy");
    map.remove("cache_policy");
    map.retain(|k, _| !k.starts_with("orbit_"));

    if map.get("stream").is_none_or(serde_json::Value::is_null) {
        map.insert("stream".to_string(), serde_json::Value::Bool(false));
    }

    let is_nvidia = upstream_url.to_ascii_lowercase().contains("nvidia.com");
    if is_nvidia || clamp_zero_temp {
        if let Some(temp) = map.get("temperature").and_then(serde_json::Value::as_f64) {
            if temp == 0.0 {
                map.insert("temperature".to_string(), serde_json::json!(0.01));
            }
        }
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let prefix: String = s.chars().take(max_chars).collect();
    format!("{prefix}...")
}

/// Applies environment-variable templates and overrides to a [`ProviderSpec`]:
/// - `{account_id}` -> `CLOUDFLARE_ACCOUNT_ID`
/// - `{region}` -> `AWS_REGION` / `AWS_DEFAULT_REGION` (default `us-east-1`)
/// - `{resource}` -> `AZURE_OPENAI_RESOURCE` (or full `AZURE_OPENAI_ENDPOINT`)
/// - `ORBIT_PROVIDER_<ID>_BASE_URL`, `ORBIT_PROVIDER_<ID>_RPM`, `ORBIT_PROVIDER_<ID>_TPM`
/// - `ORBIT_ANTHROPIC_VERSION` (for `anthropic`)
#[must_use]
pub fn resolve_provider_env(mut spec: ProviderSpec) -> ProviderSpec {
    if spec.base_url.contains("{account_id}") {
        if let Ok(acc) = std::env::var("CLOUDFLARE_ACCOUNT_ID") {
            if !acc.is_empty() {
                spec.base_url = spec.base_url.replace("{account_id}", &acc);
            }
        }
    }
    if spec.base_url.contains("{region}") {
        let region = std::env::var("AWS_REGION")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("AWS_DEFAULT_REGION")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "us-east-1".to_string());
        spec.base_url = spec.base_url.replace("{region}", &region);
    }
    if spec.provider_id == "azure_openai" {
        if let Ok(endpoint) = std::env::var("AZURE_OPENAI_ENDPOINT") {
            if !endpoint.is_empty() {
                spec.base_url = format!("{}/openai/v1", endpoint.trim_end_matches('/'));
            }
        } else if spec.base_url.contains("{resource}") {
            if let Ok(res) = std::env::var("AZURE_OPENAI_RESOURCE") {
                if !res.is_empty() {
                    spec.base_url = spec.base_url.replace("{resource}", &res);
                }
            }
        }
    }
    if spec.provider_id == "anthropic" {
        if let Ok(ver) = std::env::var("ORBIT_ANTHROPIC_VERSION") {
            if !ver.is_empty() {
                spec.default_headers
                    .insert("anthropic-version".to_string(), ver);
            }
        }
    }

    let env_id = spec.provider_id.to_ascii_uppercase().replace('-', "_");
    if let Ok(url) = std::env::var(format!("ORBIT_PROVIDER_{env_id}_BASE_URL")) {
        if !url.is_empty() {
            spec.base_url = url;
        }
    }
    if let Ok(rpm) = std::env::var(format!("ORBIT_PROVIDER_{env_id}_RPM")) {
        if let Ok(val) = rpm.parse::<u32>() {
            spec.default_rpm = Some(val);
        }
    }
    if let Ok(tpm) = std::env::var(format!("ORBIT_PROVIDER_{env_id}_TPM")) {
        if let Ok(val) = tpm.parse::<u32>() {
            spec.default_tpm = Some(val);
        }
    }
    spec
}
