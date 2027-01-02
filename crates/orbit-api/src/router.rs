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
        || path == "/v1/responses"
        || path == "/v1/messages"
        || path == "/v1/llm/messages"
        || path == "/v1/embeddings"
        || path == "/v1/plans"
        || path == "/v1/goals"
        || path == "/v1/verifications/run"
        || path == "/v1/tools/invoke"
        || path == "/v1/tools/batch"
        || path == "/v1/quarantine/extract"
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

/// Canonical list of all `(METHOD, PATH)` endpoints mounted by [`build_router`].
/// Enforced against `protocol/openapi/v1/openapi.json` by `openapi_parity` tests.
#[must_use]
pub fn api_route_manifest() -> &'static [(&'static str, &'static str)] {
    &[
        ("GET", "/metrics"),
        ("GET", "/v1/health"),
        ("GET", "/v1/health/live"),
        ("GET", "/v1/health/ready"),
        ("GET", "/v1/openapi.json"),
        ("POST", "/v1/agents"),
        ("GET", "/v1/agents"),
        ("GET", "/v1/agents/{agent_id}"),
        ("POST", "/v1/tasks"),
        ("GET", "/v1/tasks"),
        ("POST", "/v1/workflows/dag"),
        ("GET", "/v1/workflows/{workflow_id}"),
        ("GET", "/v1/tasks/{task_id}"),
        ("POST", "/v1/tasks/{task_id}/cancel"),
        ("POST", "/v1/tasks/{task_id}/preempt"),
        ("POST", "/v1/tasks/{task_id}/steer"),
        ("DELETE", "/v1/tasks/{task_id}/steer/{directive_id}"),
        ("GET", "/v1/tasks/{task_id}/steering"),
        ("POST", "/v1/tasks/{task_id}/worker-complete"),
        ("POST", "/v1/tasks/{task_id}/worker-fail"),
        ("POST", "/v1/tasks/{task_id}/children"),
        ("POST", "/v1/barriers"),
        ("GET", "/v1/barriers/{barrier_id}"),
        ("GET", "/v1/executions/{execution_id}"),
        ("GET", "/v1/executions/{execution_id}/events"),
        ("POST", "/v1/executions/{execution_id}/checkpoints"),
        ("GET", "/v1/executions/{execution_id}/checkpoints"),
        ("GET", "/v1/executions/{execution_id}/effects"),
        ("POST", "/v1/executions/{execution_id}/replay"),
        ("POST", "/v1/effects/{effect_id}/resolve"),
        ("POST", "/v1/tasks/{task_id}/capabilities/{grant_id}/revoke"),
        ("POST", "/v1/llm/chat/completions"),
        ("POST", "/v1/chat/completions"),
        ("POST", "/v1/responses"),
        ("POST", "/v1/messages"),
        ("POST", "/v1/llm/messages"),
        ("POST", "/v1/embeddings"),
        ("GET", "/v1/gateway/runs"),
        ("GET", "/v1/gateway/runs/{run_id}"),
        ("POST", "/v1/quarantine/extract"),
        ("POST", "/v1/tools"),
        ("GET", "/v1/tools"),
        ("POST", "/v1/tools/{tool_id}/approve-pin"),
        ("POST", "/v1/tasks/{task_id}/provenance/declassify"),
        ("POST", "/v1/tools/invoke"),
        ("POST", "/v1/tools/search"),
        ("POST", "/v1/tools/batch"),
        ("GET", "/v1/artifacts/{digest}/slice"),
        ("GET", "/v1/metrics"),
        ("GET", "/v1/workers"),
        ("POST", "/v1/workers/{worker_id}/drain"),
        ("GET", "/v1/state"),
        ("POST", "/v1/state/search"),
        ("POST", "/v1/state/tx"),
        ("GET", "/v1/state/conflicts"),
        ("GET", "/v1/state/{scope_kind}/{scope_id}/{key}"),
        ("PUT", "/v1/state/{scope_kind}/{scope_id}/{key}"),
        ("DELETE", "/v1/state/{scope_kind}/{scope_id}/{key}"),
        ("POST", "/v1/leases/acquire"),
        ("POST", "/v1/leases/renew"),
        ("POST", "/v1/leases/release"),
        ("GET", "/v1/leases"),
        ("POST", "/v1/messages/send"),
        ("POST", "/v1/topics/subscribe"),
        ("POST", "/v1/topics/unsubscribe"),
        ("POST", "/v1/topics/publish"),
        ("POST", "/v1/mailboxes/{mailbox_id}/receive"),
        ("POST", "/v1/messages/{message_id}/ack"),
        ("POST", "/v1/messages/{message_id}/nack"),
        ("GET", "/v1/dlq"),
        ("POST", "/v1/workflows/{workflow_id}/supervision"),
        ("POST", "/v1/models"),
        ("GET", "/v1/models"),
        ("POST", "/v1/models/{model_id}/health"),
        ("POST", "/v1/models/route"),
        ("POST", "/v1/providers"),
        ("GET", "/v1/providers"),
        ("GET", "/v1/providers/{provider_id}"),
        ("POST", "/v1/plans"),
        ("GET", "/v1/plans"),
        ("GET", "/v1/plans/{plan_id}"),
        ("POST", "/v1/plans/{plan_id}/approve"),
        ("POST", "/v1/plans/{plan_id}/replan"),
        ("POST", "/v1/goals"),
        ("GET", "/v1/goals"),
        ("GET", "/v1/goals/{goal_id}"),
        ("POST", "/v1/context/build"),
        ("POST", "/v1/context/compact"),
        ("GET", "/v1/workflows/{workflow_id}/context-bundles"),
        ("POST", "/v1/verifications/run"),
        ("GET", "/v1/verifications/{verification_id}"),
        ("GET", "/v1/workflows/{workflow_id}/verifications"),
        ("POST", "/v1/tenants"),
        ("GET", "/v1/tenants"),
        ("PATCH", "/v1/tenants/{tenant_id}"),
        ("POST", "/v1/tenants/{tenant_id}/credits/topup"),
        ("POST", "/v1/tenants/{tenant_id}/credits/meter-storage"),
        ("PUT", "/v1/tenant/provider-keys/{provider}"),
        ("GET", "/v1/tenant/provider-keys"),
        ("DELETE", "/v1/tenant/provider-keys/{provider}"),
        ("GET", "/v1/tenants/{tenant_id}/provider-keys"),
        ("POST", "/v1/tenants/{tenant_id}/provider-keys"),
        ("PATCH", "/v1/tenants/{tenant_id}/provider-keys/{key_id}"),
        ("DELETE", "/v1/tenants/{tenant_id}/provider-keys/{key_id}"),
        ("PUT", "/v1/tenants/{tenant_id}/provider-keys/order"),
        (
            "POST",
            "/v1/tenants/{tenant_id}/provider-keys/{key_id}/verify",
        ),
        ("PATCH", "/v1/tenants/{tenant_id}/api-keys/{key_id}"),
        ("POST", "/v1/tenants/{tenant_id}/api-keys/{key_id}/reveal"),
        ("POST", "/v1/tenants/{tenant_id}/api-keys/{key_id}/rotate"),
        ("GET", "/v1/tenants/{tenant_id}/projects"),
        ("POST", "/v1/tenants/{tenant_id}/projects"),
        ("PATCH", "/v1/tenants/{tenant_id}/projects/{project_id}"),
        ("DELETE", "/v1/tenants/{tenant_id}/projects/{project_id}"),
        (
            "GET",
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory",
        ),
        (
            "POST",
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory",
        ),
        (
            "DELETE",
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory",
        ),
        (
            "DELETE",
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory/{key}",
        ),
        ("GET", "/v1/tenants/{tenant_id}/projects/{project_id}/logs"),
        ("GET", "/v1/tenants/{tenant_id}/dashboard"),
        ("GET", "/v1/tenant/credits"),
        ("GET", "/v1/tenant/guardrails"),
        ("PUT", "/v1/tenant/guardrails"),
        ("GET", "/v1/tenant/profile"),
        ("PUT", "/v1/tenant/profile"),
        ("GET", "/v1/tenant/invoices"),
        ("GET", "/v1/tenant/invoices/{invoice_id}"),
        ("GET", "/v1/tenant/privacy/export"),
        ("POST", "/v1/tenant/privacy/withdraw-consent"),
        ("POST", "/v1/tenant/privacy/delete-workspace"),
        ("GET", "/v1/tenant/activation"),
        ("GET", "/v1/tenant/team"),
        ("POST", "/v1/tenant/team/invites"),
        ("POST", "/v1/tenant/team/invites/{invite_id}/revoke"),
        ("DELETE", "/v1/tenant/team/members/{member_id}"),
        ("GET", "/v1/public/site-config"),
        ("GET", "/v1/public/status"),
        ("GET", "/v1/public/cms"),
        ("GET", "/v1/public/media/{media_id}"),
        ("GET", "/v1/public/status-incidents"),
        ("GET", "/v1/public/changelog"),
        ("GET", "/v1/public/credit-packs"),
        ("POST", "/v1/public/enterprise-leads"),
        ("POST", "/v1/public/support-tickets"),
        ("POST", "/v1/public/client-errors"),
        ("GET", "/v1/tenant/coupons/validate"),
        ("POST", "/v1/tenant/coupons/redeem"),
        ("POST", "/v1/tenant/support-tickets"),
        ("GET", "/v1/tenant/support-tickets"),
        ("GET", "/v1/tenant/notices"),
        ("POST", "/v1/tenant/notices/{notice_id}/dismiss"),
        ("GET", "/v1/tenant/feature-flags"),
        ("POST", "/v1/mcp"),
        ("GET", "/v1/admin/overview"),
        ("GET", "/v1/admin/tenants"),
        ("POST", "/v1/admin/tenants"),
        ("GET", "/v1/admin/tenants/{tenant_id}"),
        ("POST", "/v1/admin/tenants/{tenant_id}/status"),
        ("PUT", "/v1/admin/tenants/{tenant_id}/quotas"),
        ("PUT", "/v1/admin/tenants/{tenant_id}/guardrails"),
        (
            "POST",
            "/v1/admin/tenants/{tenant_id}/api-keys/{key_id}/revoke",
        ),
        ("POST", "/v1/admin/tenants/{tenant_id}/credits/adjust"),
        ("GET", "/v1/admin/members"),
        ("PATCH", "/v1/admin/tenants/{tenant_id}/members/{member_id}"),
        (
            "DELETE",
            "/v1/admin/tenants/{tenant_id}/members/{member_id}",
        ),
        (
            "DELETE",
            "/v1/admin/tenants/{tenant_id}/invites/{invite_id}",
        ),
        ("GET", "/v1/admin/signer/keys"),
        ("POST", "/v1/admin/signer/keys/rotate"),
        ("POST", "/v1/admin/signer/keys/{kid}/revoke"),
        ("GET", "/v1/admin/audit-log"),
        ("GET", "/v1/admin/audit-log/verify"),
        ("GET", "/v1/admin/platform-settings"),
        ("PUT", "/v1/admin/platform-settings"),
        ("GET", "/v1/admin/kill-switches"),
        ("PUT", "/v1/admin/kill-switches"),
        ("GET", "/v1/admin/fleet/tasks"),
        ("POST", "/v1/admin/tenants/{tenant_id}/kill-all"),
        ("POST", "/v1/admin/tenants/{tenant_id}/break-glass"),
        ("GET", "/v1/admin/worker-cards"),
        ("POST", "/v1/admin/worker-cards/{card_id}/quarantine"),
        ("POST", "/v1/admin/tasks/{task_id}/steer"),
        ("POST", "/v1/admin/tasks/{task_id}/cancel"),
        ("GET", "/v1/admin/providers"),
        ("PUT", "/v1/admin/providers/{provider_id}/circuit"),
        ("GET", "/v1/admin/pricing"),
        ("PUT", "/v1/admin/pricing"),
        ("GET", "/v1/admin/security/shield"),
        ("GET", "/v1/admin/system/vitals"),
        ("GET", "/v1/admin/support-tickets"),
        ("PATCH", "/v1/admin/support-tickets/{ticket_id}"),
        ("GET", "/v1/admin/errors"),
        ("GET", "/v1/admin/errors/{fingerprint}"),
        ("PATCH", "/v1/admin/errors/{fingerprint}"),
        ("GET", "/v1/admin/rate-limits/events"),
        ("POST", "/v1/admin/rate-limits/reset"),
        ("GET", "/v1/admin/tenants/{tenant_id}/rate-limit-override"),
        ("PUT", "/v1/admin/tenants/{tenant_id}/rate-limit-override"),
        ("GET", "/v1/admin/ip-rules"),
        ("POST", "/v1/admin/ip-rules"),
        ("DELETE", "/v1/admin/ip-rules/{rule_id}"),
        ("GET", "/v1/admin/anomalies"),
        ("GET", "/v1/admin/tenants/{tenant_id}/diagnostic-bundle"),
        ("GET", "/v1/admin/tenants/{tenant_id}/feature-flags"),
        (
            "PUT",
            "/v1/admin/tenants/{tenant_id}/feature-flags/{flag_key}",
        ),
        ("GET", "/v1/admin/notices"),
        ("POST", "/v1/admin/notices"),
        ("PATCH", "/v1/admin/notices/{notice_id}"),
        ("POST", "/v1/admin/fleet/tasks/bulk-cancel"),
        ("GET", "/v1/admin/coupons"),
        ("POST", "/v1/admin/coupons"),
        ("PATCH", "/v1/admin/coupons/{coupon_id}"),
        ("DELETE", "/v1/admin/coupons/{coupon_id}"),
        ("GET", "/v1/admin/coupons/{coupon_id}/redemptions"),
        ("GET", "/v1/admin/cms/revisions"),
        ("PUT", "/v1/admin/cms/draft"),
        ("POST", "/v1/admin/cms/publish"),
        ("POST", "/v1/admin/cms/revisions/{revision_id}/rollback"),
        ("GET", "/v1/admin/cms/media"),
        ("POST", "/v1/admin/cms/media/upload"),
        ("DELETE", "/v1/admin/cms/media/{media_id}"),
        ("GET", "/v1/admin/status-incidents"),
        ("POST", "/v1/admin/status-incidents"),
        ("PATCH", "/v1/admin/status-incidents/{incident_id}"),
        ("DELETE", "/v1/admin/status-incidents/{incident_id}"),
        ("GET", "/v1/admin/changelog"),
        ("POST", "/v1/admin/changelog"),
        ("PATCH", "/v1/admin/changelog/{entry_id}"),
        ("DELETE", "/v1/admin/changelog/{entry_id}"),
        ("GET", "/v1/admin/credit-packs"),
        ("POST", "/v1/admin/credit-packs"),
        ("PATCH", "/v1/admin/credit-packs/{pack_id}"),
        ("DELETE", "/v1/admin/credit-packs/{pack_id}"),
        ("GET", "/v1/admin/exports/{dataset}"),
        ("POST", "/v1/admin/webhooks/deliveries"),
        ("GET", "/v1/admin/webhooks/deliveries"),
        ("POST", "/v1/admin/webhooks/deliveries/{delivery_id}/replay"),
        ("POST", "/v1/admin/billing/orders"),
        ("GET", "/v1/admin/billing/orders/{order_id}"),
        ("PATCH", "/v1/admin/billing/orders/{order_id}"),
        ("POST", "/v1/admin/billing/invoices/issue"),
        ("GET", "/v1/admin/billing/invoices"),
        ("POST", "/v1/admin/alerts/low-balance/claim"),
        ("POST", "/v1/admin/team/invites/accept"),
        ("GET", "/v1/admin/team/memberships"),
        ("GET", "/v1/admin/enterprise/leads"),
        ("PATCH", "/v1/admin/enterprise/leads/{lead_id}"),
        ("GET", "/v1/admin/enterprise/licenses"),
        ("POST", "/v1/admin/enterprise/licenses"),
        ("PATCH", "/v1/admin/enterprise/licenses/{registry_id}"),
        ("POST", "/v1/admin/enterprise/licenses/command-preview"),
        ("POST", "/v1/auth/keys"),
        ("GET", "/v1/auth/keys"),
        ("DELETE", "/v1/auth/keys/{key_id}"),
        ("GET", "/v1/audit/export"),
        ("GET", "/v1/dashboard/summary"),
        ("GET", "/v1/workflows"),
        ("GET", "/v1/analytics/timeseries"),
        ("POST", "/v1/demo/simulate"),
        ("GET", "/v1/approvals/pending"),
        ("GET", "/v1/events/stream"),
        ("POST", "/v1/workspaces"),
        ("GET", "/v1/workspaces"),
        ("GET", "/v1/workspaces/{workspace_id}/files"),
        ("GET", "/v1/workspaces/{workspace_id}/leases"),
        ("POST", "/v1/workspaces/{workspace_id}/read"),
        ("POST", "/v1/workspaces/{workspace_id}/commit"),
        ("POST", "/v1/tasks/{task_id}/quarantine"),
        ("POST", "/v1/tasks/{task_id}/quarantine/clear"),
        ("POST", "/v1/tasks/{task_id}/receipts"),
        ("GET", "/v1/receipts"),
        ("GET", "/v1/receipts/{receipt_id}"),
        ("POST", "/v1/receipts/{receipt_id}/verify"),
        ("GET", "/v1/keys/receipts"),
        ("POST", "/v1/keys/receipts/rotate"),
        ("POST", "/v1/keys/receipts/{kid}/revoke"),
        ("GET", "/v1/evidence/action-outcomes"),
        ("POST", "/v1/workspaces/{workspace_id}/recover/preview"),
        ("POST", "/v1/workspaces/{workspace_id}/recover/revert"),
        ("POST", "/v1/tasks/{task_id}/replay/honest"),
        ("POST", "/v1/tools/{tool_id}/compensator"),
        ("GET", "/v1/recovery/executions"),
        ("POST", "/v1/worker-cards"),
        ("POST", "/v1/worker-cards/validate"),
        ("GET", "/v1/worker-cards"),
        ("GET", "/v1/worker-cards/{card_id}"),
        ("POST", "/v1/worker-cards/{card_id}/revoke"),
        ("GET", "/v1/worker-cards/{card_id}/a2a-card"),
        ("POST", "/v1/tasks/{task_id}/verifier-attestations"),
        ("GET", "/v1/tasks/{task_id}/verifier-attestations"),
        ("POST", "/v1/gatekeeper/evaluate"),
        ("GET", "/v1/gatekeeper/tokens"),
        ("GET", "/v1/worker-cards/{card_id}/autonomy"),
        ("POST", "/v1/worker-cards/{card_id}/promotions"),
        ("GET", "/v1/autonomy/promotions"),
        ("POST", "/v1/autonomy/promotions/{request_id}/decide"),
        ("POST", "/v1/worker-cards/{card_id}/evaluate-drift"),
        ("GET", "/v1/worker-cards/{card_id}/audit-log"),
        ("POST", "/v1/schedules"),
        ("GET", "/v1/schedules"),
        ("POST", "/v1/schedules/{schedule_id}/trigger"),
    ]
}

/// Builds the Stage 1 `/v1` Axum [`Router`] with request-ID, tracing, timeout, body limit,
/// CORS, optional `--ui-dir` static SPA fallback, and tenant/RBAC authentication.
pub fn build_router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/metrics", get(handlers::prometheus_metrics))
        .route("/v1/health", get(handlers::health))
        .route("/v1/health/live", get(handlers::health_live))
        .route("/v1/health/ready", get(handlers::health_ready))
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
        .route("/v1/tasks/{task_id}/steer", post(handlers::steer_task))
        .route(
            "/v1/tasks/{task_id}/steer/{directive_id}",
            delete(handlers::clear_task_steering),
        )
        .route(
            "/v1/tasks/{task_id}/steering",
            get(handlers::list_task_steering),
        )
        .route(
            "/v1/tasks/{task_id}/worker-complete",
            post(handlers::worker_complete),
        )
        .route(
            "/v1/tasks/{task_id}/worker-fail",
            post(handlers::worker_fail),
        )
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
        .route("/v1/responses", post(handlers::llm_responses))
        .route("/v1/messages", post(handlers::llm_anthropic_messages))
        .route("/v1/llm/messages", post(handlers::llm_anthropic_messages))
        .route("/v1/embeddings", post(handlers::llm_embeddings))
        .route("/v1/gateway/runs", get(handlers::list_gateway_runs_handler))
        .route(
            "/v1/gateway/runs/{run_id}",
            get(handlers::get_gateway_run_handler),
        )
        .route(
            "/v1/tools",
            post(handlers::register_tool).get(handlers::list_tools),
        )
        .route(
            "/v1/tools/{tool_id}/approve-pin",
            post(handlers::approve_tool_pin),
        )
        .route(
            "/v1/tasks/{task_id}/provenance/declassify",
            post(handlers::declassify_provenance),
        )
        .route("/v1/tools/invoke", post(handlers::invoke_tool))
        .route("/v1/tools/search", post(handlers::search_tools))
        .route("/v1/tools/batch", post(handlers::invoke_tool_batch))
        .route(
            "/v1/quarantine/extract",
            post(handlers::quarantined_extract),
        )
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
        .route("/v1/state/search", post(handlers::search_shared_state))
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
        .route(
            "/v1/goals",
            post(handlers::run_goal_handler).get(handlers::list_goals_handler),
        )
        .route("/v1/goals/{goal_id}", get(handlers::get_goal_handler))
        .route("/v1/plans/{plan_id}/approve", post(handlers::approve_plan))
        .route(
            "/v1/plans/{plan_id}/replan",
            post(handlers::replan_workflow),
        )
        .route("/v1/context/build", post(handlers::build_context))
        .route("/v1/context/compact", post(handlers::compact_context))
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
            "/v1/tenants/{tenant_id}/credits/topup",
            post(handlers::topup_tenant_credits),
        )
        .route(
            "/v1/tenants/{tenant_id}/credits/meter-storage",
            post(handlers::meter_tenant_storage),
        )
        .route(
            "/v1/tenant/provider-keys",
            get(handlers::list_tenant_provider_keys),
        )
        .route(
            "/v1/tenant/provider-keys/{provider}",
            axum::routing::put(handlers::upsert_tenant_provider_key)
                .delete(handlers::delete_tenant_provider_key),
        )
        .route(
            "/v1/tenants/{tenant_id}/provider-keys",
            get(handlers::list_tenant_provider_keys_by_tenant)
                .post(handlers::create_tenant_provider_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/provider-keys/order",
            axum::routing::put(handlers::reorder_tenant_provider_keys_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/provider-keys/{key_id}",
            axum::routing::patch(handlers::update_tenant_provider_key_handler)
                .delete(handlers::delete_tenant_provider_key_by_id_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/provider-keys/{key_id}/verify",
            post(handlers::verify_tenant_provider_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/api-keys/{key_id}",
            axum::routing::patch(handlers::rename_tenant_api_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/api-keys/{key_id}/reveal",
            post(handlers::reveal_tenant_api_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/api-keys/{key_id}/rotate",
            post(handlers::rotate_tenant_api_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/projects",
            get(handlers::list_tenant_projects_handler)
                .post(handlers::create_tenant_project_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/projects/{project_id}",
            axum::routing::patch(handlers::update_tenant_project_handler)
                .delete(handlers::delete_tenant_project_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory",
            get(handlers::list_tenant_project_memory_handler)
                .post(handlers::upsert_tenant_project_memory_handler)
                .delete(handlers::clear_tenant_project_memory_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/projects/{project_id}/memory/{key}",
            axum::routing::delete(handlers::delete_tenant_project_memory_key_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/projects/{project_id}/logs",
            get(handlers::list_project_logs_handler),
        )
        .route(
            "/v1/tenants/{tenant_id}/dashboard",
            get(handlers::get_tenant_dashboard_handler),
        )
        .route("/v1/tenant/credits", get(handlers::get_tenant_credits))
        .route(
            "/v1/tenant/guardrails",
            get(handlers::get_tenant_guardrails).put(handlers::update_tenant_guardrails),
        )
        .route(
            "/v1/tenant/profile",
            get(handlers::get_tenant_profile).put(handlers::upsert_tenant_profile),
        )
        .route("/v1/tenant/invoices", get(handlers::list_tenant_invoices))
        .route(
            "/v1/tenant/invoices/{invoice_id}",
            get(handlers::get_tenant_invoice),
        )
        .route(
            "/v1/tenant/privacy/export",
            get(handlers::export_tenant_privacy_data),
        )
        .route(
            "/v1/tenant/privacy/withdraw-consent",
            post(handlers::withdraw_tenant_consent),
        )
        .route(
            "/v1/tenant/privacy/delete-workspace",
            post(handlers::delete_tenant_workspace),
        )
        .route(
            "/v1/tenant/activation",
            get(handlers::get_tenant_activation),
        )
        .route("/v1/tenant/team", get(handlers::list_tenant_team))
        .route(
            "/v1/tenant/team/invites",
            post(handlers::create_tenant_invite),
        )
        .route(
            "/v1/tenant/team/invites/{invite_id}/revoke",
            post(handlers::revoke_tenant_invite),
        )
        .route(
            "/v1/tenant/team/members/{member_id}",
            delete(handlers::remove_tenant_member),
        )
        .route("/v1/public/site-config", get(handlers::public_site_config))
        .route("/v1/public/status", get(handlers::public_status))
        .route("/v1/public/cms", get(handlers::public_get_cms))
        .route(
            "/v1/public/media/{media_id}",
            get(handlers::public_get_media),
        )
        .route(
            "/v1/public/status-incidents",
            get(handlers::public_list_status_incidents),
        )
        .route("/v1/public/changelog", get(handlers::public_list_changelog))
        .route(
            "/v1/public/credit-packs",
            get(handlers::public_list_credit_packs),
        )
        .route(
            "/v1/tenant/coupons/validate",
            get(handlers::tenant_validate_coupon),
        )
        .route(
            "/v1/tenant/coupons/redeem",
            post(handlers::tenant_redeem_coupon),
        )
        .route(
            "/v1/public/enterprise-leads",
            post(handlers::public_submit_enterprise_lead),
        )
        .route(
            "/v1/public/support-tickets",
            post(handlers::create_public_support_ticket),
        )
        .route(
            "/v1/public/client-errors",
            post(handlers::ingest_public_client_error),
        )
        .route(
            "/v1/tenant/support-tickets",
            post(handlers::create_tenant_support_ticket).get(handlers::list_tenant_support_tickets),
        )
        .route(
            "/v1/tenant/notices",
            get(handlers::list_tenant_effective_notices),
        )
        .route(
            "/v1/tenant/notices/{notice_id}/dismiss",
            post(handlers::dismiss_tenant_notice_handler),
        )
        .route(
            "/v1/tenant/feature-flags",
            get(handlers::list_self_tenant_feature_flags),
        )
        .route("/v1/mcp", post(handlers::mcp_rpc))
        .route("/v1/admin/overview", get(handlers::admin_overview))
        .route(
            "/v1/admin/tenants",
            get(handlers::admin_list_tenants).post(handlers::admin_create_tenant),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}",
            get(handlers::admin_get_tenant),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/status",
            post(handlers::admin_update_tenant_status),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/quotas",
            axum::routing::put(handlers::admin_update_tenant_quotas),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/guardrails",
            axum::routing::put(handlers::admin_update_tenant_guardrails),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/api-keys/{key_id}/revoke",
            post(handlers::admin_revoke_tenant_api_key),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/credits/adjust",
            post(handlers::admin_adjust_tenant_credits),
        )
        .route("/v1/admin/members", get(handlers::admin_list_members))
        .route(
            "/v1/admin/tenants/{tenant_id}/members/{member_id}",
            patch(handlers::admin_update_tenant_member_role)
                .delete(handlers::admin_delete_tenant_member),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/invites/{invite_id}",
            delete(handlers::admin_delete_tenant_invite),
        )
        .route(
            "/v1/admin/signer/keys",
            get(handlers::admin_list_signer_keys),
        )
        .route(
            "/v1/admin/signer/keys/rotate",
            post(handlers::admin_rotate_signer_key),
        )
        .route(
            "/v1/admin/signer/keys/{kid}/revoke",
            post(handlers::admin_revoke_signer_key),
        )
        .route("/v1/admin/audit-log", get(handlers::admin_list_audit_log))
        .route(
            "/v1/admin/audit-log/verify",
            get(handlers::admin_verify_audit_log),
        )
        .route(
            "/v1/admin/platform-settings",
            get(handlers::admin_get_platform_settings)
                .put(handlers::admin_update_platform_settings),
        )
        .route(
            "/v1/admin/kill-switches",
            get(handlers::admin_get_kill_switches).put(handlers::admin_update_kill_switches),
        )
        .route(
            "/v1/admin/fleet/tasks",
            get(handlers::admin_list_fleet_tasks),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/kill-all",
            post(handlers::admin_tenant_kill_all),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/break-glass",
            post(handlers::admin_break_glass),
        )
        .route(
            "/v1/admin/worker-cards",
            get(handlers::admin_list_worker_cards),
        )
        .route(
            "/v1/admin/worker-cards/{card_id}/quarantine",
            post(handlers::admin_quarantine_worker_card),
        )
        .route(
            "/v1/admin/tasks/{task_id}/steer",
            post(handlers::admin_steer_task),
        )
        .route(
            "/v1/admin/tasks/{task_id}/cancel",
            post(handlers::admin_cancel_task),
        )
        .route("/v1/admin/providers", get(handlers::admin_list_providers))
        .route(
            "/v1/admin/providers/{provider_id}/circuit",
            axum::routing::put(handlers::admin_set_provider_circuit),
        )
        .route(
            "/v1/admin/pricing",
            get(handlers::admin_get_pricing).put(handlers::admin_update_pricing),
        )
        .route(
            "/v1/admin/security/shield",
            get(handlers::admin_security_shield),
        )
        .route(
            "/v1/admin/system/vitals",
            get(handlers::admin_system_vitals),
        )
        .route(
            "/v1/admin/support-tickets",
            get(handlers::admin_list_support_tickets),
        )
        .route(
            "/v1/admin/support-tickets/{ticket_id}",
            patch(handlers::admin_update_support_ticket),
        )
        .route("/v1/admin/errors", get(handlers::admin_list_errors))
        .route(
            "/v1/admin/errors/{fingerprint}",
            get(handlers::admin_get_error_detail).patch(handlers::admin_update_error_group),
        )
        .route(
            "/v1/admin/rate-limits/events",
            get(handlers::admin_list_rate_limit_events),
        )
        .route(
            "/v1/admin/rate-limits/reset",
            post(handlers::admin_reset_rate_limits),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/rate-limit-override",
            get(handlers::admin_get_tenant_rate_limit_override)
                .put(handlers::admin_upsert_tenant_rate_limit_override),
        )
        .route(
            "/v1/admin/ip-rules",
            get(handlers::admin_list_ip_rules).post(handlers::admin_create_ip_rule),
        )
        .route(
            "/v1/admin/ip-rules/{rule_id}",
            delete(handlers::admin_delete_ip_rule),
        )
        .route("/v1/admin/anomalies", get(handlers::admin_get_anomalies))
        .route(
            "/v1/admin/tenants/{tenant_id}/diagnostic-bundle",
            get(handlers::admin_get_diagnostic_bundle),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/feature-flags",
            get(handlers::admin_list_tenant_feature_flags),
        )
        .route(
            "/v1/admin/tenants/{tenant_id}/feature-flags/{flag_key}",
            axum::routing::put(handlers::admin_upsert_tenant_feature_flag),
        )
        .route(
            "/v1/admin/notices",
            get(handlers::admin_list_notices).post(handlers::admin_create_notice),
        )
        .route(
            "/v1/admin/notices/{notice_id}",
            patch(handlers::admin_update_notice),
        )
        .route(
            "/v1/admin/fleet/tasks/bulk-cancel",
            post(handlers::admin_bulk_cancel_tasks),
        )
        .route(
            "/v1/admin/coupons",
            get(handlers::admin_list_coupons).post(handlers::admin_create_coupon),
        )
        .route(
            "/v1/admin/coupons/{coupon_id}",
            patch(handlers::admin_update_coupon).delete(handlers::admin_delete_coupon),
        )
        .route(
            "/v1/admin/coupons/{coupon_id}/redemptions",
            get(handlers::admin_list_coupon_redemptions),
        )
        .route(
            "/v1/admin/cms/revisions",
            get(handlers::admin_list_cms_revisions),
        )
        .route(
            "/v1/admin/cms/draft",
            axum::routing::put(handlers::admin_save_cms_draft),
        )
        .route("/v1/admin/cms/publish", post(handlers::admin_publish_cms))
        .route(
            "/v1/admin/cms/revisions/{revision_id}/rollback",
            post(handlers::admin_rollback_cms),
        )
        .route("/v1/admin/cms/media", get(handlers::admin_list_media))
        .route(
            "/v1/admin/cms/media/upload",
            post(handlers::admin_upload_media),
        )
        .route(
            "/v1/admin/cms/media/{media_id}",
            delete(handlers::admin_delete_media),
        )
        .route(
            "/v1/admin/status-incidents",
            get(handlers::admin_list_status_incidents).post(handlers::admin_create_status_incident),
        )
        .route(
            "/v1/admin/status-incidents/{incident_id}",
            patch(handlers::admin_update_status_incident)
                .delete(handlers::admin_delete_status_incident),
        )
        .route(
            "/v1/admin/changelog",
            get(handlers::admin_list_changelog).post(handlers::admin_create_changelog),
        )
        .route(
            "/v1/admin/changelog/{entry_id}",
            patch(handlers::admin_update_changelog).delete(handlers::admin_delete_changelog),
        )
        .route(
            "/v1/admin/credit-packs",
            get(handlers::admin_list_credit_packs).post(handlers::admin_create_credit_pack),
        )
        .route(
            "/v1/admin/credit-packs/{pack_id}",
            patch(handlers::admin_update_credit_pack).delete(handlers::admin_delete_credit_pack),
        )
        .route(
            "/v1/admin/exports/{dataset}",
            get(handlers::admin_export_csv),
        )
        .route(
            "/v1/admin/webhooks/deliveries",
            post(handlers::admin_record_webhook_delivery)
                .get(handlers::admin_list_webhook_deliveries),
        )
        .route(
            "/v1/admin/webhooks/deliveries/{delivery_id}/replay",
            post(handlers::admin_replay_webhook_delivery),
        )
        .route(
            "/v1/admin/billing/orders",
            post(handlers::admin_create_billing_order),
        )
        .route(
            "/v1/admin/billing/orders/{order_id}",
            get(handlers::admin_get_billing_order).patch(handlers::admin_update_billing_order),
        )
        .route(
            "/v1/admin/billing/invoices/issue",
            post(handlers::admin_issue_billing_invoice),
        )
        .route(
            "/v1/admin/billing/invoices",
            get(handlers::admin_list_billing_invoices),
        )
        .route(
            "/v1/admin/alerts/low-balance/claim",
            post(handlers::admin_claim_low_balance_alerts),
        )
        .route(
            "/v1/admin/team/invites/accept",
            post(handlers::admin_accept_tenant_invite),
        )
        .route(
            "/v1/admin/team/memberships",
            get(handlers::admin_list_user_memberships),
        )
        .route(
            "/v1/admin/enterprise/leads",
            get(handlers::admin_list_enterprise_leads),
        )
        .route(
            "/v1/admin/enterprise/leads/{lead_id}",
            patch(handlers::admin_update_enterprise_lead),
        )
        .route(
            "/v1/admin/enterprise/licenses",
            get(handlers::admin_list_enterprise_licenses)
                .post(handlers::admin_create_enterprise_license),
        )
        .route(
            "/v1/admin/enterprise/licenses/{registry_id}",
            patch(handlers::admin_update_enterprise_license),
        )
        .route(
            "/v1/admin/enterprise/licenses/command-preview",
            post(handlers::admin_preview_license_commands),
        )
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
        .route(
            "/v1/workspaces",
            post(handlers::register_workspace).get(handlers::list_workspaces),
        )
        .route(
            "/v1/workspaces/{workspace_id}/files",
            get(handlers::list_workspace_files),
        )
        .route(
            "/v1/workspaces/{workspace_id}/leases",
            get(handlers::list_workspace_leases),
        )
        .route(
            "/v1/workspaces/{workspace_id}/read",
            post(handlers::read_workspace_file),
        )
        .route(
            "/v1/workspaces/{workspace_id}/commit",
            post(handlers::commit_workspace_patch),
        )
        .route(
            "/v1/tasks/{task_id}/quarantine",
            post(handlers::quarantine_task),
        )
        .route(
            "/v1/tasks/{task_id}/quarantine/clear",
            post(handlers::clear_task_quarantine),
        )
        .route(
            "/v1/tasks/{task_id}/receipts",
            post(handlers::mint_task_receipt),
        )
        .route("/v1/receipts", get(handlers::list_receipts))
        .route("/v1/receipts/{receipt_id}", get(handlers::get_receipt))
        .route(
            "/v1/receipts/{receipt_id}/verify",
            post(handlers::verify_receipt),
        )
        .route("/v1/keys/receipts", get(handlers::list_receipt_keys))
        .route(
            "/v1/keys/receipts/rotate",
            post(handlers::rotate_receipt_key),
        )
        .route(
            "/v1/keys/receipts/{kid}/revoke",
            post(handlers::revoke_receipt_key),
        )
        .route(
            "/v1/evidence/action-outcomes",
            get(handlers::list_action_outcome_evidence),
        )
        .route(
            "/v1/workspaces/{workspace_id}/recover/preview",
            post(handlers::preview_workspace_recovery),
        )
        .route(
            "/v1/workspaces/{workspace_id}/recover/revert",
            post(handlers::execute_workspace_recovery),
        )
        .route(
            "/v1/tasks/{task_id}/replay/honest",
            post(handlers::honest_replay_task),
        )
        .route(
            "/v1/tools/{tool_id}/compensator",
            post(handlers::register_saga_compensator),
        )
        .route(
            "/v1/recovery/executions",
            get(handlers::list_recovery_executions),
        )
        .route(
            "/v1/worker-cards",
            get(handlers::list_worker_cards).post(handlers::register_worker_card),
        )
        .route(
            "/v1/worker-cards/validate",
            post(handlers::validate_worker_card_dry_run),
        )
        .route("/v1/worker-cards/{card_id}", get(handlers::get_worker_card))
        .route(
            "/v1/worker-cards/{card_id}/revoke",
            post(handlers::revoke_worker_card),
        )
        .route(
            "/v1/worker-cards/{card_id}/a2a-card",
            get(handlers::export_worker_card_a2a),
        )
        .route(
            "/v1/tasks/{task_id}/verifier-attestations",
            get(handlers::list_verifier_attestations).post(handlers::record_verifier_attestation),
        )
        .route(
            "/v1/gatekeeper/evaluate",
            post(handlers::evaluate_gatekeeper),
        )
        .route(
            "/v1/gatekeeper/tokens",
            get(handlers::list_gatekeeper_tokens),
        )
        .route(
            "/v1/worker-cards/{card_id}/autonomy",
            get(handlers::get_card_autonomy),
        )
        .route(
            "/v1/worker-cards/{card_id}/promotions",
            post(handlers::create_promotion_request),
        )
        .route("/v1/autonomy/promotions", get(handlers::list_promotions))
        .route(
            "/v1/autonomy/promotions/{request_id}/decide",
            post(handlers::decide_promotion),
        )
        .route(
            "/v1/worker-cards/{card_id}/evaluate-drift",
            post(handlers::evaluate_card_drift),
        )
        .route(
            "/v1/worker-cards/{card_id}/audit-log",
            get(handlers::list_card_audit_log),
        )
        .route(
            "/v1/schedules",
            get(handlers::list_card_schedules).post(handlers::create_card_schedule),
        )
        .route(
            "/v1/schedules/{schedule_id}/trigger",
            post(handlers::trigger_card_schedule),
        )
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
                    Method::PUT,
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
                    HeaderName::from_static("x-orbit-project"),
                    HeaderName::from_static("x-orbit-role"),
                    HeaderName::from_static("x-orbit-context-from"),
                    HeaderName::from_static("x-orbit-priority"),
                    HeaderName::from_static("x-orbit-provider-key"),
                    HeaderName::from_static("x-orbit-provider"),
                    HeaderName::from_static("x-orbit-provider-keys"),
                    HeaderName::from_static("idempotency-key"),
                    HeaderName::from_static("anthropic-version"),
                    HeaderName::from_static("anthropic-beta"),
                    HeaderName::from_static("x-request-id"),
                    HeaderName::from_static("traceparent"),
                ])
                .allow_credentials(false);
            router = router.layer(cors);
        }
    }

    let compression = tower_http::compression::CompressionLayer::new()
        .br(true)
        .gzip(true)
        .compress_when(tower_http::compression::predicate::NotForContentType::SSE);
    router = router.layer(compression);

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
    let path = req.uri().path();
    let is_worker_callback = path.starts_with("/v1/tasks/")
        && (path.ends_with("/worker-complete") || path.ends_with("/worker-fail"));
    let is_worker_syscall = is_worker_callback
        || ((matches!(
            path,
            "/v1/chat/completions"
                | "/v1/llm/chat/completions"
                | "/v1/responses"
                | "/v1/messages"
                | "/v1/llm/messages"
                | "/v1/embeddings"
                | "/v1/tools/invoke"
                | "/v1/tools/search"
                | "/v1/tools/batch"
                | "/v1/context/compact"
                | "/v1/quarantine/extract"
        ) || path == "/v1/state"
            || path.starts_with("/v1/state/")
            || (path.starts_with("/v1/workspaces/")
                && (path.ends_with("/read") || path.ends_with("/commit"))))
            && req.headers().contains_key("x-orbit-task-id")
            && req.headers().contains_key("x-orbit-attempt-epoch"));

    let skip_auth = req.uri().path() == "/metrics"
        || req.uri().path() == "/v1/health"
        || req.uri().path() == "/v1/health/live"
        || req.uri().path() == "/v1/health/ready"
        || req.uri().path() == "/v1/openapi.json"
        || req.uri().path() == "/v1/public/site-config"
        || req.uri().path() == "/v1/public/status"
        || req.uri().path() == "/v1/public/cms"
        || req.uri().path().starts_with("/v1/public/media/")
        || req.uri().path() == "/v1/public/status-incidents"
        || req.uri().path() == "/v1/public/changelog"
        || req.uri().path() == "/v1/public/credit-packs"
        || req.uri().path() == "/v1/public/enterprise-leads"
        || req.uri().path() == "/v1/public/support-tickets"
        || req.uri().path() == "/v1/public/client-errors"
        || (state.ui_dir.is_some() && !req.uri().path().starts_with("/v1"));
    let is_rate_exempt = matches!(
        req.uri().path(),
        "/metrics" | "/v1/health" | "/v1/health/live" | "/v1/health/ready"
    ) || req.uri().path().starts_with("/v1/admin/");
    static TRUST_PROXY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let trust_proxy = *TRUST_PROXY.get_or_init(|| {
        std::env::var("ORBIT_TRUST_PROXY_HEADERS")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    });
    let client_ip = if trust_proxy {
        req.headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next_back())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("direct")
            .to_string()
    } else {
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|ci| ci.0.ip().to_string())
            .unwrap_or_else(|| "direct".to_string())
    };
    let now_inst = std::time::Instant::now();
    let now_utc_mw = time::OffsetDateTime::now_utc();
    let skip_policy_refresh = matches!(
        req.uri().path(),
        "/metrics" | "/v1/health/live" | "/v1/openapi.json"
    );
    if !skip_policy_refresh && state.ops.rate_limiter.policy_cache_stale(now_inst) {
        if let (Ok(rules), Ok(overrides)) = tokio::join!(
            state.store.list_ip_access_rules(),
            state
                .store
                .list_active_tenant_rate_limit_overrides(now_utc_mw)
        ) {
            state
                .ops
                .rate_limiter
                .replace_policies(rules, overrides, now_inst);
        }
    }
    let ip_verdict = if is_rate_exempt || req.uri().path().starts_with("/v1/admin/") {
        crate::rate_limit::IpRuleVerdict::None
    } else {
        state.ops.rate_limiter.check_ip_rule(&client_ip, now_utc_mw)
    };
    if ip_verdict == crate::rate_limit::IpRuleVerdict::Block {
        let store = std::sync::Arc::clone(&state.store);
        let permits = std::sync::Arc::clone(&state.ops.telemetry_permits);
        let ip_copy = client_ip.clone();
        let route_copy = orbit_core::normalize_route_pattern(req.uri().path());
        if let Ok(permit) = permits.try_acquire_owned() {
            tokio::spawn(async move {
                let _permit = permit;
                let _ = store
                    .record_rate_limit_event(&orbit_core::RateLimitEventRecord {
                        event_id: format!("rle_{}", Uuid::new_v4().simple()),
                        tenant_id: None,
                        api_key_prefix: None,
                        client_ip: Some(ip_copy),
                        route: Some(route_copy),
                        limit_kind: "ip_blocked".to_string(),
                        observed_value: None,
                        limit_value: None,
                        retry_after_secs: None,
                        http_status: 403,
                        occurred_at: now_utc_mw,
                    })
                    .await;
            });
        }
        return (
            StatusCode::FORBIDDEN,
            Json(ApiErrorResponse::new(
                "IP_BLOCKED",
                "client IP is blocked by platform access rule",
                false,
                Some(request_id),
            )),
        )
            .into_response();
    }
    let ip_allowlisted = ip_verdict == crate::rate_limit::IpRuleVerdict::Allow;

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

        let auth_res = if auth_res.is_err() && is_worker_syscall {
            let path_str = req.uri().path();
            let path_tid = path_str
                .strip_prefix("/v1/tasks/")
                .and_then(|rest| rest.split('/').next())
                .and_then(|s| Uuid::parse_str(s).ok());
            let parsed_tid = req
                .headers()
                .get("x-orbit-task-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .or(if is_worker_callback { path_tid } else { None });
            let parsed_epoch = req
                .headers()
                .get("x-orbit-attempt-epoch")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(orbit_core::AttemptEpoch::new);
            let presented_token = crate::auth::extract_token(req.headers());

            if let (Some(worker_secret), Some(presented), Some(tid_uuid)) = (
                state.auth_config.worker_secret.as_deref(),
                presented_token,
                parsed_tid,
            ) {
                let tid = orbit_core::TaskId::from_uuid(tid_uuid);
                match state.store.get_task(tid).await {
                    Ok(Some(task)) if task.record.state == orbit_core::TaskState::Running => {
                        let epoch_to_check = parsed_epoch.unwrap_or(task.record.attempt_epoch);
                        let tenant_id = state
                            .store
                            .get_task_tenant(tid)
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                        if orbit_core::verify_worker_task_token(
                            worker_secret,
                            tenant_id.as_str(),
                            tid,
                            epoch_to_check,
                            presented,
                        ) {
                            match state.store.get_tenant(&tenant_id).await {
                                Ok(Some(tenant)) => {
                                    match orbit_core::verify_tenant_active(&tenant) {
                                        Ok(()) => Ok(orbit_core::AuthPrincipal {
                                            subject: format!("worker:task:{tid_uuid}"),
                                            tenant_id,
                                            project_id: None,
                                            roles: vec![orbit_core::Role::Worker],
                                            auth_method: orbit_core::AuthMethod::ApiKey,
                                        }),
                                        Err(e) => Err(e),
                                    }
                                }
                                _ => auth_res,
                            }
                        } else {
                            auth_res
                        }
                    }
                    _ => auth_res,
                }
            } else {
                auth_res
            }
        } else {
            auth_res
        };

        match auth_res {
            Ok(principal) => {
                if !is_rate_exempt && !ip_allowlisted {
                    let rate_key = if principal.auth_method == orbit_core::AuthMethod::Local {
                        client_ip.as_str()
                    } else {
                        principal.tenant_id.as_str()
                    };
                    let tenant_opt = if principal.auth_method == orbit_core::AuthMethod::Local {
                        None
                    } else {
                        Some(principal.tenant_id.as_str())
                    };
                    if let Err((retry_after, observed, limit_val)) = state
                        .ops
                        .rate_limiter
                        .check_request_with_override(rate_key, tenant_opt, now_inst, now_utc_mw)
                    {
                        let store = std::sync::Arc::clone(&state.store);
                        let permits = std::sync::Arc::clone(&state.ops.telemetry_permits);
                        let tid_copy = tenant_opt.map(ToString::to_string);
                        let ip_copy = client_ip.clone();
                        let route_copy = orbit_core::normalize_route_pattern(req.uri().path());
                        if let Ok(permit) = permits.try_acquire_owned() {
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = store
                                    .record_rate_limit_event(&orbit_core::RateLimitEventRecord {
                                        event_id: format!("rle_{}", Uuid::new_v4().simple()),
                                        tenant_id: tid_copy,
                                        api_key_prefix: None,
                                        client_ip: Some(ip_copy),
                                        route: Some(route_copy),
                                        limit_kind: "api_rpm".to_string(),
                                        observed_value: Some(observed),
                                        limit_value: Some(limit_val),
                                        retry_after_secs: Some(retry_after as i64),
                                        http_status: 429,
                                        occurred_at: now_utc_mw,
                                    })
                                    .await;
                            });
                        }
                        let mut resp = (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(ApiErrorResponse::new(
                                "RATE_LIMITED",
                                "control-plane API rate limit exceeded",
                                true,
                                Some(request_id),
                            )),
                        )
                            .into_response();
                        if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
                            resp.headers_mut().insert("retry-after", val);
                        }
                        return resp;
                    }
                }
                req.extensions_mut().insert(principal);
            }
            Err(core_err) => {
                let status = match &core_err {
                    orbit_core::CoreError::Unauthenticated { .. }
                    | orbit_core::CoreError::ApiKeyInvalid { .. } => StatusCode::UNAUTHORIZED,
                    orbit_core::CoreError::TenantNotFound { .. } => StatusCode::NOT_FOUND,
                    _ => StatusCode::FORBIDDEN,
                };
                if status == StatusCode::UNAUTHORIZED {
                    if let Err(retry_after) = state
                        .ops
                        .rate_limiter
                        .check_auth_fail_guard(&client_ip, now_inst)
                    {
                        let mut resp = (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(ApiErrorResponse::new(
                                "RATE_LIMITED",
                                "too many failed authentication attempts",
                                true,
                                Some(request_id),
                            )),
                        )
                            .into_response();
                        if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
                            resp.headers_mut().insert("retry-after", val);
                        }
                        return resp;
                    }
                    state
                        .ops
                        .rate_limiter
                        .record_auth_failure(&client_ip, now_inst);
                }
                let system_wf = orbit_core::WorkflowId::from_uuid(Uuid::nil());
                if let Err(e) = state
                    .store
                    .ensure_workflow(system_wf, &orbit_core::BudgetLimits::default(), now)
                    .await
                {
                    tracing::warn!(error = %e, "failed to ensure system audit workflow on auth denial");
                }
                if let Err(e) = state
                    .store
                    .record_event(orbit_state::RecordEventParams {
                        ts: now,
                        workflow_id: system_wf,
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
                    .await
                {
                    tracing::warn!(error = %e, "failed to record AuthDenied audit event");
                }
                let mut resp = (
                    status,
                    Json(ApiErrorResponse::from_core(&core_err, Some(request_id))),
                )
                    .into_response();
                if status == StatusCode::UNAUTHORIZED {
                    resp.headers_mut().insert(
                        header::WWW_AUTHENTICATE,
                        HeaderValue::from_static("Bearer realm=\"ORBIT\""),
                    );
                }
                return resp;
            }
        }
    } else {
        if !is_rate_exempt && !ip_allowlisted {
            if let Err((retry_after, observed, limit_val)) = state
                .ops
                .rate_limiter
                .check_request_with_override(&client_ip, None, now_inst, now_utc_mw)
            {
                let store = std::sync::Arc::clone(&state.store);
                let permits = std::sync::Arc::clone(&state.ops.telemetry_permits);
                let ip_copy = client_ip.clone();
                let route_copy = orbit_core::normalize_route_pattern(req.uri().path());
                if let Ok(permit) = permits.try_acquire_owned() {
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = store
                            .record_rate_limit_event(&orbit_core::RateLimitEventRecord {
                                event_id: format!("rle_{}", Uuid::new_v4().simple()),
                                tenant_id: None,
                                api_key_prefix: None,
                                client_ip: Some(ip_copy),
                                route: Some(route_copy),
                                limit_kind: "api_rpm".to_string(),
                                observed_value: Some(observed),
                                limit_value: Some(limit_val),
                                retry_after_secs: Some(retry_after as i64),
                                http_status: 429,
                                occurred_at: now_utc_mw,
                            })
                            .await;
                    });
                }
                let mut resp = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(ApiErrorResponse::new(
                        "RATE_LIMITED",
                        "control-plane API rate limit exceeded",
                        true,
                        Some(request_id),
                    )),
                )
                    .into_response();
                if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
                    resp.headers_mut().insert("retry-after", val);
                }
                return resp;
            }
        }
        req.extensions_mut()
            .insert(orbit_core::AuthPrincipal::local_admin());
    }

    let req_tenant_id = req
        .extensions()
        .get::<orbit_core::AuthPrincipal>()
        .map(|p| p.tenant_id.to_string());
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

    let req_started = std::time::Instant::now();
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

    if !is_sse {
        let code = res.status().as_u16();
        if let Ok(mut tracker) = state.ops.http_latency.lock() {
            tracker.record(req_started.elapsed().as_secs_f64(), code);
        }
        let skip_telemetry = uri.starts_with("/v1/admin/errors")
            || uri.starts_with("/v1/admin/rate-limits")
            || uri == "/v1/public/client-errors";
        if !skip_telemetry && (code >= 500 || code == 429 || code == 402) {
            if let Ok(permit) = state.ops.telemetry_permits.clone().try_acquire_owned() {
                let store = std::sync::Arc::clone(&state.store);
                let norm_route = orbit_core::normalize_route_pattern(&uri);
                let tid_copy = req_tenant_id.clone();
                let ip_copy = client_ip.clone();
                let req_id_str = request_id.to_string();
                let method_copy = method.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let now_ts = time::OffsetDateTime::now_utc();
                    if code >= 500 {
                        let title = format!("HTTP {code} on {method_copy} {norm_route}");
                        let err_code = format!("HTTP_{code}");
                        let fp = orbit_core::compute_error_fingerprint(
                            "orbitd_api",
                            &err_code,
                            Some(&norm_route),
                            &title,
                        );
                        let _ = store
                            .record_error_occurrence(&orbit_state::RecordErrorOccurrenceParams {
                                sample_id: format!("err_{}", Uuid::new_v4().simple()),
                                fingerprint: fp,
                                source: "orbitd_api".to_string(),
                                error_code: err_code,
                                http_status: Some(i32::from(code)),
                                route: Some(norm_route),
                                title,
                                message: format!("Server returned HTTP {code}"),
                                redacted_stack: None,
                                tenant_id: tid_copy,
                                request_id: Some(req_id_str),
                                task_id: None,
                                context_json: serde_json::json!({}),
                                occurred_at: now_ts,
                            })
                            .await;
                    } else {
                        let kind = if code == 402 {
                            "credit_exhausted"
                        } else {
                            "api_rpm"
                        };
                        let _ = store
                            .record_rate_limit_event(&orbit_core::RateLimitEventRecord {
                                event_id: format!("rle_{}", Uuid::new_v4().simple()),
                                tenant_id: tid_copy,
                                api_key_prefix: None,
                                client_ip: Some(ip_copy),
                                route: Some(norm_route),
                                limit_kind: kind.to_string(),
                                observed_value: None,
                                limit_value: None,
                                retry_after_secs: None,
                                http_status: i32::from(code),
                                occurred_at: now_ts,
                            })
                            .await;
                    }
                });
            }
        }
    }

    if let Ok(val) = HeaderValue::from_str(&request_id.to_string()) {
        res.headers_mut().insert("x-request-id", val);
    }

    info!(%request_id, %method, path = %uri, status = %res.status(), "http request");
    res
}
