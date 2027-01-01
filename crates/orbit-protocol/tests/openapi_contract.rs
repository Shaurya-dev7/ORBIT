//! Contract tests verifying `protocol/openapi/v1/openapi.json` validity & coverage.

use orbit_protocol::OPENAPI_V1_JSON;
use serde_json::Value;

#[test]
fn openapi_v1_spec_is_valid_3_1_0_with_required_paths_and_schemas() {
    let spec: Value = serde_json::from_str(OPENAPI_V1_JSON).expect("valid OpenAPI JSON");
    assert_eq!(spec["openapi"], "3.1.0");
    assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));

    let schemes = spec["components"]["securitySchemes"]
        .as_object()
        .expect("securitySchemes object");
    assert!(schemes.contains_key("BearerAuth"));
    assert!(schemes.contains_key("ApiKeyHeader"));
    assert!(schemes.contains_key("TaskTokenAuth"));

    let schemas = spec["components"]["schemas"]
        .as_object()
        .expect("schemas object");
    for required_schema in [
        "ApiErrorResponse",
        "HealthResponse",
        "DashboardSummaryResponse",
        "TaskDto",
        "WorkerDto",
        "EventItemDto",
        "AuditExportResponse",
    ] {
        assert!(
            schemas.contains_key(required_schema),
            "missing schema {required_schema}"
        );
    }

    let paths = spec["paths"].as_object().expect("paths object");
    for required_path in [
        "/v1/health",
        "/v1/openapi.json",
        "/v1/metrics",
        "/v1/dashboard/summary",
        "/v1/approvals/pending",
        "/v1/events/stream",
        "/v1/agents",
        "/v1/tasks",
        "/v1/tasks/{task_id}/cancel",
        "/v1/tasks/{task_id}/preempt",
        "/v1/executions/{execution_id}/events",
        "/v1/executions/{execution_id}/replay",
        "/v1/effects/{effect_id}/resolve",
        "/v1/chat/completions",
        "/v1/llm/chat/completions",
        "/v1/tools",
        "/v1/tools/invoke",
        "/v1/tools/{tool_id}/approve-pin",
        "/v1/models",
        "/v1/plans",
        "/v1/plans/{plan_id}/approve",
        "/v1/state/tx",
        "/v1/leases/acquire",
        "/v1/messages/send",
        "/v1/workers",
        "/v1/workers/{worker_id}/drain",
        "/v1/tenants",
        "/v1/auth/keys",
        "/v1/audit/export",
    ] {
        assert!(
            paths.contains_key(required_path),
            "missing OpenAPI path {required_path}"
        );
    }
}
