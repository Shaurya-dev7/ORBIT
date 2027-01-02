use std::collections::BTreeMap;

use orbit_core::{
    compile_worker_card, compute_worker_card_digest, export_a2a_agent_card, validate_worker_card,
    ActionRiskClass, AuthorizationDecision, Capability, ContentDigest, MemoryNamespaceMount,
    MountAccess, NanoUsd, PinnedMcpTool, RequiredCheckSpec, TrustTier, WorkerCardId,
    WorkerCardManifest, WorkspaceEnforcementPolicy, WorkspaceMountSpec, WORKER_CARD_SCHEMA_VERSION,
};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

fn digest(ch: char) -> ContentDigest {
    ContentDigest::new(std::iter::repeat_n(ch, 64).collect::<String>()).unwrap()
}

fn sample_manifest() -> WorkerCardManifest {
    let mut action_risk_map = BTreeMap::new();
    action_risk_map.insert("fs.write".to_string(), ActionRiskClass::ReversibleNarrow);
    action_risk_map.insert("deploy.prod".to_string(), ActionRiskClass::IrreversibleWide);

    WorkerCardManifest {
        schema_version: WORKER_CARD_SCHEMA_VERSION.to_string(),
        slug: "repo-fixer".to_string(),
        display_name: "Repo Fixer".to_string(),
        harness_kind: "coding_agent".to_string(),
        model_pin: "anthropic/claude-sonnet-4".to_string(),
        max_budget_nano_usd: NanoUsd::new(500_000_000).unwrap(),
        max_steps: 25,
        sandbox_enforcement_policy: WorkspaceEnforcementPolicy::StrictOsEnforced,
        workspace_mounts: vec![WorkspaceMountSpec {
            workspace_id: None,
            path_globs: vec!["src/*".to_string(), "tests/*".to_string()],
            access: MountAccess::ReadWrite,
        }],
        memory_mounts: vec![MemoryNamespaceMount {
            scope: "project".to_string(),
            namespace_prefix: "fixer".to_string(),
            access: MountAccess::ReadWrite,
        }],
        tool_scopes: vec!["net.egress:api.github.com".to_string()],
        pinned_mcp_tools: vec![
            PinnedMcpTool {
                tool_id: "git.diff".to_string(),
                schema_sha256: digest('a'),
                action_risk_class: ActionRiskClass::ReadOnly,
            },
            PinnedMcpTool {
                tool_id: "git.commit".to_string(),
                schema_sha256: digest('b'),
                action_risk_class: ActionRiskClass::ReversibleNarrow,
            },
        ],
        action_risk_map,
        schedule_eligible: true,
        required_checks: vec![RequiredCheckSpec {
            check_id: "unit-tests".to_string(),
            kind: "deterministic_test".to_string(),
            required: true,
            config: json!({ "cmd": "cargo test" }),
        }],
        verifier_policy_hash: digest('c'),
    }
}

#[test]
fn digest_is_invariant_to_list_and_map_ordering() {
    let a = sample_manifest();
    let mut b = sample_manifest();
    b.workspace_mounts[0].path_globs.reverse();
    b.pinned_mcp_tools.reverse();

    assert_eq!(
        compute_worker_card_digest(&a),
        compute_worker_card_digest(&b)
    );
}

#[test]
fn digest_changes_on_any_security_relevant_mutation() {
    let base = sample_manifest();
    let base_digest = compute_worker_card_digest(&base);

    let mut m_model = base.clone();
    m_model.model_pin = "openai/gpt-5".to_string();
    assert_ne!(compute_worker_card_digest(&m_model), base_digest);

    let mut m_tool = base.clone();
    m_tool.pinned_mcp_tools[0].schema_sha256 = digest('f');
    assert_ne!(compute_worker_card_digest(&m_tool), base_digest);

    let mut m_mount = base.clone();
    m_mount.workspace_mounts[0]
        .path_globs
        .push("docs/*".to_string());
    assert_ne!(compute_worker_card_digest(&m_mount), base_digest);

    let mut m_ver = base.clone();
    m_ver.verifier_policy_hash = digest('d');
    assert_ne!(compute_worker_card_digest(&m_ver), base_digest);

    let mut m_budget = base;
    m_budget.max_budget_nano_usd = NanoUsd::new(500_000_001).unwrap();
    assert_ne!(compute_worker_card_digest(&m_budget), base_digest);
}

#[test]
fn compiler_lowers_to_kernel_capability_set_and_caps_irreversible_wide() {
    let manifest = sample_manifest();
    let compiled = compile_worker_card(&manifest).unwrap();
    let now = OffsetDateTime::UNIX_EPOCH;
    let cap_set = compiled.to_capability_set(now).unwrap();

    assert_eq!(
        compiled
            .max_allowed_trust_tier_by_risk
            .get(&ActionRiskClass::IrreversibleWide)
            .copied(),
        Some(TrustTier::Assisted)
    );

    assert!(matches!(
        cap_set.authorize(
            &Capability::FsWrite {
                path_prefix: "/src/main.rs".to_string(),
            },
            now
        ),
        AuthorizationDecision::Allowed { .. }
    ));
    assert!(matches!(
        cap_set.authorize(
            &Capability::FsWrite {
                path_prefix: "/secrets/id_rsa".to_string(),
            },
            now
        ),
        AuthorizationDecision::Denied { .. }
    ));
    assert!(matches!(
        cap_set.authorize(
            &Capability::McpTool {
                server: "git".to_string(),
                tool: "diff".to_string(),
            },
            now
        ),
        AuthorizationDecision::Allowed { .. }
    ));
    assert!(matches!(
        cap_set.authorize(
            &Capability::McpTool {
                server: "shell".to_string(),
                tool: "exec".to_string(),
            },
            now
        ),
        AuthorizationDecision::Denied { .. }
    ));
}

#[test]
fn validator_rejects_traversal_wildcards_and_unverified_schedule() {
    let mut bad_traversal = sample_manifest();
    bad_traversal.workspace_mounts[0].path_globs = vec!["../etc/*".to_string()];
    assert!(validate_worker_card(&bad_traversal).is_err());

    let mut bad_git = sample_manifest();
    bad_git.workspace_mounts[0].path_globs = vec![".git/config".to_string()];
    assert!(validate_worker_card(&bad_git).is_err());

    let mut bad_wildcard = sample_manifest();
    bad_wildcard.tool_scopes = vec!["fs.write:*".to_string()];
    assert!(validate_worker_card(&bad_wildcard).is_err());

    let mut bad_model = sample_manifest();
    bad_model.model_pin = "latest".to_string();
    assert!(validate_worker_card(&bad_model).is_err());

    let mut bad_schedule = sample_manifest();
    bad_schedule.required_checks.clear();
    assert!(validate_worker_card(&bad_schedule).is_err());
}

#[test]
fn a2a_agent_card_exports_digest_without_secrets() {
    let manifest = sample_manifest();
    let d = compute_worker_card_digest(&manifest);
    let card_id = WorkerCardId::from_uuid(Uuid::nil());
    let exported = export_a2a_agent_card(&card_id, &manifest, &d, "https://orbit.example");
    assert_eq!(exported["orbit_card_digest"], d.as_str());
    assert_eq!(exported["orbit_schema_version"], WORKER_CARD_SCHEMA_VERSION);
    let serialized = exported.to_string().to_ascii_lowercase();
    assert!(!serialized.contains("api_key"));
    assert!(!serialized.contains("secret"));
}

#[test]
fn action_risk_map_cannot_downgrade_pinned_tool_risk() {
    let mut m = sample_manifest();
    m.pinned_mcp_tools.push(orbit_core::PinnedMcpTool {
        tool_id: "deploy.prod".to_string(),
        schema_sha256: ContentDigest::new("d".repeat(64)).unwrap(),
        action_risk_class: ActionRiskClass::IrreversibleWide,
    });
    m.action_risk_map
        .insert("deploy.prod".to_string(), ActionRiskClass::ReadOnly);
    let compiled = compile_worker_card(&m).unwrap();
    assert_eq!(
        compiled.action_risk_classes.get("deploy.prod"),
        Some(&ActionRiskClass::IrreversibleWide)
    );
}
