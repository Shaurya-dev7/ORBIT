//! Axum HTTP router and middleware for `orbit-api`.

use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{self, HeaderName};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use orbit_protocol::ApiErrorResponse;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::{info, Instrument};
use uuid::Uuid;

use crate::handlers::{self, AppState};

const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

fn request_timeout_for_path(path: &str) -> Duration {
    let is_long_route = path == "/v1/llm/chat/completions"
        || path == "/v1/chat/completions"
        || path == "/v1/plans"
        || path == "/v1/verifications/run"
        || path == "/v1/tools/invoke"
        || path.ends_with("/replan");
    if is_long_route {
        let llm_ms = std::env::var("ORBIT_LLM_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(120_000);
        let secs = (llm_ms / 1000).saturating_add(60).max(180);
        return Duration::from_secs(secs);
    }
    REQUEST_TIMEOUT
}

/// Builds the Stage 1 `/v1` Axum [`Router`] with request-ID, tracing, timeout, body limit,
/// CORS, optional `--ui-dir` static SPA fallback, and tenant/RBAC authentication.
pub fn build_router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/v1/health", get(handlers::health))
        .route("/v1/openapi.json", get(handlers::get_openapi_v1))
        .route(
            "/v1/agents",
            post(handlers::register_agent).get(handlers::list_agents),
        )
        .route("/v1/agents/{agent_id}", get(handlers::get_agent))
        .route(
            "/v1/tasks",
            post(handlers::submit_task).get(handlers::list_tasks),
        )
        .route("/v1/workflows/dag", post(handlers::submit_dag))
        .route(
            "/v1/workflows/{workflow_id}",
            get(handlers::get_workflow_summary),
        )
        .route("/v1/tasks/{task_id}", get(handlers::get_task))
        .route("/v1/tasks/{task_id}/cancel", post(handlers::cancel_task))
        .route("/v1/tasks/{task_id}/preempt", post(handlers::preempt_task))
        .route(
            "/v1/tasks/{task_id}/children",
            post(handlers::spawn_child_task),
        )
        .route("/v1/barriers", post(handlers::create_barrier))
        .route("/v1/barriers/{barrier_id}", get(handlers::get_barrier))
        .route(
            "/v1/executions/{execution_id}",
            get(handlers::get_execution),
        )
        .route(
            "/v1/executions/{execution_id}/events",
            get(handlers::get_execution_events),
        )
        .route(
            "/v1/executions/{execution_id}/checkpoints",
            post(handlers::submit_checkpoint).get(handlers::list_checkpoints),
        )
        .route(
            "/v1/executions/{execution_id}/effects",
            get(handlers::list_execution_effects),
        )
        .route(
            "/v1/executions/{execution_id}/replay",
            post(handlers::replay_execution),
        )
        .route(
            "/v1/effects/{effect_id}/resolve",
            post(handlers::resolve_effect),
        )
        .route(
            "/v1/tasks/{task_id}/capabilities/{grant_id}/revoke",
            post(handlers::revoke_capability),
        )
        .route(
            "/v1/llm/chat/completions",
            post(handlers::llm_chat_completions),
        )
        .route("/v1/chat/completions", post(handlers::llm_chat_completions))
        .route(
            "/v1/tools",
            post(handlers::register_tool).get(handlers::list_tools),
        )
        .route(
            "/v1/tools/{tool_id}/approve-pin",
            post(handlers::approve_tool_pin),
        )
        .route("/v1/tools/invoke", post(handlers::invoke_tool))
        .route(
            "/v1/artifacts/{digest}/slice",
            get(handlers::get_artifact_slice),
        )
        .route("/v1/metrics", get(handlers::get_metrics))
        .route("/v1/workers", get(handlers::list_workers))
        .route(
            "/v1/workers/{worker_id}/drain",
            post(handlers::drain_worker),
        )
        .route("/v1/state", get(handlers::list_shared_state))
        .route("/v1/state/tx", post(handlers::commit_state_tx))
        .route("/v1/state/conflicts", get(handlers::list_state_conflicts))
        .route(
            "/v1/state/{scope_kind}/{scope_id}/{key}",
            get(handlers::get_shared_state)
                .put(handlers::put_shared_state)
                .delete(handlers::delete_shared_state),
        )
        .route("/v1/leases/acquire", post(handlers::acquire_lease))
        .route("/v1/leases/renew", post(handlers::renew_lease))
        .route("/v1/leases/release", post(handlers::release_lease))
        .route("/v1/leases", get(handlers::list_leases))
        .route("/v1/messages/send", post(handlers::send_mailbox_message))
        .route("/v1/topics/subscribe", post(handlers::subscribe_topic))
        .route("/v1/topics/unsubscribe", post(handlers::unsubscribe_topic))
        .route("/v1/topics/publish", post(handlers::publish_topic_message))
        .route(
            "/v1/mailboxes/{mailbox_id}/receive",
            post(handlers::receive_mailbox_messages),
        )
        .route(
            "/v1/messages/{message_id}/ack",
            post(handlers::ack_mailbox_message),
        )
        .route(
            "/v1/messages/{message_id}/nack",
            post(handlers::nack_mailbox_message),
        )
        .route("/v1/dlq", get(handlers::list_dlq_messages))
        .route(
            "/v1/workflows/{workflow_id}/supervision",
            post(handlers::set_workflow_supervision_policy),
        )
        .route(
            "/v1/models",
            post(handlers::register_model).get(handlers::list_models),
        )
        .route(
            "/v1/models/{model_id}/health",
            post(handlers::set_model_health),
        )
        .route("/v1/models/route", post(handlers::route_model))
        .route(
            "/v1/providers",
            post(handlers::register_provider).get(handlers::list_providers),
        )
        .route("/v1/providers/{provider_id}", get(handlers::get_provider))
        .route(
            "/v1/plans",
            post(handlers::create_plan).get(handlers::list_plans),
        )
        .route("/v1/plans/{plan_id}", get(handlers::get_plan))
        .route("/v1/plans/{plan_id}/approve", post(handlers::approve_plan))
        .route(
            "/v1/plans/{plan_id}/replan",
            post(handlers::replan_workflow),
        )
        .route("/v1/context/build", post(handlers::build_context))
        .route(
            "/v1/workflows/{workflow_id}/context-bundles",
            get(handlers::list_context_bundles),
        )
        .route("/v1/verifications/run", post(handlers::run_verification))
        .route(
            "/v1/verifications/{verification_id}",
            get(handlers::get_verification),
        )
        .route(
            "/v1/workflows/{workflow_id}/verifications",
            get(handlers::list_verifications),
        )
        .route(
            "/v1/tenants",
            post(handlers::create_tenant).get(handlers::list_tenants),
        )
        .route("/v1/tenants/{tenant_id}", patch(handlers::update_tenant))
        .route(
            "/v1/auth/keys",
            post(handlers::create_api_key).get(handlers::list_api_keys),
        )
        .route("/v1/auth/keys/{key_id}", delete(handlers::revoke_api_key))
        .route("/v1/audit/export", get(handlers::export_audit))
        .route("/v1/dashboard/summary", get(handlers::dashboard_summary))
        .route("/v1/workflows", get(handlers::list_workflows))
        .route(
            "/v1/analytics/timeseries",
            get(handlers::get_analytics_timeseries),
        )
        .route("/v1/demo/simulate", post(handlers::simulate_demo))
        .route("/v1/approvals/pending", get(handlers::pending_approvals))
        .route("/v1/events/stream", get(handlers::stream_events))
        .fallback(handlers::serve_spa_or_404)
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_and_trace_middleware,
        ));

    if !state.cors_origins.is_empty() {
        let origins: Vec<HeaderValue> = state
            .cors_origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o.trim()).ok())
            .collect();
        if !origins.is_empty() {
            let cors = CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins))
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([
                    header::AUTHORIZATION,
                    header::CONTENT_TYPE,
                    HeaderName::from_static("x-api-key"),
                    HeaderName::from_static("last-event-id"),
                    HeaderName::from_static("x-orbit-task-id"),
                    HeaderName::from_static("x-orbit-attempt-epoch"),
                    HeaderName::from_static("x-orbit-step-key"),
                ])
                .allow_credentials(false);
            router = router.layer(cors);
        }
    }

    router.with_state(state)
}

async fn auth_and_trace_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let request_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(Uuid::new_v4);

    if let Ok(val) = HeaderValue::from_str(&request_id.to_string()) {
        req.headers_mut().insert("x-request-id", val);
    }

    let mut req = req;
    let is_llm_syscall = matches!(
        req.uri().path(),
        "/v1/chat/completions" | "/v1/llm/chat/completions"
    ) && req.headers().contains_key("x-orbit-task-id")
        && req.headers().contains_key("x-orbit-attempt-epoch");

    let skip_auth = req.uri().path() == "/v1/health"
        || req.uri().path() == "/v1/openapi.json"
        || (state.ui_dir.is_some() && !req.uri().path().starts_with("/v1"));
    if !skip_auth {
        let now = time::OffsetDateTime::now_utc();
        let auth_res = crate::auth::authenticate_request(
            req.headers(),
            state.store.as_ref(),
            &state.auth_config,
            state.api_key.as_deref(),
            now,
        )
        .await;

        let auth_res = if auth_res.is_err() && is_llm_syscall {
            if let Some(tid_str) = req
                .headers()
                .get("x-orbit-task-id")
                .and_then(|v| v.to_str().ok())
            {
                if let Ok(tid_uuid) = Uuid::parse_str(tid_str) {
                    let tid = orbit_core::TaskId::from_uuid(tid_uuid);
                    match state.store.get_task(tid).await {
                        Ok(Some(_)) => {
                            let tenant_id = state
                                .store
                                .get_task_tenant(tid)
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or_default();
                            match state.store.get_tenant(&tenant_id).await {
                                Ok(Some(tenant)) => {
                                    match orbit_core::verify_tenant_active(&tenant) {
                                        Ok(()) => Ok(orbit_core::AuthPrincipal {
                                            subject: format!("worker:task:{tid_uuid}"),
                                            tenant_id,
                                            project_id: None,
                                            roles: vec![orbit_core::Role::Worker],
                                            auth_method: orbit_core::AuthMethod::Local,
                                        }),
                                        Err(e) => Err(e),
                                    }
                                }
                                _ => auth_res,
                            }
                        }
                        _ => auth_res,
                    }
                } else {
                    auth_res
                }
            } else {
                auth_res
            }
        } else {
            auth_res
        };

        match auth_res {
            Ok(principal) => {
                req.extensions_mut().insert(principal);
            }
            Err(core_err) => {
                let status = match &core_err {
                    orbit_core::CoreError::Unauthenticated { .. }
                    | orbit_core::CoreError::ApiKeyInvalid { .. } => StatusCode::UNAUTHORIZED,
                    orbit_core::CoreError::TenantNotFound { .. } => StatusCode::NOT_FOUND,
                    _ => StatusCode::FORBIDDEN,
                };
                let wf = orbit_core::WorkflowId::from_uuid(Uuid::new_v4());
                let _ = state
                    .store
                    .ensure_workflow(wf, &orbit_core::BudgetLimits::default(), now)
                    .await;
                let _ = state
                    .store
                    .record_event(orbit_state::RecordEventParams {
                        ts: now,
                        workflow_id: wf,
                        task_id: None,
                        attempt_epoch: None,
                        execution_mode: orbit_core::ExecutionMode::Live,
                        kind: orbit_core::EventKind::AuthDenied,
                        detail: serde_json::json!({
                            "path": req.uri().path(),
                            "code": core_err.code(),
                            "reason": core_err.to_string(),
                        }),
                    })
                    .await;
                return (
                    status,
                    Json(ApiErrorResponse::from_core(&core_err, Some(request_id))),
                )
                    .into_response();
            }
        }
    } else {
        req.extensions_mut()
            .insert(orbit_core::AuthPrincipal::local_admin());
    }

    let method = req.method().clone();
    let uri = req.uri().path().to_string();
    let incoming_tp = req
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let req_span = tracing::info_span!(
        "orbit.http.request",
        http.method = %method,
        http.route = %uri,
        request_id = %request_id,
    );
    orbit_observability::attach_traceparent(&req_span, incoming_tp.as_deref());

    let is_sse = uri == "/v1/events/stream";
    let mut res = if is_sse {
        next.run(req).instrument(req_span).await
    } else {
        let timeout_dur = request_timeout_for_path(&uri);
        match tokio::time::timeout(timeout_dur, next.run(req).instrument(req_span)).await {
            Ok(resp) => resp,
            Err(_) => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(ApiErrorResponse::new(
                    "REQUEST_TIMEOUT",
                    "request timed out",
                    true,
                    Some(request_id),
                )),
            )
                .into_response(),
        }
    };

    if let Ok(val) = HeaderValue::from_str(&request_id.to_string()) {
        res.headers_mut().insert("x-request-id", val);
    }

    info!(%request_id, %method, path = %uri, status = %res.status(), "http request");
    res
}
