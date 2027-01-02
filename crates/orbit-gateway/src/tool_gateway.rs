//! Centralized External Tool & MCP Syscall Gateway (`REQ-SEC-002`, `INV-03`, `INV-05`, `INV-06`).
//!
//! Enforces cryptographic tool pinning ("Rug-Pull Shield"), dynamic taint tracking (IFC),
//! capability attenuation, `OUTCOME_UNKNOWN` side-effect safety, and artifact context paging.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::{
    compute_canonical_mcp_tool_digest, evaluate_taint_policy_with_grant,
    evaluate_tool_argument_provenance, merge_batch_taints, scan_tool_definition_for_poisoning,
    search_authorized_tools, validate_readonly_tool_batch, verify_bound_params,
    verify_definition_pin, AttemptEpoch, BatchToolItem, BatchValidationConfig, BudgetDelta,
    BudgetLimits, BudgetThresholds, CallFingerprint, Capability, CapabilityGrant, CapabilitySet,
    CheckpointKind, CheckpointRecord, ContentDigest, CoreError, EffectId, EffectRecord,
    EffectTransition, EventKind, ExecutionMode, IdempotencyKey, NanoUsd, PayloadRef,
    ProvenanceDecision, ProvenanceEnforcementMode, ProvenanceOrigin, ReservationId, SandboxPolicy,
    SinkPolicy, StepKey, TaintState, TaskId, TaskState, TaskTransitionTrigger, ToolKind,
    ToolReplayPolicy, ToolSearchQuery, ToolSideEffectClass, ToolSpec, ToolTrustLevel, UsageSource,
    ValueProvenance, WatchdogConfig, WatchdogOperationKind, WatchdogVerdict, WildcardPolicy,
};
use orbit_protocol::{
    BatchToolResultDto, InvokeToolBatchRequest, InvokeToolBatchResponse, InvokeToolRequest,
    InvokeToolResponse, SearchToolsRequest, SearchToolsResponse, ToolSearchMatchDto,
};
use orbit_sandbox::{SandboxExecRequest, SandboxExecutor, SandboxPayload, WasmSandboxExecutor};
use orbit_state::{ArtifactStore, RecordEventParams, StateError, StateStore, UsageRecordParams};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::Mutex;
use tracing::Instrument;
use uuid::Uuid;

use crate::breaker::VelocityWatchdog;
use crate::proxy::{BudgetCoordinator, GatewayError};
use crate::vault::SecretVault;

/// Configuration for [`ToolGateway`].
#[derive(Debug, Clone)]
pub struct ToolGatewayConfig {
    pub inline_tool_output_limit_bytes: usize,
    pub fleet_limits: BudgetLimits,
    pub thresholds: BudgetThresholds,
    pub enforce_disclosed_surface: bool,
    pub provenance_mode: ProvenanceEnforcementMode,
}

impl Default for ToolGatewayConfig {
    fn default() -> Self {
        let enforce_disclosed_surface = std::env::var("ORBIT_ENFORCE_DISCLOSED_TOOL_SURFACE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self {
            inline_tool_output_limit_bytes: 8192,
            fleet_limits: BudgetLimits::default(),
            thresholds: BudgetThresholds::new(Some(70), Some(85), Some(100))
                .expect("valid default thresholds"),
            enforce_disclosed_surface,
            provenance_mode: ProvenanceEnforcementMode::TaskLevel,
        }
    }
}

/// Request passed to [`ToolGateway::invoke_tool`].
#[derive(Debug, Clone)]
pub struct ToolInvokeInput {
    pub task_id: TaskId,
    pub attempt_epoch: orbit_core::AttemptEpoch,
    pub req: InvokeToolRequest,
}

/// Computes the canonical SHA-256 definition digest for a tool ("Rug-Pull Shield").
pub fn compute_tool_definition_digest(
    name: &str,
    description: &str,
    input_schema: &serde_json::Value,
) -> Result<ContentDigest, StateError> {
    let canonical = serde_json::to_vec(&json!({
        "name": name,
        "description": description,
        "input_schema": input_schema,
    }))?;
    Ok(ContentDigest::new(hex::encode(Sha256::digest(&canonical)))?)
}

type ReadonlyDedupMap = std::collections::HashMap<
    (TaskId, u64),
    std::collections::HashMap<String, (serde_json::Value, TaintState)>,
>;

type DisclosedToolsMap =
    std::collections::HashMap<(TaskId, u64), std::collections::HashSet<orbit_core::ToolId>>;

/// Centralized, out-of-band external tool & MCP syscall gateway.
pub struct ToolGateway<S: StateStore + ?Sized> {
    store: Arc<S>,
    artifacts: Arc<dyn ArtifactStore>,
    vault: Arc<SecretVault>,
    config: ToolGatewayConfig,
    watchdog: Arc<VelocityWatchdog>,
    budget: Arc<Mutex<BudgetCoordinator>>,
    http: reqwest::Client,
    wasm_sandbox: Arc<WasmSandboxExecutor>,
    readonly_dedup_cache: Arc<Mutex<ReadonlyDedupMap>>,
    disclosed_tools: Arc<Mutex<DisclosedToolsMap>>,
    sandbox_kill_switch: Arc<std::sync::atomic::AtomicBool>,
}

impl<S: StateStore + ?Sized> Clone for ToolGateway<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            artifacts: Arc::clone(&self.artifacts),
            vault: Arc::clone(&self.vault),
            config: self.config.clone(),
            watchdog: Arc::clone(&self.watchdog),
            budget: Arc::clone(&self.budget),
            http: self.http.clone(),
            wasm_sandbox: Arc::clone(&self.wasm_sandbox),
            readonly_dedup_cache: Arc::clone(&self.readonly_dedup_cache),
            disclosed_tools: Arc::clone(&self.disclosed_tools),
            sandbox_kill_switch: Arc::clone(&self.sandbox_kill_switch),
        }
    }
}

impl<S: StateStore + ?Sized + 'static> ToolGateway<S> {
    pub fn new(
        store: Arc<S>,
        artifacts: Arc<dyn ArtifactStore>,
        vault: Arc<SecretVault>,
        config: ToolGatewayConfig,
    ) -> Result<Self, CoreError> {
        let budget = BudgetCoordinator::new(config.fleet_limits.clone(), config.thresholds)?;
        let wasm_sandbox = Arc::new(WasmSandboxExecutor::new().map_err(|e| e.into_core())?);
        Ok(Self {
            store,
            artifacts,
            vault,
            config,
            watchdog: Arc::new(VelocityWatchdog::new(WatchdogConfig::default())),
            budget: Arc::new(Mutex::new(budget)),
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .pool_idle_timeout(Duration::from_secs(90))
                .pool_max_idle_per_host(16)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            wasm_sandbox,
            readonly_dedup_cache: Arc::new(Mutex::new(std::collections::HashMap::new())),
            disclosed_tools: Arc::new(Mutex::new(std::collections::HashMap::new())),
            sandbox_kill_switch: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    #[must_use]
    pub fn with_shared_budget(mut self, budget: Arc<Mutex<BudgetCoordinator>>) -> Self {
        self.budget = budget;
        self
    }

    #[must_use]
    pub fn with_watchdog(mut self, watchdog: Arc<VelocityWatchdog>) -> Self {
        self.watchdog = watchdog;
        self
    }

    #[must_use]
    pub fn with_provenance_mode(mut self, mode: ProvenanceEnforcementMode) -> Self {
        self.config.provenance_mode = mode;
        self
    }

    #[must_use]
    pub fn with_sandbox_kill_switch(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.sandbox_kill_switch = flag;
        self
    }

    #[must_use]
    pub fn sandbox_kill_switch_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.sandbox_kill_switch)
    }

    pub async fn invoke_tool(
        &self,
        input: ToolInvokeInput,
    ) -> Result<InvokeToolResponse, GatewayError> {
        let call_id = Uuid::new_v4();
        let span = tracing::info_span!(
            "orbit.tool.execute",
            "gen_ai.operation.name" = "execute_tool",
            "gen_ai.tool.name" = %input.req.tool_name,
            "gen_ai.tool.call.id" = %call_id,
            "orbit.task_id" = %input.task_id,
            "orbit.workflow_id" = tracing::field::Empty,
            "orbit.attempt_epoch" = input.attempt_epoch.as_u64(),
            "orbit.tool_kind" = tracing::field::Empty,
            "orbit.taint_state" = tracing::field::Empty,
            "orbit.artifact_paged" = tracing::field::Empty,
            "gen_ai.input.messages_ref" = tracing::field::Empty,
            "orbit.kernel_overhead_us" = tracing::field::Empty,
        );
        self.invoke_tool_inner(input).instrument(span).await
    }

    async fn invoke_tool_inner(
        &self,
        input: ToolInvokeInput,
    ) -> Result<InvokeToolResponse, GatewayError> {
        let req_start = Instant::now();
        let now = OffsetDateTime::now_utc();

        // 1. Authenticate & Fence
        let stored_task = self
            .store
            .get_task(input.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", input.task_id)))?;
        let wf_id = stored_task.record.workflow_id;
        tracing::Span::current().record("orbit.workflow_id", tracing::field::display(wf_id));
        let exec_mode = stored_task.execution_mode;

        if stored_task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: stored_task.record.state,
                to: TaskState::Running,
                reason: "tool gateway calls require task to be in RUNNING state".to_string(),
            }
            .into());
        }

        if let Err(err) = stored_task.record.verify_epoch(input.attempt_epoch) {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(stored_task.record.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: json!({
                        "expected_epoch": stored_task.record.attempt_epoch,
                        "presented_epoch": input.attempt_epoch,
                    }),
                })
                .await?;
            return Err(err.into());
        }

        // 2. Lookup tool
        let tool = self
            .store
            .get_tool_by_name(&input.req.tool_name)
            .await?
            .ok_or_else(|| CoreError::ToolNotFound {
                tool_name: input.req.tool_name.clone(),
            })?;
        tracing::Span::current().record("orbit.tool_kind", format!("{:?}", tool.kind).as_str());

        let req_bytes = serde_json::to_vec(&json!({
            "tool_name": &input.req.tool_name,
            "arguments": &input.req.arguments,
        }))
        .map_err(StateError::Serialization)?;
        let req_digest = ContentDigest::new(hex::encode(Sha256::digest(&req_bytes)))?;

        // 3. Replay / Hybrid-Fork Mode Enforcement
        match exec_mode {
            ExecutionMode::RecordedReplay => {
                let step_key = input
                    .req
                    .step_key
                    .as_ref()
                    .ok_or(CoreError::ReplayNetworkForbidden)?;
                let source_id = stored_task.source_task_id.ok_or_else(|| {
                    CoreError::ReplayRecordingMissing {
                        step_key: step_key.as_str().to_string(),
                    }
                })?;
                return self
                    .replay_from_source(
                        input.task_id,
                        wf_id,
                        input.attempt_epoch,
                        exec_mode,
                        source_id,
                        step_key,
                        &req_digest,
                        &stored_task.taint_state,
                        now,
                    )
                    .await;
            }
            ExecutionMode::HybridFork => {
                if let Some(ref step_key) = input.req.step_key {
                    // Own in-run recovery check
                    if let Some(resp) = self
                        .try_replay_own(input.task_id, step_key, &stored_task.taint_state)
                        .await?
                    {
                        return Ok(resp);
                    }
                    // Prefix check on source task
                    if let (Some(source_id), Some(ref fork_step)) =
                        (stored_task.source_task_id, &stored_task.fork_after_step)
                    {
                        let src_cps = self.store.list_checkpoints(source_id).await?;
                        if let Some(fork_idx) = src_cps
                            .iter()
                            .position(|c| c.step_key.as_str() == fork_step.as_str())
                        {
                            if let Some((idx, _)) = src_cps.iter().enumerate().find(|(_, c)| {
                                &c.step_key == step_key && c.kind == CheckpointKind::ToolResponse
                            }) {
                                if idx <= fork_idx {
                                    return self
                                        .replay_from_source(
                                            input.task_id,
                                            wf_id,
                                            input.attempt_epoch,
                                            exec_mode,
                                            source_id,
                                            step_key,
                                            &req_digest,
                                            &stored_task.taint_state,
                                            now,
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                    // Past fork point: honor tool's default_replay_policy
                    match tool.default_replay_policy {
                        ToolReplayPolicy::Block => {
                            return Err(CoreError::ReplayNetworkForbidden.into());
                        }
                        ToolReplayPolicy::Replay => {
                            let source_id = stored_task.source_task_id.ok_or_else(|| {
                                CoreError::ReplayRecordingMissing {
                                    step_key: step_key.as_str().to_string(),
                                }
                            })?;
                            return self
                                .replay_from_source(
                                    input.task_id,
                                    wf_id,
                                    input.attempt_epoch,
                                    exec_mode,
                                    source_id,
                                    step_key,
                                    &req_digest,
                                    &stored_task.taint_state,
                                    now,
                                )
                                .await;
                        }
                        ToolReplayPolicy::Live => {}
                    }
                }
            }
            ExecutionMode::Live => {
                if let Some(ref step_key) = input.req.step_key {
                    if let Some(resp) = self
                        .try_replay_own(input.task_id, step_key, &stored_task.taint_state)
                        .await?
                    {
                        return Ok(resp);
                    }
                }
            }
        }

        // 4. Quarantine & Pre-Context MCP Poisoning Scan & Disclosed-Surface Lock & Cryptographic Pinning
        if tool.quarantined {
            return Err(CoreError::ToolQuarantined {
                tool_name: tool.name.clone(),
            }
            .into());
        }
        {
            let schema_val: serde_json::Value =
                serde_json::from_str(&tool.input_schema_json).unwrap_or(serde_json::Value::Null);
            let scan =
                scan_tool_definition_for_poisoning(&tool.name, &tool.description, &schema_val);
            if scan.poisoned {
                self.store.quarantine_tool(tool.tool_id, now).await?;
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::ToolDescriptionQuarantined,
                        detail: json!({
                            "tool_name": tool.name,
                            "risk_score": scan.risk_score,
                            "matched_rules": scan.matched_rules,
                            "suspicious_fields": scan.suspicious_fields,
                        }),
                    })
                    .await?;
                return Err(GatewayError::ToolDescriptionPoisoned {
                    tool: tool.name.clone(),
                    rules: scan.matched_rules,
                });
            }
        }

        if self.config.enforce_disclosed_surface && tool.kind == ToolKind::Mcp {
            let is_disclosed = {
                let guard = self.disclosed_tools.lock().await;
                guard
                    .get(&(input.task_id, input.attempt_epoch.as_u64()))
                    .is_some_and(|set| set.contains(&tool.tool_id))
            };
            if !is_disclosed {
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::ToolSurfaceViolation,
                        detail: json!({
                            "tool_id": tool.tool_id,
                            "tool_name": tool.name,
                            "reason": "MCP tool not disclosed in current task session",
                        }),
                    })
                    .await?;
                return Err(CoreError::ToolNotDisclosed {
                    tool_name: tool.name.clone(),
                }
                .into());
            }
        }

        let observed_digest = if let Some(ref obs) = input.req.observed_definition_digest {
            obs.clone()
        } else if tool.kind == ToolKind::Mcp {
            if let Some(ref url) = tool.endpoint_url {
                self.fetch_mcp_tool_digest(
                    url,
                    &tool.name,
                    &tool.pinned_definition_digest,
                    tool.timeout_ms,
                )
                .await?
            } else {
                tool.pinned_definition_digest.clone()
            }
        } else {
            tool.pinned_definition_digest.clone()
        };

        if let Err(err) =
            verify_definition_pin(&tool.name, &tool.pinned_definition_digest, &observed_digest)
        {
            self.store.quarantine_tool(tool.tool_id, now).await?;
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(input.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ToolQuarantined,
                    detail: json!({
                        "tool_id": tool.tool_id,
                        "tool_name": tool.name,
                        "expected_digest": tool.pinned_definition_digest,
                        "observed_digest": observed_digest,
                    }),
                })
                .await?;
            return Err(err.into());
        }

        // 5. Capability Authorization (INV-03 / INV-06)
        let required_cap = required_capability_for_tool(&tool, &input.req.arguments)?;
        let cap_set = self.store.list_capability_grants(input.task_id).await?;
        let decision = cap_set.authorize(&required_cap, now);
        if !decision.is_allowed() {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(input.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ToolDenied,
                    detail: json!({
                        "tool_name": tool.name,
                        "capability": required_cap.canonical(),
                        "decision": decision,
                    }),
                })
                .await?;
            return Err(CoreError::CapabilityDenied {
                reason: format!(
                    "task {} lacks capability {} for tool {}",
                    input.task_id,
                    required_cap.canonical(),
                    tool.name
                ),
            }
            .into());
        }

        // 6. Parameter-Bound Capability Verification, Dynamic Taint Policy (TaskLevel) & CaMeL Value Provenance (IFC)
        let matching_grant = cap_set.matching_grant(&required_cap, now).cloned();
        if let Some(ref g) = matching_grant {
            verify_bound_params(g, &input.req.arguments)?;
        }
        if self.config.provenance_mode == ProvenanceEnforcementMode::TaskLevel {
            if let Err(err) = evaluate_taint_policy_with_grant(
                &stored_task.taint_state,
                &tool,
                matching_grant.as_ref(),
                Some(&input.req.arguments),
                input.req.approved_taint_override,
            ) {
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::TaintBlocked,
                        detail: json!({
                            "tool_name": tool.name,
                            "task_taint": stored_task.taint_state,
                        }),
                    })
                    .await?;
                return Err(err.into());
            }
        }
        let tenant_id = self
            .store
            .get_task_tenant(input.task_id)
            .await?
            .unwrap_or_else(orbit_core::TenantId::default_tenant);
        let tracked_entries = self
            .store
            .list_value_provenance_for_task(&tenant_id, input.task_id)
            .await?;
        let tracked_map: std::collections::HashMap<String, ValueProvenance> = tracked_entries
            .into_iter()
            .map(|p| (p.value_ref.clone(), p))
            .collect();
        let is_mutating_or_external =
            matches!(tool.side_effect_class, ToolSideEffectClass::Mutating)
                || matches!(tool.kind, ToolKind::Http | ToolKind::Mcp);
        if let ProvenanceDecision::Blocked(violation) = evaluate_tool_argument_provenance(
            &tool.name,
            is_mutating_or_external,
            &input.req.arguments,
            &tracked_map,
            stored_task.taint_state.clone(),
            self.config.provenance_mode,
        ) {
            // In TaskLevel mode, coarse task-taint was already checked by
            // evaluate_taint_policy_with_grant (preserving grant/override semantics).
            let skip_coarse_task_taint = self.config.provenance_mode
                == ProvenanceEnforcementMode::TaskLevel
                && violation.violated_policy == "task_level_taint_block";
            if !skip_coarse_task_taint {
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::ProvenanceViolationBlocked,
                        detail: json!({
                            "tool_name": tool.name,
                            "json_path": violation.json_path,
                            "value_ref": violation.value_ref,
                            "origin": violation.origin,
                            "violated_policy": violation.violated_policy,
                        }),
                    })
                    .await?;
                return Err(GatewayError::ProvenancePolicyViolation {
                    tool: tool.name.clone(),
                    json_path: violation.json_path,
                    value_ref: violation.value_ref,
                    violated_policy: violation.violated_policy,
                });
            }
        }

        // 6b. Feature 2 Phase F2.2: One-shot Gatekeeper release token enforcement for
        // card-bound tasks invoking IrreversibleNarrow / IrreversibleWide tools.
        // Fail closed on any state-store error (never swallow DB errors with unwrap_or_default).
        let task_events = self.store.list_events_for_task(input.task_id).await?;
        if let Some(ev) = task_events
            .iter()
            .rev()
            .find(|e| e.kind == EventKind::WorkerCardCompiledToTask)
        {
            if let Ok(detail) = serde_json::from_str::<serde_json::Value>(&ev.detail_json) {
                if let Some(card_id_str) = detail.get("card_id").and_then(|v| v.as_str()) {
                    if let Ok(card_uuid) = Uuid::parse_str(card_id_str) {
                        let card_id = orbit_core::WorkerCardId::from_uuid(card_uuid);
                        let tenant_id = self
                            .store
                            .get_task_tenant(input.task_id)
                            .await?
                            .unwrap_or_else(|| {
                                orbit_core::TenantId::new(orbit_core::DEFAULT_TENANT_ID)
                                    .expect("default tenant id")
                            });
                        if let Some(card) = self
                            .store
                            .get_worker_card_by_id(&tenant_id, card_id)
                            .await?
                        {
                            let risk = card
                                .compiled_policy
                                .action_risk_classes
                                .get(&tool.name)
                                .copied()
                                .or_else(|| card.manifest.action_risk_map.get(&tool.name).copied());
                            if matches!(
                                risk,
                                Some(
                                    orbit_core::ActionRiskClass::IrreversibleNarrow
                                        | orbit_core::ActionRiskClass::IrreversibleWide
                                )
                            ) {
                                // CodeRabbit #43: Reject revoked or quarantined cards BEFORE redeeming a pre-issued token.
                                if card.status != orbit_core::WorkerCardStatus::Active {
                                    return Err(GatewayError::Core(CoreError::WorkerCardRevoked {
                                        card_id: card.card_id.to_string(),
                                        reason: card.revocation_reason.unwrap_or_else(|| {
                                            "worker card is revoked".to_string()
                                        }),
                                    }));
                                }
                                let risk_val = risk.expect("matched irreversible risk");
                                let trust_tier = card
                                    .trust_states
                                    .get(&risk_val)
                                    .copied()
                                    .unwrap_or(orbit_core::TrustTier::Manual);
                                if trust_tier == orbit_core::TrustTier::Quarantined {
                                    return Err(GatewayError::Core(CoreError::GatekeeperDenied {
                                        reason: format!(
                                            "worker card '{}' risk '{}' is quarantined",
                                            card.slug,
                                            risk_val.as_str()
                                        ),
                                    }));
                                }
                                let raw_tok = input
                                    .req
                                    .release_token
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .ok_or_else(|| {
                                        CoreError::GatekeeperApprovalRequired {
                                            reason: format!(
                                                "tool '{}' requires a one-shot Gatekeeper release token",
                                                tool.name
                                            ),
                                        }
                                    })?;
                                let target_digest = orbit_core::compute_tool_target_digest(
                                    &tool.name,
                                    &input.req.arguments,
                                );
                                let token_hash = orbit_core::sha256_hex(raw_tok.as_bytes());
                                self.store
                                    .consume_gatekeeper_release_token_atomic(
                                        orbit_state::ConsumeGatekeeperTokenParams {
                                            tenant_id,
                                            token_hmac_sha256: token_hash,
                                            task_id: input.task_id,
                                            attempt_epoch: input.attempt_epoch,
                                            card_digest: card.card_digest,
                                            tool_id: tool.name.clone(),
                                            target_digest,
                                            effect_id: None,
                                            now,
                                        },
                                    )
                                    .await?;
                            }
                        }
                    }
                }
            }
        }

        // 7. Input Schema Validation, Selective Signature Masking, Watchdog & Atomic Budget Reservation
        validate_arguments_against_schema(
            &tool.name,
            &tool.input_schema_json,
            &input.req.arguments,
        )?;

        let normalized_args_json = serde_json::to_string(&input.req.arguments).unwrap_or_default();
        let action_sig = orbit_core::semantic_signature(&tool.name, &normalized_args_json, "");
        if self
            .watchdog
            .is_signature_suppressed(input.task_id, &action_sig)
        {
            return Err(GatewayError::ActionSignatureSuppressed {
                tool: tool.name.clone(),
                signature: action_sig,
                message: format!(
                    "ORBIT temporarily blocked repeat call to '{}' with identical normalized arguments; try a different argument, file, or strategy",
                    tool.name
                ),
            });
        }

        if let WatchdogVerdict::PauseForInspection {
            pattern,
            detail,
            calls_since_progress,
            spend_since_progress_nano_usd,
        } = self.watchdog.evaluate_call(
            input.task_id,
            CallFingerprint {
                operation_kind: WatchdogOperationKind::Tool,
                target_name: tool.name.clone(),
                request_digest: req_digest.clone(),
                structural_key: format!("tool:{}", tool.name),
            },
            0,
        ) {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(input.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::VelocityWatchdogTripped,
                    detail: json!({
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
                    input.task_id,
                    TaskTransitionTrigger::Paused {
                        reason: detail.clone(),
                    },
                    None,
                    now,
                )
                .await;
            return Err(CoreError::VelocityWatchdogTripped { reason: detail }.into());
        }

        let wf_limits = self
            .store
            .get_workflow_limits(wf_id)
            .await?
            .unwrap_or_default();
        let res_id = ReservationId::from_uuid(Uuid::new_v4());
        let tool_delta = BudgetDelta {
            cost_nano_usd: NanoUsd::ZERO,
            input_tokens: 0,
            output_tokens: 0,
            model_calls: 0,
            tool_calls: 1,
            runtime_seconds: 0,
        };
        {
            let mut b = self.budget.lock().await;
            b.reserve(
                res_id,
                wf_id,
                input.task_id,
                wf_limits,
                stored_task.budget_limits,
                tool_delta,
            )?;
        }

        // 8. Side-Effect Ledger (INV-05) & Read-Only Dedup Cache
        let args_canonical =
            serde_json::to_vec(&input.req.arguments).map_err(StateError::Serialization)?;
        let dedup_key = format!(
            "{}:{}",
            tool.name,
            hex::encode(Sha256::digest(&args_canonical))
        );
        let attempt_key = (input.task_id, input.attempt_epoch.as_u64());

        if tool.side_effect_class == ToolSideEffectClass::ReadOnly
            && exec_mode == ExecutionMode::Live
        {
            let cached_opt = {
                let guard = self.readonly_dedup_cache.lock().await;
                guard
                    .get(&attempt_key)
                    .and_then(|m| m.get(&dedup_key))
                    .cloned()
            };
            if let Some((mut cached_out, cached_taint)) = cached_opt {
                let mut b = self.budget.lock().await;
                let _ = b.release(res_id);
                let next_taint = stored_task.taint_state.merge_from(&cached_taint);
                if next_taint != stored_task.taint_state {
                    self.store
                        .update_task_taint(input.task_id, &next_taint, now)
                        .await?;
                }
                if let Some(obj) = cached_out.as_object_mut() {
                    obj.insert("deduplicated".to_string(), json!(true));
                    obj.insert(
                        "system_note".to_string(),
                        json!("ORBIT_DEDUP_HIT: identical read-only call already executed in this attempt; reuse this result or change parameters"),
                    );
                } else {
                    cached_out = json!({
                        "deduplicated": true,
                        "system_note": "ORBIT_DEDUP_HIT: identical read-only call already executed in this attempt; reuse this result or change parameters",
                        "result": cached_out,
                    });
                }
                return Ok(InvokeToolResponse {
                    status: "succeeded".to_string(),
                    output: cached_out,
                    artifact_ref: None,
                    paged: false,
                    replayed: false,
                    effect_id: None,
                    task_taint: next_taint,
                });
            }
        }

        let mut active_effect_id: Option<EffectId> = None;
        if tool.side_effect_class == ToolSideEffectClass::Mutating {
            {
                let mut guard = self.readonly_dedup_cache.lock().await;
                guard.remove(&attempt_key);
            }
            let idem_raw = input
                .req
                .idempotency_key
                .as_ref()
                .map(|k| k.as_str().to_string())
                .unwrap_or_else(|| {
                    format!(
                        "tool-{}-{}-{}",
                        input.task_id,
                        input.attempt_epoch.as_u64(),
                        tool.name
                    )
                });
            let idem_key = IdempotencyKey::new(idem_raw)?;
            let eff = EffectRecord::new(
                EffectId::from_uuid(Uuid::new_v4()),
                input.task_id,
                input.attempt_epoch,
                required_cap.clone(),
                idem_key,
                req_digest.clone(),
                now,
            );
            let persisted = self.store.begin_effect(&eff, now).await?;
            match persisted.status {
                orbit_core::EffectStatus::OutcomeUnknown => {
                    let mut b = self.budget.lock().await;
                    let _ = b.release(res_id);
                    return Err(CoreError::BlindRetryForbidden {
                        effect_id: persisted.effect_id,
                    }
                    .into());
                }
                orbit_core::EffectStatus::Succeeded => {
                    let mut b = self.budget.lock().await;
                    let _ = b.release(res_id);
                    let cached_val = match persisted.receipt_ref {
                        Some(PayloadRef::Inline { body, .. }) => {
                            serde_json::from_str(&body).unwrap_or(json!({}))
                        }
                        _ => json!({}),
                    };
                    return Ok(InvokeToolResponse {
                        status: "succeeded".to_string(),
                        output: cached_val,
                        artifact_ref: None,
                        paged: false,
                        replayed: true,
                        effect_id: Some(persisted.effect_id),
                        task_taint: stored_task.taint_state,
                    });
                }
                _ => {
                    active_effect_id = Some(persisted.effect_id);
                }
            }
        }

        // 9. Execute mediated tool with timeout
        let exec_start = Instant::now();
        if tool.kind == ToolKind::Wasm {
            let _ = self
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(input.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::SandboxLaunched,
                    detail: json!({ "tool_name": tool.name, "tier": "tier2_wasm" }),
                })
                .await;
        }
        let exec_res = tokio::time::timeout(
            Duration::from_millis(tool.timeout_ms.max(1)),
            self.execute_mediated_tool(&tool, &input.req.arguments),
        )
        .await;
        let tool_latency_ms = exec_start.elapsed().as_millis() as u64;

        let raw_output = match exec_res {
            Ok(Ok(val)) => {
                if tool.kind == ToolKind::Wasm {
                    let _ = self
                        .store
                        .record_event(RecordEventParams {
                            ts: now,
                            workflow_id: wf_id,
                            task_id: Some(input.task_id),
                            attempt_epoch: Some(input.attempt_epoch),
                            execution_mode: exec_mode,
                            kind: EventKind::SandboxCompleted,
                            detail: json!({
                                "tool_name": tool.name,
                                "tier": "tier2_wasm",
                                "wall_time_ms": tool_latency_ms,
                            }),
                        })
                        .await;
                }
                val
            }
            Ok(Err(err)) => {
                if matches!(
                    err,
                    GatewayError::Core(CoreError::SandboxQuotaExceeded { .. })
                ) {
                    let _ = self
                        .store
                        .record_event(RecordEventParams {
                            ts: now,
                            workflow_id: wf_id,
                            task_id: Some(input.task_id),
                            attempt_epoch: Some(input.attempt_epoch),
                            execution_mode: exec_mode,
                            kind: EventKind::SandboxQuotaExceeded,
                            detail: json!({ "tool_name": tool.name, "error": err.to_string() }),
                        })
                        .await;
                }
                self.handle_tool_failure(
                    res_id,
                    active_effect_id,
                    input.task_id,
                    input.attempt_epoch,
                    now,
                )
                .await;
                let err_str = err.to_string();
                let err_sig =
                    orbit_core::semantic_signature(&tool.name, &normalized_args_json, &err_str);
                let obs = orbit_core::TrajectoryObservation {
                    call_kind: WatchdogOperationKind::Tool,
                    target: tool.name.clone(),
                    provider: None,
                    structural_key: format!("tool:{}", tool.name),
                    content_digest: err_sig.clone(),
                    normalized_action_sig: Some(action_sig.clone()),
                    normalized_error_sig: Some(err_sig),
                    had_tool_calls: false,
                    truncated_or_context_overflow: false,
                    current_max_tokens: None,
                    normalized_text: Some(err_str),
                    state_digest: None,
                };
                match self.watchdog.evaluate_observation(input.task_id, obs) {
                    iv @ (orbit_core::LoopIntervention::InjectSteeringNudge { .. }
                    | orbit_core::LoopIntervention::SuppressSignatureAndNudge { .. }
                    | orbit_core::LoopIntervention::AutoBoostMaxTokens { .. }
                    | orbit_core::LoopIntervention::CrossProviderFreshEyes { .. }) => {
                        self.watchdog
                            .set_pending_intervention(input.task_id, iv.clone());
                        let _ = self
                            .store
                            .record_event(RecordEventParams {
                                ts: OffsetDateTime::now_utc(),
                                workflow_id: wf_id,
                                task_id: Some(input.task_id),
                                attempt_epoch: Some(input.attempt_epoch),
                                execution_mode: exec_mode,
                                kind: EventKind::LoopHealingTriggered,
                                detail: serde_json::to_value(&iv)
                                    .unwrap_or(serde_json::Value::Null),
                            })
                            .await;
                    }
                    orbit_core::LoopIntervention::PauseTask {
                        pattern,
                        tier: _,
                        reason,
                    } => {
                        let _ = self
                            .store
                            .record_event(RecordEventParams {
                                ts: OffsetDateTime::now_utc(),
                                workflow_id: wf_id,
                                task_id: Some(input.task_id),
                                attempt_epoch: Some(input.attempt_epoch),
                                execution_mode: exec_mode,
                                kind: EventKind::VelocityWatchdogTripped,
                                detail: json!({ "pattern": pattern, "reason": reason }),
                            })
                            .await;
                        let _ = self
                            .store
                            .transition_task(
                                input.task_id,
                                TaskTransitionTrigger::Paused {
                                    reason: reason.clone(),
                                },
                                None,
                                OffsetDateTime::now_utc(),
                            )
                            .await;
                        return Err(CoreError::VelocityWatchdogTripped { reason }.into());
                    }
                    orbit_core::LoopIntervention::None => {}
                }
                return Err(err);
            }
            Err(_elapsed) => {
                self.handle_tool_failure(
                    res_id,
                    active_effect_id,
                    input.task_id,
                    input.attempt_epoch,
                    now,
                )
                .await;
                return Err(CoreError::ToolTimeout {
                    tool_name: tool.name.clone(),
                    timeout_ms: tool.timeout_ms,
                }
                .into());
            }
        };

        // 10. Settle budget, complete effect, propagate taint, page large output, commit checkpoint
        {
            let mut b = self.budget.lock().await;
            let _ = b.settle(res_id, tool_delta)?;
        }

        let output_str = serde_json::to_string(&raw_output).map_err(StateError::Serialization)?;
        if let Some(eff_id) = active_effect_id {
            self.store
                .transition_effect(
                    eff_id,
                    Some(input.attempt_epoch),
                    EffectTransition::MarkSucceeded {
                        receipt_ref: Some(PayloadRef::Inline {
                            media_type: "application/json".to_string(),
                            body: output_str.clone(),
                        }),
                    },
                    now,
                )
                .await?;
        }

        let next_taint = stored_task.taint_state.join(tool.trust_level, &tool.name);
        if next_taint != stored_task.taint_state {
            self.store
                .update_task_taint(input.task_id, &next_taint, now)
                .await?;
        }

        let (final_output, artifact_ref, paged) = if output_str.len()
            > self.config.inline_tool_output_limit_bytes
        {
            let (digest, byte_len) = match self.artifacts.put_bytes(output_str.as_bytes()).await? {
                PayloadRef::Blob {
                    digest, byte_len, ..
                } => (digest, byte_len),
                PayloadRef::Inline { body, .. } => {
                    let d = ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
                    (d, body.len() as u64)
                }
            };
            let uri = format!("orbit://artifact/{digest}");
            let prov_record = ValueProvenance {
                value_ref: uri.clone(),
                origin: ProvenanceOrigin::ToolOutput {
                    tool_name: tool.name.clone(),
                    server_id: None,
                },
                taint: next_taint.clone(),
                allowed_readers: None,
                sink_policy: match tool.trust_level {
                    ToolTrustLevel::Trusted => SinkPolicy::Any,
                    ToolTrustLevel::ConfidentialInternal | ToolTrustLevel::UntrustedExternal => {
                        SinkPolicy::ReadOnlyOnly
                    }
                },
                declassified_for_sinks: Vec::new(),
            };
            let _ = self
                .store
                .upsert_value_provenance(&tenant_id, input.task_id, &prov_record)
                .await;
            let preview: String = output_str.chars().take(512).collect();
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(input.task_id),
                    attempt_epoch: Some(input.attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ArtifactPaged,
                    detail: json!({
                        "tool_name": tool.name,
                        "digest": digest,
                        "byte_len": byte_len,
                    }),
                })
                .await?;
            (
                json!({
                    "artifact_ref": uri,
                    "digest": digest,
                    "byte_len": byte_len,
                    "preview": preview,
                }),
                Some(uri),
                true,
            )
        } else {
            (raw_output, None, false)
        };

        if tool.side_effect_class == ToolSideEffectClass::ReadOnly
            && exec_mode == ExecutionMode::Live
        {
            let mut guard = self.readonly_dedup_cache.lock().await;
            if guard.len() >= 1024 && !guard.contains_key(&attempt_key) {
                guard.clear();
            }
            let entry = guard.entry(attempt_key).or_default();
            if entry.len() < 128 {
                entry.insert(dedup_key, (final_output.clone(), next_taint.clone()));
            }
        }

        let response = InvokeToolResponse {
            status: "succeeded".to_string(),
            output: final_output,
            artifact_ref,
            paged,
            replayed: false,
            effect_id: active_effect_id,
            task_taint: next_taint,
        };

        if let Some(step_key) = input.req.step_key {
            let body_json = serde_json::to_string(&response).map_err(StateError::Serialization)?;
            let digest = ContentDigest::new(hex::encode(Sha256::digest(body_json.as_bytes())))?;
            let cp = CheckpointRecord {
                task_id: input.task_id,
                step_key,
                attempt_epoch: input.attempt_epoch,
                schema_version: 1,
                kind: CheckpointKind::ToolResponse,
                payload_ref: PayloadRef::Inline {
                    media_type: "application/json".to_string(),
                    body: body_json,
                },
                payload_digest: digest,
                request_digest: Some(req_digest),
                cost_nano_usd: NanoUsd::ZERO,
                created_at: now,
            };
            self.store.commit_checkpoint(&cp, now).await?;
        }

        let span = tracing::Span::current();
        span.record(
            "orbit.taint_state",
            format!("{:?}", response.task_taint).as_str(),
        );
        span.record("orbit.artifact_paged", response.paged);
        if let Some(ref aref) = response.artifact_ref {
            span.record("gen_ai.input.messages_ref", aref.as_str());
        }
        let total_us = req_start.elapsed().as_micros() as u64;
        let kernel_overhead_us = total_us.saturating_sub(tool_latency_ms.saturating_mul(1000));
        span.record("orbit.kernel_overhead_us", kernel_overhead_us);

        let _ = self
            .store
            .record_usage(UsageRecordParams {
                record_id: Uuid::new_v4(),
                workflow_id: wf_id,
                task_id: input.task_id,
                attempt_epoch: input.attempt_epoch,
                operation_kind: "tool".to_string(),
                provider: format!("{:?}", tool.kind).to_ascii_lowercase(),
                target_name: tool.name.clone(),
                usage_source: UsageSource::Measured,
                input_tokens: 0,
                output_tokens: 0,
                cost_nano_usd: NanoUsd::ZERO,
                replayed: false,
                kernel_overhead_us,
                upstream_latency_ms: tool_latency_ms,
                cache_hit: false,
                fallback_used: false,
                created_at: now,
            })
            .await;

        self.store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(input.task_id),
                attempt_epoch: Some(input.attempt_epoch),
                execution_mode: exec_mode,
                kind: EventKind::ToolInvoked,
                detail: json!({
                    "tool_name": tool.name,
                    "kind": tool.kind,
                    "paged": response.paged,
                    "effect_id": active_effect_id,
                }),
            })
            .await?;

        let ok_digest =
            orbit_core::semantic_signature(&tool.name, &normalized_args_json, &output_str);
        let ok_obs = orbit_core::TrajectoryObservation {
            call_kind: WatchdogOperationKind::Tool,
            target: tool.name.clone(),
            provider: None,
            structural_key: format!("tool:{}", tool.name),
            content_digest: ok_digest,
            normalized_action_sig: Some(action_sig),
            normalized_error_sig: None,
            had_tool_calls: false,
            truncated_or_context_overflow: false,
            current_max_tokens: None,
            normalized_text: None,
            state_digest: None,
        };
        match self.watchdog.evaluate_observation(input.task_id, ok_obs) {
            orbit_core::LoopIntervention::None => {
                if self
                    .watchdog
                    .record_progress_and_check_recovery(input.task_id)
                {
                    let _ = self
                        .store
                        .record_event(RecordEventParams {
                            ts: OffsetDateTime::now_utc(),
                            workflow_id: wf_id,
                            task_id: Some(input.task_id),
                            attempt_epoch: Some(input.attempt_epoch),
                            execution_mode: exec_mode,
                            kind: EventKind::LoopRecovered,
                            detail: json!({ "tool_name": tool.name }),
                        })
                        .await;
                }
            }
            iv @ (orbit_core::LoopIntervention::InjectSteeringNudge { .. }
            | orbit_core::LoopIntervention::SuppressSignatureAndNudge { .. }
            | orbit_core::LoopIntervention::AutoBoostMaxTokens { .. }
            | orbit_core::LoopIntervention::CrossProviderFreshEyes { .. }) => {
                self.watchdog
                    .set_pending_intervention(input.task_id, iv.clone());
                let _ = self
                    .store
                    .record_event(RecordEventParams {
                        ts: OffsetDateTime::now_utc(),
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::LoopHealingTriggered,
                        detail: serde_json::to_value(&iv).unwrap_or(serde_json::Value::Null),
                    })
                    .await;
            }
            orbit_core::LoopIntervention::PauseTask {
                pattern,
                tier: _,
                reason,
            } => {
                let _ = self
                    .store
                    .record_event(RecordEventParams {
                        ts: OffsetDateTime::now_utc(),
                        workflow_id: wf_id,
                        task_id: Some(input.task_id),
                        attempt_epoch: Some(input.attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::VelocityWatchdogTripped,
                        detail: json!({ "pattern": pattern, "reason": reason }),
                    })
                    .await;
                let _ = self
                    .store
                    .transition_task(
                        input.task_id,
                        TaskTransitionTrigger::Paused {
                            reason: reason.clone(),
                        },
                        None,
                        OffsetDateTime::now_utc(),
                    )
                    .await;
                return Err(CoreError::VelocityWatchdogTripped { reason }.into());
            }
        }

        Ok(response)
    }

    async fn handle_tool_failure(
        &self,
        res_id: ReservationId,
        effect_id: Option<EffectId>,
        task_id: TaskId,
        attempt_epoch: orbit_core::AttemptEpoch,
        now: OffsetDateTime,
    ) {
        {
            let mut b = self.budget.lock().await;
            let _ = b.release(res_id);
        }
        if let Some(eff_id) = effect_id {
            let _ = self
                .store
                .transition_effect(
                    eff_id,
                    Some(attempt_epoch),
                    EffectTransition::MarkOutcomeUnknown,
                    now,
                )
                .await;
            let _ = self
                .store
                .transition_task(
                    task_id,
                    TaskTransitionTrigger::RecoveryRequiresApproval {
                        reason: "mutating tool call ended with outcome_unknown".to_string(),
                    },
                    None,
                    now,
                )
                .await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn replay_from_source(
        &self,
        task_id: TaskId,
        wf_id: orbit_core::WorkflowId,
        attempt_epoch: orbit_core::AttemptEpoch,
        exec_mode: ExecutionMode,
        source_id: TaskId,
        step_key: &orbit_core::StepKey,
        req_digest: &ContentDigest,
        current_taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<InvokeToolResponse, GatewayError> {
        let cps = self.store.list_checkpoints(source_id).await?;
        let Some(cp) = cps
            .into_iter()
            .find(|c| &c.step_key == step_key && c.kind == CheckpointKind::ToolResponse)
        else {
            self.store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(attempt_epoch),
                    execution_mode: exec_mode,
                    kind: EventKind::ReplayDivergenceDetected,
                    detail: json!({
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
            let observed = ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
            if let Err(err) = cp.validate_for_replay(cp.schema_version, &observed, Some(req_digest))
            {
                self.store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(attempt_epoch),
                        execution_mode: exec_mode,
                        kind: EventKind::ReplayDivergenceDetected,
                        detail: json!({
                            "reason": err.code(),
                            "step_key": step_key,
                            "source_task_id": source_id,
                        }),
                    })
                    .await?;
                return Err(err.into());
            }
            let mut cached: InvokeToolResponse =
                serde_json::from_str(body).map_err(StateError::Serialization)?;
            cached.replayed = true;
            cached.task_taint = current_taint.clone();
            return Ok(cached);
        }

        Err(CoreError::ReplayRecordingMissing {
            step_key: step_key.as_str().to_string(),
        }
        .into())
    }

    async fn try_replay_own(
        &self,
        task_id: TaskId,
        step_key: &orbit_core::StepKey,
        current_taint: &TaintState,
    ) -> Result<Option<InvokeToolResponse>, GatewayError> {
        let cps = self.store.list_checkpoints(task_id).await?;
        if let Some(cp) = cps
            .into_iter()
            .find(|c| &c.step_key == step_key && c.kind == CheckpointKind::ToolResponse)
        {
            if let PayloadRef::Inline { body, .. } = &cp.payload_ref {
                let observed = ContentDigest::new(hex::encode(Sha256::digest(body.as_bytes())))?;
                cp.validate_for_resume(cp.schema_version, &observed)?;
                let mut cached: InvokeToolResponse =
                    serde_json::from_str(body).map_err(StateError::Serialization)?;
                cached.replayed = true;
                cached.task_taint = current_taint.clone();
                return Ok(Some(cached));
            }
        }
        Ok(None)
    }

    async fn fetch_mcp_tool_digest(
        &self,
        endpoint_url: &str,
        tool_name: &str,
        pinned_digest: &ContentDigest,
        timeout_ms: u64,
    ) -> Result<ContentDigest, GatewayError> {
        let rpc_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        });
        let mut req = self.http.post(endpoint_url).json(&rpc_req);
        if let Some(secret) = self.vault.get("mcp").or_else(|| self.vault.get(tool_name)) {
            req = req.bearer_auth(secret);
        }
        let resp = tokio::time::timeout(Duration::from_millis(timeout_ms.max(1)), req.send())
            .await
            .map_err(|_| CoreError::ToolTimeout {
                tool_name: tool_name.to_string(),
                timeout_ms,
            })?
            .map_err(|e| GatewayError::Upstream {
                status: 502,
                message: self.vault.redact(&e.to_string()),
                retryable: true,
            })?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let txt = resp.text().await.unwrap_or_default();
            return Err(GatewayError::Upstream {
                status,
                message: self.vault.redact(&txt),
                retryable: status >= 500 || status == 429,
            });
        }

        let val: serde_json::Value = resp.json().await.map_err(|e| GatewayError::Upstream {
            status: 502,
            message: e.to_string(),
            retryable: true,
        })?;

        let tools = val
            .pointer("/result/tools")
            .and_then(|v| v.as_array())
            .ok_or_else(|| CoreError::ToolNotFound {
                tool_name: tool_name.to_string(),
            })?;

        let found = tools
            .iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(tool_name))
            .ok_or_else(|| CoreError::ToolNotFound {
                tool_name: tool_name.to_string(),
            })?;

        let canonical = compute_canonical_mcp_tool_digest(found);
        if &canonical == pinned_digest {
            return Ok(canonical);
        }
        let has_extended_fields = found.get("title").is_some()
            || found.get("outputSchema").is_some()
            || found.get("output_schema").is_some()
            || found.get("annotations").is_some();
        if has_extended_fields {
            return Ok(canonical);
        }

        let desc = found
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("");
        let schema = found
            .get("inputSchema")
            .or_else(|| found.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({}));

        Ok(compute_tool_definition_digest(tool_name, desc, &schema)?)
    }

    async fn execute_mediated_tool(
        &self,
        tool: &ToolSpec,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, GatewayError> {
        match tool.kind {
            ToolKind::Mcp => {
                let url = tool.endpoint_url.as_deref().ok_or_else(|| {
                    StateError::NotFound(format!("MCP tool {} missing endpoint_url", tool.name))
                })?;
                let rpc_req = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": tool.name,
                        "arguments": arguments,
                    }
                });
                let mut req = self.http.post(url).json(&rpc_req);
                if let Some(secret) = self.vault.get("mcp").or_else(|| self.vault.get(&tool.name)) {
                    req = req.bearer_auth(secret);
                }
                let resp = req.send().await.map_err(|e| GatewayError::Upstream {
                    status: 502,
                    message: self.vault.redact(&e.to_string()),
                    retryable: true,
                })?;
                let status = resp.status();
                let raw = resp.text().await.unwrap_or_default();
                let redacted = self.vault.redact(&raw);
                if !status.is_success() {
                    return Err(GatewayError::Upstream {
                        status: status.as_u16(),
                        message: redacted,
                        retryable: status.as_u16() >= 500 || status.as_u16() == 429,
                    });
                }
                let parsed: serde_json::Value =
                    serde_json::from_str(&redacted).map_err(StateError::Serialization)?;
                Ok(parsed.get("result").cloned().unwrap_or(parsed))
            }
            ToolKind::Http => {
                let url = tool.endpoint_url.as_deref().ok_or_else(|| {
                    StateError::NotFound(format!("HTTP tool {} missing endpoint_url", tool.name))
                })?;
                let mut req = if tool.side_effect_class == ToolSideEffectClass::Mutating
                    || arguments.as_object().is_some_and(|m| !m.is_empty())
                {
                    self.http.post(url).json(arguments)
                } else {
                    self.http.get(url)
                };
                if let Some(secret) = self
                    .vault
                    .get("http")
                    .or_else(|| self.vault.get(&tool.name))
                {
                    req = req.bearer_auth(secret);
                }
                let resp = req.send().await.map_err(|e| GatewayError::Upstream {
                    status: 502,
                    message: self.vault.redact(&e.to_string()),
                    retryable: true,
                })?;
                let status = resp.status();
                let raw = resp.text().await.unwrap_or_default();
                let redacted = self.vault.redact(&raw);
                if !status.is_success() {
                    return Err(GatewayError::Upstream {
                        status: status.as_u16(),
                        message: redacted,
                        retryable: status.as_u16() >= 500 || status.as_u16() == 429,
                    });
                }
                Ok(serde_json::from_str(&redacted).unwrap_or_else(|_| json!({ "body": redacted })))
            }
            ToolKind::Filesystem => {
                let root = tool.root_dir.as_deref().ok_or_else(|| {
                    StateError::NotFound(format!("FS tool {} missing root_dir", tool.name))
                })?;
                let rel_path = arguments
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::ToolSchemaValidationFailed {
                        tool_name: tool.name.clone(),
                        reason: "missing string argument 'path'".to_string(),
                    })?;
                let target = resolve_confined_path(Path::new(root), rel_path)?;
                if tool.side_effect_class == ToolSideEffectClass::Mutating {
                    let content = arguments
                        .get("content")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| CoreError::ToolSchemaValidationFailed {
                            tool_name: tool.name.clone(),
                            reason: "missing string argument 'content'".to_string(),
                        })?;
                    if let Some(parent) = target.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(StateError::Io)?;
                    }
                    tokio::fs::write(&target, content.as_bytes())
                        .await
                        .map_err(StateError::Io)?;
                    Ok(json!({ "written_bytes": content.len(), "path": rel_path }))
                } else {
                    let bytes = tokio::fs::read(&target).await.map_err(StateError::Io)?;
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    Ok(json!({ "content": text, "byte_len": bytes.len() }))
                }
            }
            ToolKind::Wasm => {
                if self
                    .sandbox_kill_switch
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    return Err(GatewayError::Core(CoreError::InvalidInput {
                        reason: "SANDBOX_KILL_SWITCH_ACTIVE: sandbox execution is disabled by platform administrator".to_string(),
                    }));
                }
                let wasm_ref = tool.wasm_artifact_ref.as_ref().ok_or_else(|| {
                    StateError::NotFound(format!(
                        "Wasm tool {} missing wasm_artifact_ref",
                        tool.name
                    ))
                })?;
                let wasm_bytes = self.artifacts.get_bytes(wasm_ref).await?;
                let policy = tool
                    .sandbox_policy
                    .clone()
                    .unwrap_or_else(SandboxPolicy::default_wasm);
                let res = self
                    .wasm_sandbox
                    .execute(SandboxExecRequest {
                        policy,
                        active_caps: CapabilitySet::new(),
                        payload: SandboxPayload::Wasm {
                            wasm_bytes,
                            input_json: arguments.clone(),
                        },
                        now: OffsetDateTime::now_utc(),
                    })
                    .await
                    .map_err(|e| GatewayError::Core(e.into_core()))?;
                Ok(res.output_json)
            }
        }
    }

    /// Capability-filtered BM25 tool search (`INV-06` zero-leakage).
    pub async fn search_tools(
        &self,
        req: SearchToolsRequest,
    ) -> Result<SearchToolsResponse, GatewayError> {
        let task_id = TaskId::from_uuid(Uuid::parse_str(&req.task_id).map_err(|_| {
            CoreError::InvalidIdentifier {
                reason: format!("invalid task_id '{}'", req.task_id),
            }
        })?);
        let stored = self
            .store
            .get_task(task_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;
        let epoch = AttemptEpoch::new(req.attempt_epoch);
        stored.record.verify_epoch(epoch)?;

        let cap_set = self.store.list_capability_grants(task_id).await?;
        let grants: Vec<CapabilityGrant> = cap_set.grants().cloned().collect();
        let catalog = self.store.list_tools().await?;

        let side_effect_filter = match req.side_effect_filter.as_deref() {
            None => None,
            Some("read_only") => Some(ToolSideEffectClass::ReadOnly),
            Some("mutating") => Some(ToolSideEffectClass::Mutating),
            Some(other) => {
                return Err(CoreError::InvalidIdentifier {
                    reason: format!("invalid side_effect_filter '{other}'"),
                }
                .into());
            }
        };

        let now = OffsetDateTime::now_utc();
        let total_authorized = search_authorized_tools(
            &ToolSearchQuery {
                query: String::new(),
                max_results: 50,
                include_quarantined: false,
                side_effect_filter,
            },
            &catalog,
            &grants,
            now,
        )
        .len();

        let matches_core = search_authorized_tools(
            &ToolSearchQuery {
                query: req.query.clone(),
                max_results: req.max_results.unwrap_or(10),
                include_quarantined: false,
                side_effect_filter,
            },
            &catalog,
            &grants,
            now,
        );

        let include_schemas = req.include_schemas.unwrap_or(true);
        {
            let mut guard = self.disclosed_tools.lock().await;
            if guard.len() >= 1024 && !guard.contains_key(&(task_id, req.attempt_epoch)) {
                guard.clear();
            }
            let entry = guard.entry((task_id, req.attempt_epoch)).or_default();
            for m in &matches_core {
                entry.insert(m.tool_id);
            }
        }
        let matches: Vec<ToolSearchMatchDto> = matches_core
            .into_iter()
            .map(|m| {
                let input_schema = if include_schemas {
                    catalog
                        .iter()
                        .find(|t| t.tool_id == m.tool_id)
                        .and_then(|t| serde_json::from_str(&t.input_schema_json).ok())
                } else {
                    None
                };
                ToolSearchMatchDto {
                    tool_id: m.tool_id.to_string(),
                    name: m.name,
                    kind: match m.kind {
                        ToolKind::Mcp => "mcp",
                        ToolKind::Http => "http",
                        ToolKind::Filesystem => "filesystem",
                        ToolKind::Wasm => "wasm",
                    }
                    .to_string(),
                    side_effect_class: match m.side_effect_class {
                        ToolSideEffectClass::ReadOnly => "read_only",
                        ToolSideEffectClass::Mutating => "mutating",
                    }
                    .to_string(),
                    description: m.description,
                    score: m.score,
                    matched_terms: m.matched_terms,
                    input_schema,
                }
            })
            .collect();

        let _ = self
            .store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::ToolsSearched,
                detail: json!({
                    "query": req.query,
                    "total_authorized": total_authorized,
                    "match_count": matches.len(),
                }),
            })
            .await;

        Ok(SearchToolsResponse {
            query: req.query,
            total_authorized,
            matches,
        })
    }

    /// Bounded concurrent execution of validated `ReadOnly` tools (`INV-05` + `INV-04` + taint join).
    pub async fn invoke_batch(
        &self,
        req: InvokeToolBatchRequest,
    ) -> Result<InvokeToolBatchResponse, GatewayError> {
        let start = Instant::now();
        let task_id = TaskId::from_uuid(Uuid::parse_str(&req.task_id).map_err(|_| {
            CoreError::InvalidIdentifier {
                reason: format!("invalid task_id '{}'", req.task_id),
            }
        })?);
        let stored = self
            .store
            .get_task(task_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;
        let epoch = AttemptEpoch::new(req.attempt_epoch);
        stored.record.verify_epoch(epoch)?;
        let initial_taint = stored.taint_state.clone();

        let mut resolved = std::collections::BTreeMap::new();
        let mut batch_items = Vec::with_capacity(req.calls.len());
        for (index, call) in req.calls.iter().enumerate() {
            if !resolved.contains_key(&call.tool_name) {
                let spec = self
                    .store
                    .get_tool_by_name(&call.tool_name)
                    .await?
                    .ok_or_else(|| CoreError::ToolNotFound {
                        tool_name: call.tool_name.clone(),
                    })?;
                resolved.insert(call.tool_name.clone(), spec);
            }
            let step_key = StepKey::new(&call.step_key)?;
            let arg_bytes =
                serde_json::to_vec(&call.arguments).map_err(StateError::Serialization)?;
            let arguments_digest = ContentDigest::new(hex::encode(Sha256::digest(&arg_bytes)))?;
            batch_items.push(BatchToolItem {
                index,
                tool_name: call.tool_name.clone(),
                step_key,
                arguments_digest,
            });
        }

        let mut cfg = BatchValidationConfig::default();
        if let Some(mc) = req.max_concurrency {
            cfg.max_concurrency = mc.max(1);
        }
        let validated = validate_readonly_tool_batch(&batch_items, &resolved, &cfg)?;

        let sem = Arc::new(tokio::sync::Semaphore::new(validated.effective_concurrency));
        let mut join_set = tokio::task::JoinSet::new();

        for (index, call) in req.calls.into_iter().enumerate() {
            let permit_sem = Arc::clone(&sem);
            let gw = self.clone();
            let step_key = batch_items[index].step_key.clone();
            let tool_name = call.tool_name.clone();
            let observed_digest = call
                .observed_definition_digest
                .map(ContentDigest::new)
                .transpose()?;
            join_set.spawn(async move {
                let _permit = permit_sem.acquire_owned().await;
                let res = gw
                    .invoke_tool(ToolInvokeInput {
                        task_id,
                        attempt_epoch: epoch,
                        req: InvokeToolRequest {
                            tool_name: call.tool_name,
                            step_key: Some(step_key.clone()),
                            arguments: call.arguments,
                            idempotency_key: None,
                            observed_definition_digest: observed_digest,
                            approved_taint_override: false,
                            release_token: None,
                        },
                    })
                    .await;
                (index, tool_name, step_key.as_str().to_string(), res)
            });
        }

        let mut ordered: Vec<Option<BatchToolResultDto>> = vec![None; validated.items.len()];
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        let mut replayed_count = 0usize;

        while let Some(joined) = join_set.join_next().await {
            let (index, tool_name, step_key, res) = joined.map_err(|e| {
                GatewayError::State(StateError::InvalidState(format!(
                    "batch worker join error: {e}"
                )))
            })?;
            match res {
                Ok(ok_res) => {
                    succeeded += 1;
                    if ok_res.replayed {
                        replayed_count += 1;
                    }
                    ordered[index] = Some(BatchToolResultDto {
                        index,
                        tool_name,
                        step_key,
                        ok: true,
                        result: Some(ok_res),
                        error_code: None,
                        error_message: None,
                    });
                }
                Err(err) => {
                    failed += 1;
                    let code = match &err {
                        GatewayError::Core(c) => c.code().to_string(),
                        GatewayError::State(StateError::Core(c)) => c.code().to_string(),
                        GatewayError::State(_) => "STATE_ERROR".to_string(),
                        GatewayError::Upstream { .. } => "UPSTREAM_ERROR".to_string(),
                        GatewayError::CircuitBreakerTripped(..) => {
                            "CIRCUIT_BREAKER_TRIPPED".to_string()
                        }
                        GatewayError::ActionSignatureSuppressed { .. } => {
                            "ACTION_SIGNATURE_SUPPRESSED".to_string()
                        }
                        GatewayError::AllProvidersCoolingDown { .. } => {
                            "PROVIDERS_COOLING_DOWN".to_string()
                        }
                        GatewayError::Configuration { body, .. } => body.error.code.clone(),
                        GatewayError::ToolDescriptionPoisoned { .. } => {
                            "TOOL_DESCRIPTION_POISONED".to_string()
                        }
                        GatewayError::ProvenancePolicyViolation { .. } => {
                            "PROVENANCE_POLICY_VIOLATION".to_string()
                        }
                    };
                    ordered[index] = Some(BatchToolResultDto {
                        index,
                        tool_name,
                        step_key,
                        ok: false,
                        result: None,
                        error_code: Some(code),
                        error_message: Some(err.to_string()),
                    });
                }
            }
        }

        let results: Vec<BatchToolResultDto> = ordered.into_iter().flatten().collect();

        // Monotonic deterministic taint join across all succeeded items in index order.
        let mut observed_taints: Vec<(ToolTrustLevel, String)> = Vec::new();
        for item in &results {
            if item.ok {
                if let Some(spec) = resolved.get(&item.tool_name) {
                    observed_taints.push((spec.trust_level, spec.name.clone()));
                }
            }
        }
        let now = OffsetDateTime::now_utc();
        let final_taint = merge_batch_taints(&initial_taint, &observed_taints);
        if final_taint != initial_taint {
            self.store
                .update_task_taint(task_id, &final_taint, now)
                .await?;
        }

        let wall_time_ms = start.elapsed().as_millis() as u64;
        let _ = self
            .store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::ToolBatchExecuted,
                detail: json!({
                    "batch_size": results.len(),
                    "effective_concurrency": validated.effective_concurrency,
                    "succeeded": succeeded,
                    "failed": failed,
                    "replayed_count": replayed_count,
                    "wall_time_ms": wall_time_ms,
                }),
            })
            .await;

        Ok(InvokeToolBatchResponse {
            batch_size: results.len(),
            effective_concurrency: validated.effective_concurrency,
            succeeded,
            failed,
            replayed_count,
            wall_time_ms,
            task_taint: serde_json::to_value(&final_taint).unwrap_or(json!({"level": "clean"})),
            results,
        })
    }
}

fn required_capability_for_tool(
    tool: &ToolSpec,
    arguments: &serde_json::Value,
) -> Result<Capability, CoreError> {
    match tool.kind {
        ToolKind::Mcp => Capability::mcp_tool("mcp", &tool.name, WildcardPolicy::Deny),
        ToolKind::Http => {
            let host = tool
                .endpoint_url
                .as_deref()
                .and_then(extract_host)
                .unwrap_or("localhost");
            Capability::net_egress(host, WildcardPolicy::Deny)
        }
        ToolKind::Filesystem => {
            let raw_path = arguments
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::ToolSchemaValidationFailed {
                    tool_name: tool.name.clone(),
                    reason: "missing string argument 'path'".to_string(),
                })?;
            // Normalize into leading-slash POSIX style for Capability::fs_read/fs_write
            let norm = if raw_path.starts_with('/') {
                raw_path.to_string()
            } else {
                format!("/{raw_path}")
            };
            if tool.side_effect_class == ToolSideEffectClass::Mutating {
                Capability::fs_write(&norm, WildcardPolicy::Deny)
            } else {
                Capability::fs_read(&norm, WildcardPolicy::Deny)
            }
        }
        ToolKind::Wasm => Capability::mcp_tool("wasm", &tool.name, WildcardPolicy::Deny),
    }
}

fn extract_host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host_port = rest.split('/').next()?;
    Some(host_port.split(':').next().unwrap_or(host_port))
}

fn resolve_confined_path(root: &Path, rel_path: &str) -> Result<PathBuf, CoreError> {
    if rel_path.is_empty()
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.to_ascii_lowercase().contains("%2e")
        || rel_path.to_ascii_lowercase().contains("%2f")
    {
        return Err(CoreError::InvalidCapability {
            reason: format!("unsafe filesystem path '{rel_path}'"),
        });
    }

    let stripped = rel_path.trim_start_matches('/');
    let rel = Path::new(stripped);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::InvalidCapability {
                    reason: format!("path traversal or root component rejected in '{rel_path}'"),
                });
            }
        }
    }

    let canon_root = std::fs::canonicalize(root).map_err(|e| CoreError::InvalidCapability {
        reason: format!("invalid tool root_dir: {e}"),
    })?;

    // Per-component symlink walk from canon_root: rejects symlinked parent dirs,
    // dangling leaf symlinks, and trailing-slash symlink bypasses even when the
    // final target does not yet exist.
    let mut cur = canon_root.clone();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            continue;
        };
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let resolved =
                        std::fs::canonicalize(&cur).map_err(|_| CoreError::InvalidCapability {
                            reason: format!(
                                "dangling or escaping symlink rejected for '{rel_path}'"
                            ),
                        })?;
                    if !resolved.starts_with(&canon_root) {
                        return Err(CoreError::InvalidCapability {
                            reason: format!("symlink escape blocked for '{rel_path}'"),
                        });
                    }
                    cur = resolved;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Non-existent suffix beneath an already-verified canonical ancestor.
            }
            Err(e) => {
                return Err(CoreError::InvalidCapability {
                    reason: format!("cannot inspect path '{rel_path}': {e}"),
                });
            }
        }
    }

    if !cur.starts_with(&canon_root) {
        return Err(CoreError::InvalidCapability {
            reason: format!("path escapes root_dir: '{rel_path}'"),
        });
    }
    Ok(cur)
}

fn validate_arguments_against_schema(
    tool_name: &str,
    schema_json: &str,
    arguments: &serde_json::Value,
) -> Result<(), CoreError> {
    let schema: serde_json::Value =
        serde_json::from_str(schema_json).map_err(|e| CoreError::ToolSchemaValidationFailed {
            tool_name: tool_name.to_string(),
            reason: format!("invalid registered schema JSON: {e}"),
        })?;

    if schema.get("type").and_then(|t| t.as_str()) == Some("object") {
        let Some(obj) = arguments.as_object() else {
            return Err(CoreError::ToolSchemaValidationFailed {
                tool_name: tool_name.to_string(),
                reason: "arguments must be a JSON object".to_string(),
            });
        };
        if let Some(req_arr) = schema.get("required").and_then(|r| r.as_array()) {
            for key_val in req_arr {
                if let Some(key) = key_val.as_str() {
                    if !obj.contains_key(key) {
                        return Err(CoreError::ToolSchemaValidationFailed {
                            tool_name: tool_name.to_string(),
                            reason: format!("missing required field '{key}'"),
                        });
                    }
                }
            }
        }
        if let Some(props) = schema.get("properties").and_then(|p| p.as_object()) {
            for (k, v) in obj {
                if let Some(prop_schema) = props.get(k) {
                    if let Some(expected_type) = prop_schema.get("type").and_then(|t| t.as_str()) {
                        let ok = match expected_type {
                            "string" => v.is_string(),
                            "number" => v.is_number(),
                            "integer" => v.is_i64() || v.is_u64(),
                            "boolean" => v.is_boolean(),
                            "object" => v.is_object(),
                            "array" => v.is_array(),
                            _ => true,
                        };
                        if !ok {
                            return Err(CoreError::ToolSchemaValidationFailed {
                                tool_name: tool_name.to_string(),
                                reason: format!("field '{k}' expected type '{expected_type}'"),
                            });
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_confined_path_rejects_dangling_and_dir_symlinks() {
        let base = std::env::temp_dir().join(format!("orbit-sbx-jail-{}", Uuid::new_v4()));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Normal non-existent write under valid root is allowed.
        let ok = resolve_confined_path(&root, "nested/newfile.txt");
        assert!(ok.is_ok());

        // Attempt symlink creation (may require Developer Mode / privilege on Windows).
        let dangling_link = root.join("dangling.txt");
        let dir_link = root.join("sub");
        let created_dangling = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(outside.join("nonexistent.txt"), &dangling_link).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(outside.join("nonexistent.txt"), &dangling_link)
                    .is_ok()
            }
        };
        if created_dangling {
            assert!(
                resolve_confined_path(&root, "dangling.txt").is_err(),
                "dangling symlink write-through must be rejected"
            );
        }
        let created_dir = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside, &dir_link).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_dir(&outside, &dir_link).is_ok()
            }
        };
        if created_dir {
            assert!(
                resolve_confined_path(&root, "sub/newfile.txt").is_err(),
                "symlinked parent dir write-through must be rejected"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
