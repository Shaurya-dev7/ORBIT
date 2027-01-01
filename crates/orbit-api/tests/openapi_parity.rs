//! Automated OpenAPI 3.1 route-parity drift guard.
//! Fails CI immediately if `router.rs` and `protocol/openapi/v1/openapi.json` diverge.

use std::collections::BTreeSet;
use std::path::PathBuf;

use orbit_api::router::api_route_manifest;
use serde_json::Value;

#[test]
fn openapi_v1_has_100_percent_route_parity_with_router() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    let openapi_path = repo_root.join("protocol/openapi/v1/openapi.json");
    let raw = std::fs::read_to_string(&openapi_path).expect("read openapi.json");
    let spec: Value = serde_json::from_str(&raw).expect("valid openapi.json");
    assert_eq!(spec["openapi"].as_str(), Some("3.1.0"));

    let mut openapi_ops: BTreeSet<(String, String)> = BTreeSet::new();
    let paths_obj = spec["paths"].as_object().expect("openapi.paths object");
    for (path, methods_val) in paths_obj {
        assert!(
            path.starts_with("/v1/") || path == "/metrics",
            "openapi path must start with /v1/ or be /metrics: {path}"
        );
        let methods_obj = methods_val.as_object().expect("path item object");
        for method in methods_obj.keys() {
            let m_upper = method.to_ascii_uppercase();
            if matches!(
                m_upper.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) {
                openapi_ops.insert((m_upper, path.clone()));
            }
        }
    }

    let manifest_ops: BTreeSet<(String, String)> = api_route_manifest()
        .iter()
        .map(|(m, p)| ((*m).to_string(), (*p).to_string()))
        .collect();

    let missing_in_openapi: Vec<_> = manifest_ops.difference(&openapi_ops).collect();
    let extra_in_openapi: Vec<_> = openapi_ops.difference(&manifest_ops).collect();

    assert!(
        missing_in_openapi.is_empty(),
        "Routes mounted in router.rs but missing from openapi.json: {missing_in_openapi:?}"
    );
    assert!(
        extra_in_openapi.is_empty(),
        "Routes in openapi.json that do not exist in router.rs: {extra_in_openapi:?}"
    );

    // Also verify `api_route_manifest()` itself matches every `.route(...)` call in `router.rs`
    let router_src =
        std::fs::read_to_string(manifest_dir.join("src/router.rs")).expect("read router.rs");
    let mut source_ops: BTreeSet<(String, String)> = BTreeSet::new();
    for chunk in router_src.split(".route(").skip(1) {
        let Some(first_q) = chunk.find('"') else {
            continue;
        };
        let rest = &chunk[first_q + 1..];
        let Some(end_q) = rest.find('"') else {
            continue;
        };
        let path = &rest[..end_q];
        let expr = rest[end_q + 1..]
            .split(".fallback(")
            .next()
            .unwrap_or("")
            .split(".layer(")
            .next()
            .unwrap_or("");
        for (needle, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("patch(", "PATCH"),
            ("delete(", "DELETE"),
        ] {
            if expr.contains(needle) {
                source_ops.insert((method.to_string(), path.to_string()));
            }
        }
    }

    let missing_in_manifest: Vec<_> = source_ops.difference(&manifest_ops).collect();
    let extra_in_manifest: Vec<_> = manifest_ops.difference(&source_ops).collect();
    assert!(
        missing_in_manifest.is_empty() && extra_in_manifest.is_empty(),
        "api_route_manifest() drifted from build_router(): missing={missing_in_manifest:?}, extra={extra_in_manifest:?}"
    );
}

#[test]
fn v11_cross_sdk_and_openapi_parity() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    let openapi = std::fs::read_to_string(repo_root.join("protocol/openapi/v1/openapi.json"))
        .expect("read openapi.json");
    assert!(
        openapi.contains("/v1/tasks/{task_id}/provenance/declassify"),
        "openapi missing provenance declassify route"
    );

    let py_client = std::fs::read_to_string(repo_root.join("sdk/python/src/orbit_sdk/client.py"))
        .expect("read python client.py");
    let py_models = std::fs::read_to_string(repo_root.join("sdk/python/src/orbit_sdk/models.py"))
        .expect("read python models.py");
    let py_dec = std::fs::read_to_string(repo_root.join("sdk/python/src/orbit_sdk/decorators.py"))
        .expect("read python decorators.py");
    assert!(py_models.contains("soft_downgrade_ratio"));
    assert!(py_client.contains("def declassify_provenance("));
    assert!(py_dec.contains("class OrbitApp"));

    let ts_client = std::fs::read_to_string(repo_root.join("sdk/typescript/src/client.ts"))
        .expect("read ts client.ts");
    let ts_types = std::fs::read_to_string(repo_root.join("sdk/typescript/src/types.ts"))
        .expect("read ts types.ts");
    let ts_errors = std::fs::read_to_string(repo_root.join("sdk/typescript/src/errors.ts"))
        .expect("read ts errors.ts");
    let ts_app = std::fs::read_to_string(repo_root.join("sdk/typescript/src/app.ts"))
        .expect("read ts app.ts");
    assert!(ts_types.contains("soft_downgrade_ratio"));
    assert!(ts_types.contains("strict_cross_family"));
    assert!(ts_client.contains("async declassifyProvenance("));
    assert!(ts_errors.contains("ToolDescriptionPoisonedError"));
    assert!(ts_errors.contains("ProvenancePolicyViolationError"));
    assert!(ts_app.contains("export class OrbitApp"));
}
