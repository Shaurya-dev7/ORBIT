//! Native Streamable HTTP MCP JSON-RPC 2.0 endpoint (`POST /v1/mcp`).

use std::sync::atomic::Ordering;

use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use orbit_core::{
    authorize_action, AuthAction, AuthPrincipal, EffectStatus, EventKind, StateScope, TaskId,
    TaskState,
};
use orbit_state::{
    CreateSteeringDirectiveParams, RecordEventParams, SearchSharedStateParams, StateCallerContext,
    StateError,
};
use serde_json::{json, Value};

use crate::handlers::{req_id, ApiError};
use crate::AppState;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message
            }
        })),
    )
        .into_response()
}

fn mcp_tool_text(payload: Value, is_error: bool) -> Value {
    let text = match payload {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "orbit_workspace_status",
            "description": "Inspect the caller tenant's prepaid credit balance (USD), guardrails, configured BYOK provider hints (never raw keys), and kernel health.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "orbit_list_tasks",
            "description": "List recent tasks belonging strictly to the authenticated tenant.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "description": "Optional task state filter (pending, running, paused, completed, failed, cancelled)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "orbit_get_task_trace",
            "description": "Inspect a task's current state, attempt_epoch, recent events, and any OUTCOME_UNKNOWN external effects.",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the task owned by the authenticated tenant." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "orbit_steer_task",
            "description": "Inject a live <system-reminder> steering directive into an active task owned by the authenticated tenant (requires Operator/Admin role).",
            "inputSchema": {
                "type": "object",
                "required": ["task_id", "message"],
                "properties": {
                    "task_id": { "type": "string" },
                    "message": { "type": "string" },
                    "persistent": { "type": "boolean", "default": false }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "orbit_search_memory",
            "description": "Run 1-RTT hybrid memory search (BM25 + Vector RRF) scoped strictly to the authenticated tenant.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "scope_kind": { "type": "string", "enum": ["task", "workflow", "global"] },
                    "scope_id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 8 },
                    "hydrate_top_k": { "type": "integer", "minimum": 0, "maximum": 16, "default": 4 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "orbit_diagnose_error",
            "description": "Diagnose an ORBIT kernel or Cloud Portal error code with root cause, human/AI remediation steps, and canonical documentation URL.",
            "inputSchema": {
                "type": "object",
                "required": ["error_code"],
                "properties": {
                    "error_code": { "type": "string" },
                    "http_status": { "type": "integer" },
                    "context": { "type": "string" }
                },
                "additionalProperties": false
            }
        }
    ])
}

fn diagnose_error_payload(
    error_code: &str,
    http_status: Option<u64>,
    context: Option<&str>,
) -> Value {
    let norm = error_code.trim().to_ascii_uppercase();
    let slug = norm.to_ascii_lowercase().replace('_', "-");
    let (root_cause, human_fix, ai_fix) = match norm.as_str() {
        "UNAUTHENTICATED" | "API_KEY_INVALID" | "ORBIT_API_KEY_REQUIRED" => (
            "Missing, revoked, expired, or malformed orb_... API key or Bearer token.",
            "Mint a fresh API key in ORBIT Cloud Portal (after completing workspace onboarding) and export ORBIT_API_KEY.",
            "Verify the client sends `Authorization: Bearer orb_...` (or `X-API-Key`) loaded from environment variables without hardcoding.",
        ),
        "ONBOARDING_REQUIRED" => (
            "Workspace DPDP onboarding has not been completed for this tenant.",
            "Open ORBIT Cloud Portal and finish Stage 2 workspace onboarding (consent + workspace name) before minting API keys.",
            "Inform the user to complete workspace onboarding in ORBIT Cloud Portal first, then retry key generation.",
        ),
        "TENANT_CREDITS_EXHAUSTED" => (
            "Prepaid NanoUsd credit wallet reached the $0.00 hard stop (HTTP 402).",
            "Top up prepaid credits in ORBIT Cloud Portal (Dodo USD or Razorpay INR).",
            "Pause retries immediately instead of looping on 402; notify the user to add prepaid credits.",
        ),
        "BUDGET_EXCEEDED" => (
            "Requested LLM or tool execution would exceed the Fleet, Workflow, or Task NanoUsd budget ceiling (INV-04).",
            "Increase the task/workflow budget ceiling or inspect step spend in the ORBIT Ops Console.",
            "Do not retry the same expensive call; compact context or ask the operator to raise the budget limit.",
        ),
        "CAPABILITY_DENIED" | "CAPABILITY_CEILING_EXCEEDED" | "CAPABILITY_ESCALATION_DENIED" => (
            "Task attempted a model, host, or tool outside its default-deny capability grant or blueprint ceiling (INV-06).",
            "Grant the required least-privilege capability on the agent blueprint and task submission.",
            "Check requested_capabilities against the agent's capability_ceiling and remove unauthorized tool/host calls.",
        ),
        "TAINT_POLICY_BLOCKED" => (
            "Untrusted external data (UntrustedExternal) attempted to influence a sensitive sink or state key without quarantine.",
            "Route untrusted external text through `ctx.quarantined_extract` or bind sensitive tool arguments upfront via `bound_params`.",
            "Use `quarantined_extract` to parse untrusted external content into typed facts instead of passing raw external text to mutating tools.",
        ),
        "STALE_EPOCH" => (
            "A fenced zombie worker attempted a state write or completion using an older attempt_epoch (INV-02).",
            "No manual intervention needed if the new attempt is progressing; verify only one active worker holds the task lease.",
            "Abort work in the stale worker immediately; never retry with an outdated attempt_epoch.",
        ),
        "BLIND_RETRY_FORBIDDEN" | "INVALID_EFFECT_TRANSITION" => (
            "An external side effect crashed mid-flight and entered OUTCOME_UNKNOWN (INV-05).",
            "Inspect the external system receipt and resolve the paused effect via `orbit approve` or `POST /v1/effects/{id}/resolve`.",
            "Never re-execute the external mutation automatically; surface the paused effect ID to the operator for reconciliation.",
        ),
        "TOOL_DEFINITION_DRIFT" => (
            "An MCP or external tool schema hash changed after approval.",
            "Inspect the tool diff and re-approve the pinned digest via `POST /v1/tools/{id}/approve-pin`.",
            "Halt tool execution and ask the operator to review and approve the updated tool definition digest.",
        ),
        "RATE_LIMITED" | "BACKPRESSURE" => (
            "Per-tenant RPM/TPM shaper, upstream provider 429 cooldown, or admission queue watermark reached.",
            "Allow exponential backoff or configure fallback providers in your routing policy.",
            "Back off respecting `Retry-After` or route to a healthy fallback model via ORBIT's Peak-EWMA router.",
        ),
        "PLATFORM_DRAIN_MODE" | "SANDBOX_KILL_SWITCH_ACTIVE" => (
            "Platform maintenance drain or emergency Tier-2 sandbox kill switch is active.",
            "Check `/status/` or `/v1/admin/kill-switches` and wait for maintenance to complete.",
            "Pause new dispatches and surface the platform maintenance status to the user.",
        ),
        _ => (
            "Unrecognized or generic ORBIT error code.",
            "Check the full error payload (`code`, `message`, `request_id`) in ORBIT Ops Console or `/docs/#errors`.",
            "Inspect HTTP status and error message, verify auth/capabilities/credits, and consult `https://orbitkernel.dev/docs/#errors`.",
        ),
    };

    json!({
        "error_code": norm,
        "http_status": http_status,
        "context": context,
        "root_cause": root_cause,
        "human_fix": human_fix,
        "ai_fix": ai_fix,
        "docs_url": format!("https://orbitkernel.dev/docs/errors/#{slug}")
    })
}

/// `POST /v1/mcp` — Tenant-scoped Streamable HTTP MCP JSON-RPC 2.0 server.
pub async fn mcp_rpc(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let params = req.get("params");

    if method == "notifications/initialized" && req.get("id").is_none() {
        return Ok(StatusCode::ACCEPTED.into_response());
    }

    match method {
        "initialize" => Ok(rpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "serverInfo": {
                    "name": "orbit-kernel",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                }
            }),
        )),
        "ping" | "notifications/initialized" => Ok(rpc_ok(id, json!({}))),
        "tools/list" => {
            authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            Ok(rpc_ok(id, json!({ "tools": tool_definitions() })))
        }
        "resources/list" => {
            authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            Ok(rpc_ok(
                id,
                json!({
                    "resources": [
                        {
                            "uri": "orbit://docs/quickstart",
                            "name": "ORBIT 5-Minute SDK & MCP Quickstart",
                            "mimeType": "text/markdown"
                        },
                        {
                            "uri": "orbit://docs/errors",
                            "name": "ORBIT Kernel Error Code Reference",
                            "mimeType": "text/markdown"
                        }
                    ]
                }),
            ))
        }
        "resources/read" => {
            authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            let uri = params
                .and_then(|p| p.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = match uri {
                "orbit://docs/quickstart" => {
                    "# ORBIT Quickstart\nPoint OpenAI/Vercel AI SDKs to `/v1/chat/completions` or `/v1/responses` with `Authorization: Bearer $ORBIT_API_KEY`. Never commit raw `orb_...` keys."
                }
                "orbit://docs/errors" => {
                    "# ORBIT Error Codes\n401 UNAUTHENTICATED/API_KEY_INVALID | 402 TENANT_CREDITS_EXHAUSTED | 403 CAPABILITY_DENIED/ONBOARDING_REQUIRED/TAINT_POLICY_BLOCKED | 409 STALE_EPOCH/BLIND_RETRY_FORBIDDEN/TOOL_DEFINITION_DRIFT | 429 RATE_LIMITED/BACKPRESSURE"
                }
                _ => return Ok(rpc_err(id, -32602, "unknown resource URI")),
            };
            Ok(rpc_ok(
                id,
                json!({
                    "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": text }]
                }),
            ))
        }
        "tools/call" => {
            let Some(p) = params else {
                return Ok(rpc_err(id, -32602, "missing params"));
            };
            let tool_name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let args = p.get("arguments").unwrap_or(&Value::Null);
            let now = state.ops.clock.now();

            match tool_name {
                "orbit_workspace_status" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let default_enforced = state.ops.cloud_credits_enabled.load(Ordering::Relaxed);
                    let credits = state
                        .store
                        .get_or_create_credit_account(&principal.tenant_id, default_enforced, now)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let guardrails = state
                        .store
                        .get_tenant_guardrails(&principal.tenant_id)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let keys = state
                        .store
                        .list_tenant_provider_keys(&principal.tenant_id)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let health = state.store.check_health(state.artifacts.as_ref()).await;

                    let providers: Vec<Value> = keys
                        .into_iter()
                        .map(|k| {
                            json!({
                                "provider": k.provider,
                                "key_hint": k.key_hint,
                                "updated_at": k.updated_at.to_string()
                            })
                        })
                        .collect();

                    Ok(rpc_ok(
                        id,
                        mcp_tool_text(
                            json!({
                                "tenant_id": principal.tenant_id.as_str(),
                                "balance_nano_usd": credits.balance_nano_usd,
                                "balance_usd": format!("{:.4}", (credits.balance_nano_usd as f64) / 1_000_000_000.0),
                                "enforce_credits": credits.enforced,
                                "guardrails": guardrails.map(|g| json!({
                                    "pii_mode": g.pii_mode,
                                    "pii_preset": g.pii_preset,
                                    "daily_spend_cap_nano_usd": g.daily_spend_cap_nano_usd,
                                })),
                                "byok_providers": providers,
                                "kernel_healthy": health.status != "unhealthy",
                            }),
                            false,
                        ),
                    ))
                }
                "orbit_list_tasks" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let status = match args.get("status").and_then(Value::as_str) {
                        Some(raw) => match serde_json::from_value::<TaskState>(Value::String(
                            raw.to_ascii_lowercase(),
                        )) {
                            Ok(s) => Some(s),
                            Err(_) => {
                                return Ok(rpc_ok(
                                    id,
                                    mcp_tool_text(
                                        json!({ "error": "INVALID_STATUS", "status": raw }),
                                        true,
                                    ),
                                ))
                            }
                        },
                        None => None,
                    };
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(20)
                        .clamp(1, 100) as u32;
                    let tasks = state
                        .store
                        .list_tasks_for_tenant(&principal.tenant_id, status, limit)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let items: Vec<Value> = tasks
                        .into_iter()
                        .map(|t| {
                            json!({
                                "task_id": t.record.id.to_string(),
                                "workflow_id": t.record.workflow_id.to_string(),
                                "state": t.record.state,
                                "attempt_epoch": t.record.attempt_epoch,
                                "created_at": t.record.created_at.to_string(),
                            })
                        })
                        .collect();
                    Ok(rpc_ok(id, mcp_tool_text(json!({ "tasks": items }), false)))
                }
                "orbit_get_task_trace" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let raw_id = args.get("task_id").and_then(Value::as_str).unwrap_or("");
                    let Ok(tid_uuid) = uuid::Uuid::parse_str(raw_id) else {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "INVALID_TASK_ID" }), true),
                        ));
                    };
                    let tid = TaskId::from_uuid(tid_uuid);
                    let owner = state
                        .store
                        .get_task_tenant(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    if owner.as_ref() != Some(&principal.tenant_id) {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "TASK_NOT_FOUND" }), true),
                        ));
                    }
                    let stored = state
                        .store
                        .get_task(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let Some(task) = stored else {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "TASK_NOT_FOUND" }), true),
                        ));
                    };
                    let events = state
                        .store
                        .list_events_for_task(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let effects = state
                        .store
                        .list_effects_for_task(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let outcome_unknown: Vec<Value> = effects
                        .into_iter()
                        .filter(|e| e.status == EffectStatus::OutcomeUnknown)
                        .map(|e| {
                            json!({
                                "effect_id": e.effect_id.to_string(),
                                "idempotency_key": e.idempotency_key.as_str(),
                                "status": "outcome_unknown"
                            })
                        })
                        .collect();
                    let recent_events: Vec<Value> = events
                        .into_iter()
                        .rev()
                        .take(15)
                        .map(|ev| {
                            json!({
                                "seq_id": ev.seq_id,
                                "kind": format!("{:?}", ev.kind),
                                "ts": ev.ts.to_string()
                            })
                        })
                        .collect();

                    Ok(rpc_ok(
                        id,
                        mcp_tool_text(
                            json!({
                                "task_id": task.record.id.to_string(),
                                "state": task.record.state,
                                "attempt_epoch": task.record.attempt_epoch,
                                "outcome_unknown_effects": outcome_unknown,
                                "recent_events": recent_events,
                            }),
                            false,
                        ),
                    ))
                }
                "orbit_steer_task" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let raw_id = args.get("task_id").and_then(Value::as_str).unwrap_or("");
                    let message = args
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let persistent = args
                        .get("persistent")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let Ok(tid_uuid) = uuid::Uuid::parse_str(raw_id) else {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "INVALID_TASK_ID" }), true),
                        ));
                    };
                    let tid = TaskId::from_uuid(tid_uuid);
                    if message.is_empty() {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "EMPTY_MESSAGE" }), true),
                        ));
                    }
                    let owner = state
                        .store
                        .get_task_tenant(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    if owner.as_ref() != Some(&principal.tenant_id) {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "TASK_NOT_FOUND" }), true),
                        ));
                    }
                    let Some(stored) = state
                        .store
                        .get_task(tid)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?
                    else {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "TASK_NOT_FOUND" }), true),
                        ));
                    };
                    if stored.record.state.is_terminal() {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "TASK_TERMINAL" }), true),
                        ));
                    }
                    let directive = state
                        .store
                        .enqueue_steering_directive(CreateSteeringDirectiveParams {
                            tenant_id: principal.tenant_id.clone(),
                            task_id: tid,
                            source: "mcp".to_string(),
                            actor: principal.subject.clone(),
                            message: message.to_string(),
                            persistent,
                            now,
                        })
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let _ = state
                        .store
                        .record_tenant_event(
                            &principal.tenant_id,
                            RecordEventParams {
                                ts: now,
                                workflow_id: stored.record.workflow_id,
                                task_id: Some(tid),
                                attempt_epoch: Some(stored.record.attempt_epoch),
                                kind: EventKind::TaskSteered,
                                execution_mode: orbit_core::ExecutionMode::Live,
                                detail: json!({
                                    "directive_id": directive.directive_id,
                                    "source": "mcp",
                                    "persistent": persistent,
                                }),
                            },
                        )
                        .await;
                    Ok(rpc_ok(
                        id,
                        mcp_tool_text(
                            json!({
                                "steered": true,
                                "directive_id": directive.directive_id,
                                "task_id": tid.to_string(),
                            }),
                            false,
                        ),
                    ))
                }
                "orbit_search_memory" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let query = args
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if query.is_empty() {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "EMPTY_QUERY" }), true),
                        ));
                    }
                    let scope_kind = args
                        .get("scope_kind")
                        .and_then(Value::as_str)
                        .and_then(|s| StateScope::parse(s).ok());
                    let scope_id = args
                        .get("scope_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(8)
                        .clamp(1, 50) as usize;
                    let hydrate_top_k = args
                        .get("hydrate_top_k")
                        .and_then(Value::as_u64)
                        .map(|v| (v as usize).min(16));
                    let prefix = super::coord::resolve_project_memory_prefix(
                        &state, &principal, &headers, rid,
                    )
                    .await?;
                    let res = state
                        .store
                        .search_shared_state(SearchSharedStateParams {
                            tenant_id: principal.tenant_id.clone(),
                            query: query.to_string(),
                            scope_kind,
                            scope_id,
                            tags: vec![],
                            limit,
                            include_snippet: true,
                            include_expired: false,
                            hydrate_top_k,
                            max_hydrated_bytes: Some(orbit_core::DEFAULT_STATE_HYDRATE_BYTES),
                            query_embedding: None,
                            rrf_k: None,
                            caller: StateCallerContext {
                                task_id: None,
                                attempt_epoch: None,
                                principals: vec!["operator".to_string(), principal.subject.clone()],
                            },
                            now,
                        })
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let hits: Vec<Value> = res
                        .hits
                        .into_iter()
                        .filter_map(|h| {
                            let visible_key =
                                super::coord::strip_project_key_prefix(prefix.as_deref(), &h.key)?;
                            Some(json!({
                                "scope": format!("{:?}", h.scope),
                                "scope_id": h.scope_id,
                                "key": visible_key,
                                "summary": h.summary,
                                "snippet": h.snippet,
                                "score": h.score,
                                "hydrated_value": h.hydrated_value,
                            }))
                        })
                        .collect();
                    Ok(rpc_ok(id, mcp_tool_text(json!({ "hits": hits }), false)))
                }
                "orbit_diagnose_error" => {
                    if let Err(e) =
                        authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
                    {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(
                                json!({ "error": e.code(), "message": e.to_string() }),
                                true,
                            ),
                        ));
                    }
                    let code = args.get("error_code").and_then(Value::as_str).unwrap_or("");
                    if code.trim().is_empty() {
                        return Ok(rpc_ok(
                            id,
                            mcp_tool_text(json!({ "error": "EMPTY_ERROR_CODE" }), true),
                        ));
                    }
                    let http_status = args.get("http_status").and_then(Value::as_u64);
                    let context = args.get("context").and_then(Value::as_str);
                    Ok(rpc_ok(
                        id,
                        mcp_tool_text(diagnose_error_payload(code, http_status, context), false),
                    ))
                }
                other => Ok(rpc_err(id, -32601, &format!("unknown tool '{other}'"))),
            }
        }
        other => Ok(rpc_err(id, -32601, &format!("method not found: {other}"))),
    }
}
