//! Smart Goal Runner HTTP handlers (`POST /v1/goals`, `GET /v1/goals`, `GET /v1/goals/{goal_id}`)
//! and idempotent DAG edge auto-context injection (`_orbit_context`).

use super::*;
use orbit_core::{IdempotencyKey, PayloadRef, TaintState, ToolTrustLevel};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

const INLINE_CONTEXT_MAX_BYTES: usize = 8 * 1024;
const MAX_GOAL_WAIT_MS: u64 = 120_000;
const GOAL_POLL_INTERVAL_MS: u64 = 150;

fn merge_taint(base: &TaintState, other: &TaintState) -> TaintState {
    match other {
        TaintState::Clean => base.clone(),
        TaintState::Confidential => base.join(ToolTrustLevel::ConfidentialInternal, "dag_parent"),
        TaintState::Tainted { sources } => {
            let mut next = base.clone();
            if sources.is_empty() {
                next = next.join(ToolTrustLevel::UntrustedExternal, "dag_parent");
            } else {
                for src in sources {
                    next = next.join(ToolTrustLevel::UntrustedExternal, src);
                }
            }
            next
        }
        TaintState::TaintedConfidential { sources } => {
            let mut next = base.join(ToolTrustLevel::ConfidentialInternal, "dag_parent");
            if sources.is_empty() {
                next = next.join(ToolTrustLevel::UntrustedExternal, "dag_parent");
            } else {
                for src in sources {
                    next = next.join(ToolTrustLevel::UntrustedExternal, src);
                }
            }
            next
        }
    }
}

fn taint_is_confidential(t: &TaintState) -> bool {
    matches!(
        t,
        TaintState::Confidential | TaintState::TaintedConfidential { .. }
    )
}

pub(super) fn goal_to_dto(g: GoalRecord) -> GoalResponse {
    GoalResponse {
        goal_id: g.goal_id,
        tenant_id: g.tenant_id,
        project_id: g.project_id,
        goal: g.goal_text,
        mode: g.execution_mode,
        routing_decision: g.routing_decision,
        status: g.status,
        plan_id: g.plan_id,
        workflow_id: g.workflow_id,
        root_task_id: g.root_task_id,
        verification_result: g
            .verification_result_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        final_output: g
            .final_output_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        final_artifact_ref: g.final_artifact_ref,
        error_message: g.error_message,
        created_at: g.created_at,
        updated_at: g.updated_at,
        completed_at: g.completed_at,
    }
}

/// Idempotently injects completed upstream DAG parent outputs (and monotonic `TaintState::join`)
/// into `_orbit_context` on every queued/waiting child task in `workflow_id`.
/// Outputs exceeding 8 KiB are offloaded to `state.artifacts` and passed by digest reference.
pub async fn inject_dag_child_contexts(
    state: &AppState,
    workflow_id: WorkflowId,
    now: OffsetDateTime,
) -> Result<usize, StateError> {
    let Some(summary) = state.store.get_workflow_summary(workflow_id).await? else {
        return Ok(0);
    };
    if summary.tasks.is_empty() || summary.dependencies.is_empty() {
        return Ok(0);
    }

    let by_id: HashMap<TaskId, &orbit_state::StoredTask> =
        summary.tasks.iter().map(|t| (t.record.id, t)).collect();
    let mut parents_by_child: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for edge in &summary.dependencies {
        parents_by_child
            .entry(edge.task_id)
            .or_default()
            .push(edge.depends_on_task_id);
    }

    let mut injected_count = 0usize;
    for (child_id, parent_ids) in parents_by_child {
        let Some(child) = by_id.get(&child_id) else {
            continue;
        };
        if !matches!(
            child.record.state,
            TaskState::Queued | TaskState::WaitingSync
        ) {
            continue;
        }
        // Only inject once every upstream parent is Completed.
        let mut parent_entries = Vec::with_capacity(parent_ids.len());
        let mut combined_taint = TaintState::default();
        let mut all_done = true;

        for pid in &parent_ids {
            let Some(parent) = by_id.get(pid) else {
                all_done = false;
                break;
            };
            if parent.record.state != TaskState::Completed {
                all_done = false;
                break;
            }
            combined_taint = merge_taint(&combined_taint, &parent.taint_state);

            let node_key = parent
                .dag_node_key
                .clone()
                .unwrap_or_else(|| pid.as_uuid().to_string());
            let mut entry = serde_json::json!({
                "task_id": pid.as_uuid().to_string(),
                "node_key": node_key,
                "taint": {
                    "untrusted_external": combined_taint.is_tainted(),
                    "confidential": taint_is_confidential(&combined_taint),
                },
            });

            if let Some(ref output) = parent.output_json {
                let raw_bytes = serde_json::to_vec(output).unwrap_or_default();
                if raw_bytes.len() > INLINE_CONTEXT_MAX_BYTES {
                    let stored_ref = state.artifacts.put_bytes(&raw_bytes).await?;
                    let digest_hex = match stored_ref {
                        PayloadRef::Blob { digest, .. } => digest.as_str().to_string(),
                        PayloadRef::Inline { .. } => String::new(),
                    };
                    let preview = String::from_utf8_lossy(&raw_bytes[..512.min(raw_bytes.len())])
                        .into_owned();
                    entry["artifact_ref"] = serde_json::json!(digest_hex);
                    entry["size_bytes"] = serde_json::json!(raw_bytes.len());
                    entry["preview"] = serde_json::json!(preview);
                } else {
                    entry["output"] = output.clone();
                }
            } else {
                entry["output"] = serde_json::Value::Null;
            }
            parent_entries.push(entry);
        }

        if !all_done || parent_entries.is_empty() {
            continue;
        }

        // Skip duplicate ContextBundle assembly if the child already has an explicit bundle or _orbit_context.
        let already_has_bundle = child
            .input_json
            .get("context_bundle_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let already_has_ctx = child.input_json.get("_orbit_context").is_some();

        let parent_summary_inputs: Vec<(String, serde_json::Value)> = parent_ids
            .iter()
            .filter_map(|pid| {
                let p = by_id.get(pid)?;
                let nk = p
                    .dag_node_key
                    .clone()
                    .unwrap_or_else(|| pid.as_uuid().to_string());
                let val = p.output_json.clone().unwrap_or(serde_json::Value::Null);
                Some((nk, val))
            })
            .collect();
        let compact_summaries =
            orbit_core::collect_parent_bundle_inputs(&parent_summary_inputs, 2048);

        let mut context_bundle_id: Option<String> = None;
        if !already_has_bundle && !already_has_ctx {
            let upstream_cands: Vec<orbit_core::UpstreamCandidate> = parent_ids
                .iter()
                .filter_map(|pid| {
                    let p = by_id.get(pid)?;
                    let nk = p
                        .dag_node_key
                        .clone()
                        .unwrap_or_else(|| pid.as_uuid().to_string());
                    Some(orbit_core::UpstreamCandidate {
                        node_key: nk,
                        task_id: *pid,
                        source_model_id: None,
                        output_json: p.output_json.clone().unwrap_or(serde_json::Value::Null),
                        taint: p.taint_state.clone(),
                        offloaded_artifact: None,
                    })
                })
                .collect();
            let bundle_id = orbit_core::ContextBundleId::from_uuid(Uuid::new_v4());
            let budget_cfg = orbit_core::ContextBudgetConfig::default();
            if let Ok(bundle) = orbit_core::assemble_context_bundle(
                bundle_id,
                workflow_id,
                child_id,
                None,
                upstream_cands,
                Vec::new(),
                Vec::new(),
                &budget_cfg,
                now,
            ) {
                if state
                    .store
                    .save_context_bundle(orbit_state::SaveContextBundleParams { bundle })
                    .await
                    .is_ok()
                {
                    context_bundle_id = Some(bundle_id.as_uuid().to_string());
                }
            }
        }

        let mut context_value = serde_json::json!({
            "parents": parent_entries,
            "parent_summaries": compact_summaries
                .into_iter()
                .map(|(k, s)| serde_json::json!({ "node_key": k, "summary": s }))
                .collect::<Vec<_>>(),
            "taint": {
                "untrusted_external": combined_taint.is_tainted(),
                "confidential": taint_is_confidential(&combined_taint),
            },
            "injected_at": now.format(&time::format_description::well_known::Rfc3339).unwrap_or_default(),
        });
        if let Some(bid) = context_bundle_id {
            context_value["context_bundle_id"] = serde_json::json!(bid);
        }

        let applied = state
            .store
            .inject_task_context_once(child_id, context_value, combined_taint.clone())
            .await?;
        if applied {
            injected_count += 1;
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id,
                    task_id: Some(child_id),
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::default(),
                    kind: EventKind::GoalContextInjected,
                    detail: serde_json::json!({
                        "child_task_id": child_id.as_uuid().to_string(),
                        "parent_count": parent_ids.len(),
                        "untrusted_external": combined_taint.is_tainted(),
                        "confidential": taint_is_confidential(&combined_taint),
                    }),
                })
                .await;
        }
    }

    Ok(injected_count)
}

async fn refresh_goal_status(
    state: &AppState,
    goal: &mut GoalRecord,
    now: OffsetDateTime,
) -> Result<(), StateError> {
    if goal.status.is_terminal() {
        return Ok(());
    }

    if let Some(wf_id) = goal.workflow_id {
        let _ = inject_dag_child_contexts(state, wf_id, now).await;
    }

    if let Some(root_tid) = goal.root_task_id {
        if let Some(task) = state.store.get_task(root_tid).await? {
            match task.record.state {
                TaskState::Completed => {
                    goal.status = GoalStatus::Completed;
                    goal.final_output_json = task
                        .output_json
                        .as_ref()
                        .and_then(|v| serde_json::to_string(v).ok());
                    goal.updated_at = now;
                    goal.completed_at = Some(now);
                    state.store.update_goal(goal).await?;
                    if let Some(wf_id) = goal.workflow_id {
                        let _ = state
                            .store
                            .record_event(RecordEventParams {
                                ts: now,
                                workflow_id: wf_id,
                                task_id: Some(root_tid),
                                attempt_epoch: None,
                                execution_mode: ExecutionMode::default(),
                                kind: EventKind::GoalCompleted,
                                detail: serde_json::json!({
                                    "goal_id": goal.goal_id.as_uuid().to_string(),
                                    "fast_path": true,
                                }),
                            })
                            .await;
                    }
                }
                TaskState::Failed | TaskState::Cancelled => {
                    goal.status = if task.record.state == TaskState::Cancelled {
                        GoalStatus::Cancelled
                    } else {
                        GoalStatus::Failed
                    };
                    goal.error_message = Some(format!(
                        "root task {} ended in {:?}",
                        root_tid, task.record.state
                    ));
                    goal.updated_at = now;
                    goal.completed_at = Some(now);
                    state.store.update_goal(goal).await?;
                    if let Some(wf_id) = goal.workflow_id {
                        let _ = state
                            .store
                            .record_event(RecordEventParams {
                                ts: now,
                                workflow_id: wf_id,
                                task_id: Some(root_tid),
                                attempt_epoch: None,
                                execution_mode: ExecutionMode::default(),
                                kind: EventKind::GoalFailed,
                                detail: serde_json::json!({
                                    "goal_id": goal.goal_id.as_uuid().to_string(),
                                    "reason": goal.error_message,
                                }),
                            })
                            .await;
                    }
                }
                TaskState::Paused => {
                    goal.status = GoalStatus::AwaitingApproval;
                    goal.updated_at = now;
                    state.store.update_goal(goal).await?;
                }
                _ => {}
            }
        }
        return Ok(());
    }

    if let Some(wf_id) = goal.workflow_id {
        let Some(summary) = state.store.get_workflow_summary(wf_id).await? else {
            return Ok(());
        };
        let tasks = summary.tasks;
        if tasks.is_empty() {
            return Ok(());
        }
        let all_completed = tasks.iter().all(|t| t.record.state == TaskState::Completed);
        let any_failed = tasks.iter().any(|t| t.record.state == TaskState::Failed);
        let any_cancelled = tasks.iter().any(|t| t.record.state == TaskState::Cancelled);
        let any_paused = tasks.iter().any(|t| t.record.state == TaskState::Paused);

        if all_completed {
            let final_task = tasks.iter().max_by_key(|t| t.record.updated_at);
            goal.status = GoalStatus::Completed;
            goal.final_output_json = final_task
                .and_then(|t| t.output_json.as_ref())
                .and_then(|v| serde_json::to_string(v).ok());
            goal.updated_at = now;
            goal.completed_at = Some(now);
            state.store.update_goal(goal).await?;
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: None,
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::default(),
                    kind: EventKind::GoalCompleted,
                    detail: serde_json::json!({
                        "goal_id": goal.goal_id.as_uuid().to_string(),
                        "fast_path": false,
                        "task_count": tasks.len(),
                    }),
                })
                .await;
        } else if any_failed {
            goal.status = GoalStatus::Failed;
            goal.error_message = Some("one or more DAG tasks failed".to_string());
            goal.updated_at = now;
            goal.completed_at = Some(now);
            state.store.update_goal(goal).await?;
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: None,
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::default(),
                    kind: EventKind::GoalFailed,
                    detail: serde_json::json!({
                        "goal_id": goal.goal_id.as_uuid().to_string(),
                        "reason": goal.error_message,
                    }),
                })
                .await;
        } else if any_cancelled {
            goal.status = GoalStatus::Cancelled;
            goal.updated_at = now;
            goal.completed_at = Some(now);
            state.store.update_goal(goal).await?;
        } else if any_paused {
            goal.status = GoalStatus::AwaitingApproval;
            goal.updated_at = now;
            state.store.update_goal(goal).await?;
        }
    }

    Ok(())
}

/// `POST /v1/goals` — One-command Smart Goal Runner.
pub async fn run_goal_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RunGoalRequest>,
) -> Result<(StatusCode, Json<GoalResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let goal_text = req.goal.trim().to_string();
    if goal_text.is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "goal must not be empty".to_string(),
            }),
            rid,
        ));
    }

    let now = state.supervisor.clock().now();
    let goal_id = GoalId::from_uuid(Uuid::new_v4());
    let workflow_id = WorkflowId::from_uuid(Uuid::new_v4());

    // Resolve optional project slug -> project_id scoped strictly to principal.tenant_id.
    let project_slug = req.project_slug.clone().or_else(|| {
        headers
            .get("x-orbit-project")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    let mut resolved_project_id: Option<String> = None;
    if let Some(ref slug) = project_slug {
        if let Ok(projects) = state.store.list_tenant_projects(&principal.tenant_id).await {
            if let Some(proj) = projects.into_iter().find(|p| p.slug == *slug) {
                resolved_project_id = Some(proj.project_id);
            } else {
                resolved_project_id = Some(slug.clone());
            }
        }
    }

    // Load active agents for THIS tenant only + their Role Cards.
    let agents = state
        .store
        .list_agents_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut agents_with_cards: Vec<(AgentSpec, AgentRoleCard)> = Vec::with_capacity(agents.len());
    for a in agents {
        let card = state
            .store
            .get_agent_role_card(a.agent_id, &a.version)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .unwrap_or_default();
        agents_with_cards.push((a, card));
    }

    let routing_decision = evaluate_goal_complexity(&goal_text, &agents_with_cards, req.mode);

    let mut goal = GoalRecord {
        goal_id,
        tenant_id: principal.tenant_id.clone(),
        project_id: resolved_project_id.clone(),
        goal_text: goal_text.clone(),
        execution_mode: req.mode,
        routing_decision: routing_decision.clone(),
        status: GoalStatus::Pending,
        plan_id: None,
        workflow_id: Some(workflow_id),
        root_task_id: None,
        verification_result_json: None,
        final_output_json: None,
        final_artifact_ref: None,
        error_message: None,
        created_at: now,
        updated_at: now,
        completed_at: None,
    };

    state
        .store
        .create_goal(&goal)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = state
        .store
        .record_event(RecordEventParams {
            ts: now,
            workflow_id,
            task_id: None,
            attempt_epoch: None,
            execution_mode: ExecutionMode::default(),
            kind: EventKind::GoalSubmitted,
            detail: serde_json::json!({
                "goal_id": goal_id.as_uuid().to_string(),
                "mode": req.mode.as_str(),
                "project_id": resolved_project_id,
            }),
        })
        .await;

    let wf_limits = req.budget_limits.clone().unwrap_or_default();
    let wf_owner = state
        .store
        .ensure_workflow_for_tenant(workflow_id, &principal.tenant_id, &wf_limits, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, Some(wf_owner), rid)?;

    match routing_decision {
        GoalRoutingDecision::SingleAgentFastPath {
            agent_id,
            ref reason,
        } => {
            let Some((agent_spec, _)) = agents_with_cards
                .iter()
                .find(|(a, _)| a.agent_id == agent_id)
            else {
                goal.status = GoalStatus::Failed;
                goal.error_message = Some(format!("selected agent {agent_id} not found"));
                goal.updated_at = now;
                goal.completed_at = Some(now);
                let _ = state.store.update_goal(&goal).await;
                return Err(ApiError::from_state(
                    StateError::NotFound(format!("agent {agent_id}")),
                    rid,
                ));
            };

            let task_id = TaskId::from_uuid(Uuid::new_v4());
            let mut input_obj = serde_json::json!({
                "goal": goal_text,
                "goal_id": goal_id.as_uuid().to_string(),
            });
            if let Some(ref pid) = resolved_project_id {
                input_obj["project_id"] = serde_json::json!(pid);
            }
            let idem = IdempotencyKey::new(format!("goal-{}", goal_id.as_uuid()))
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            let raw_input = serde_json::to_vec(&input_obj).unwrap_or_default();
            let request_digest = ContentDigest::new(hex::encode(Sha256::digest(&raw_input)))
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

            let submitted = state
                .store
                .submit_task(SubmitTaskParams {
                    task_id,
                    workflow_id,
                    agent_id: agent_spec.agent_id,
                    agent_version: agent_spec.version.clone(),
                    priority: "normal".to_string(),
                    idempotency_key: idem,
                    request_digest,
                    input_json: input_obj,
                    requested_caps: CapabilitySet::new(),
                    budget_limits: req.budget_limits.unwrap_or_default(),
                    deadline_at: None,
                    required_tags: Vec::new(),
                    now,
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;

            if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
                state
                    .store
                    .set_task_tenant(submitted.record.id, &principal.tenant_id)
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
            }

            goal.root_task_id = Some(submitted.record.id);
            goal.status = if req.require_human_approval {
                GoalStatus::AwaitingApproval
            } else {
                GoalStatus::Running
            };
            goal.updated_at = now;
            state
                .store
                .update_goal(&goal)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;

            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id,
                    task_id: Some(submitted.record.id),
                    attempt_epoch: None,
                    execution_mode: ExecutionMode::default(),
                    kind: EventKind::GoalShortCircuited,
                    detail: serde_json::json!({
                        "goal_id": goal_id.as_uuid().to_string(),
                        "agent_id": agent_id.as_uuid().to_string(),
                        "reason": reason,
                    }),
                })
                .await;
        }
        GoalRoutingDecision::MultiAgentDag { .. } => {
            let Some(ref planner) = state.planner else {
                goal.status = GoalStatus::Failed;
                goal.error_message = Some("planning engine unavailable".to_string());
                goal.updated_at = now;
                goal.completed_at = Some(now);
                let _ = state.store.update_goal(&goal).await;
                return Err(ApiError {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    body: ApiErrorResponse::new(
                        "PLANNER_UNAVAILABLE",
                        "planning engine is not configured on this orbitd instance",
                        false,
                        rid,
                    ),
                });
            };

            goal.status = GoalStatus::Planning;
            goal.updated_at = now;
            state
                .store
                .update_goal(&goal)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;

            let mut planner_cfg = req.planner_config.unwrap_or_default();
            if let Some(lim) = req
                .budget_limits
                .as_ref()
                .and_then(|b| b.cost_nano_usd)
                .map(|n| n.as_u64())
            {
                planner_cfg.budget_limit_nano_usd = Some(lim);
            }
            if req.require_human_approval {
                planner_cfg.require_human_approval = true;
            }

            let planner_req = CreatePlanRequest {
                workflow_id: Some(workflow_id),
                goal: goal_text.clone(),
                planner_config: planner_cfg,
                capability_ceiling: Vec::new(),
                available_agent_ids: None,
                auto_execute: !req.require_human_approval,
            };

            match planner
                .create_plan_for_tenant(planner_req, &principal.tenant_id, now)
                .await
            {
                Ok(plan_resp) => {
                    goal.plan_id = Some(plan_resp.plan.plan_id);
                    goal.workflow_id = Some(plan_resp.plan.workflow_id);
                    goal.status = match plan_resp.plan.status {
                        orbit_core::PlanStatus::PausedForApproval => GoalStatus::AwaitingApproval,
                        orbit_core::PlanStatus::Rejected | orbit_core::PlanStatus::Failed => {
                            goal.error_message = plan_resp.plan.rejection_reason.clone();
                            goal.completed_at = Some(now);
                            GoalStatus::Failed
                        }
                        _ => GoalStatus::Running,
                    };
                    goal.updated_at = now;
                    state
                        .store
                        .update_goal(&goal)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                }
                Err(err) => {
                    goal.status = GoalStatus::Failed;
                    goal.error_message = Some(err.to_string());
                    goal.updated_at = now;
                    goal.completed_at = Some(now);
                    let _ = state.store.update_goal(&goal).await;
                    let _ = state
                        .store
                        .record_event(RecordEventParams {
                            ts: now,
                            workflow_id,
                            task_id: None,
                            attempt_epoch: None,
                            execution_mode: ExecutionMode::default(),
                            kind: EventKind::GoalFailed,
                            detail: serde_json::json!({
                                "goal_id": goal_id.as_uuid().to_string(),
                                "reason": err.to_string(),
                            }),
                        })
                        .await;
                    return Err(ApiError::from_gateway(err, rid));
                }
            }
        }
    }

    if req.wait && !goal.status.is_terminal() {
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(MAX_GOAL_WAIT_MS)
            .clamp(250, MAX_GOAL_WAIT_MS);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        while tokio::time::Instant::now() < deadline && !goal.status.is_terminal() {
            tokio::time::sleep(Duration::from_millis(GOAL_POLL_INTERVAL_MS)).await;
            let poll_now = state.supervisor.clock().now();
            if let Err(e) = refresh_goal_status(&state, &mut goal, poll_now).await {
                return Err(ApiError::from_state(e, rid));
            }
        }
    }

    let status_code = if goal.status.is_terminal() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status_code, Json(goal_to_dto(goal))))
}

/// `GET /v1/goals/{goal_id}`
pub async fn get_goal_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(goal_id): Path<Uuid>,
) -> Result<Json<GoalResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let gid = GoalId::from_uuid(goal_id);
    let mut goal = state
        .store
        .get_goal(&principal.tenant_id, gid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("goal {goal_id}")), rid)
        })?;

    let now = state.supervisor.clock().now();
    let _ = refresh_goal_status(&state, &mut goal, now).await;

    Ok(Json(goal_to_dto(goal)))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListGoalsQuery {
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `GET /v1/goals`
pub async fn list_goals_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListGoalsQuery>,
) -> Result<Json<ListGoalsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let goals = state
        .store
        .list_goals(&principal.tenant_id, limit)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListGoalsResponse {
        goals: goals.into_iter().map(goal_to_dto).collect(),
    }))
}
