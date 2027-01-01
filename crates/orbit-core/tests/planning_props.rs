use std::collections::HashSet;

use orbit_core::{
    validate_replan_eligibility, validate_untrusted_plan, Capability, CapabilityGrant,
    CapabilitySet, CoreError, DagFailurePolicy, EffectId, ExecutionPlan, GrantId, PlanId,
    PlanStatus, PlannedTaskSpec, PlannerConfig, SupervisionPolicy, TaskPriority, WildcardPolicy,
    WorkflowId,
};
use proptest::prelude::*;
use serde_json::json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn test_now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap()
}

fn make_ceiling(caps: Vec<Capability>, now: OffsetDateTime) -> CapabilitySet {
    let mut set = CapabilitySet::new();
    for cap in caps {
        set.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: cap,
            expires_at: now + Duration::hours(48),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }
    set
}

fn sample_plan(tasks: Vec<PlannedTaskSpec>, now: OffsetDateTime) -> ExecutionPlan {
    ExecutionPlan {
        plan_id: PlanId::from_uuid(Uuid::new_v4()),
        workflow_id: WorkflowId::from_uuid(Uuid::new_v4()),
        goal: "Research and summarize".into(),
        plan_version: 1,
        schema_version: 1,
        planner_model_id: "standard-reasoner".into(),
        tasks,
        failure_policy: DagFailurePolicy::FailFast,
        supervision_policy: SupervisionPolicy::IsolateFailedBranch,
        status: PlanStatus::Draft,
        replan_count: 0,
        rejection_reason: None,
        short_circuited_single_agent: false,
        created_at: now,
    }
}

fn task_spec(
    key: &str,
    agent_id: &str,
    deps: Vec<&str>,
    caps: Vec<Capability>,
    est_cost: u64,
) -> PlannedTaskSpec {
    PlannedTaskSpec {
        node_key: key.into(),
        agent_id: agent_id.into(),
        description: format!("run {key}"),
        input: json!({}),
        depends_on: deps.into_iter().map(str::to_string).collect(),
        required_capabilities: caps,
        routing_mode: None,
        priority: TaskPriority::Normal,
        estimated_cost_nano_usd: est_cost,
        acceptance_criteria: vec!["valid json".into()],
    }
}

#[test]
fn valid_dag_plan_passes_and_rejects_cycles_unknown_agents_escalations_and_budget() {
    let now = test_now();
    let a1 = Uuid::new_v4().to_string();
    let agents: HashSet<String> = [a1.clone()].into_iter().collect();
    let fs_read = Capability::fs_read("/workspace/*", WildcardPolicy::Deny).unwrap();
    let fs_write = Capability::fs_write("/workspace/*", WildcardPolicy::Deny).unwrap();
    let ceiling = make_ceiling(vec![fs_read.clone()], now);
    let cfg = PlannerConfig {
        max_plan_tasks: 5,
        max_replans: 2,
        budget_limit_nano_usd: Some(1_000),
        ..Default::default()
    };

    // Valid 3-node DAG
    let ok_plan = sample_plan(
        vec![
            task_spec("research", &a1, vec![], vec![fs_read.clone()], 300),
            task_spec("analyze", &a1, vec!["research"], vec![], 300),
            task_spec("report", &a1, vec!["analyze"], vec![], 400),
        ],
        now,
    );
    let order = validate_untrusted_plan(&ok_plan, &cfg, &agents, &ceiling, now).unwrap();
    assert_eq!(order, vec!["research", "analyze", "report"]);

    // Cyclic DAG -> DAG_CYCLE_DETECTED
    let cyc = sample_plan(
        vec![
            task_spec("a", &a1, vec!["b"], vec![], 100),
            task_spec("b", &a1, vec!["a"], vec![], 100),
        ],
        now,
    );
    let err_cyc = validate_untrusted_plan(&cyc, &cfg, &agents, &ceiling, now).unwrap_err();
    assert_eq!(err_cyc.code(), "DAG_CYCLE_DETECTED");

    // Hallucinated unknown agent -> PLAN_VALIDATION_FAILED
    let bad_agent = sample_plan(
        vec![task_spec("a", "nonexistent-agent", vec![], vec![], 100)],
        now,
    );
    let err_ag = validate_untrusted_plan(&bad_agent, &cfg, &agents, &ceiling, now).unwrap_err();
    assert_eq!(err_ag.code(), "PLAN_VALIDATION_FAILED");

    // Capability escalation -> PLAN_CAPABILITY_ESCALATION
    let esc = sample_plan(vec![task_spec("a", &a1, vec![], vec![fs_write], 100)], now);
    let err_esc = validate_untrusted_plan(&esc, &cfg, &agents, &ceiling, now).unwrap_err();
    assert_eq!(err_esc.code(), "PLAN_CAPABILITY_ESCALATION");

    // Budget overflow -> PLAN_BUDGET_EXCEEDED
    let over = sample_plan(
        vec![
            task_spec("a", &a1, vec![], vec![], 600),
            task_spec("b", &a1, vec![], vec![], 500),
        ],
        now,
    );
    let err_bud = validate_untrusted_plan(&over, &cfg, &agents, &ceiling, now).unwrap_err();
    assert_eq!(err_bud.code(), "PLAN_BUDGET_EXCEEDED");
}

#[test]
fn replan_eligibility_enforces_bound_and_inv05_outcome_unknown() {
    assert!(validate_replan_eligibility(0, 2, None).is_ok());
    assert!(validate_replan_eligibility(1, 2, None).is_ok());

    let err_limit = validate_replan_eligibility(2, 2, None).unwrap_err();
    assert_eq!(err_limit.code(), "PLAN_REPLAN_LIMIT_EXCEEDED");
    assert!(!err_limit.is_retryable());

    let eff_id = EffectId::from_uuid(Uuid::new_v4());
    let err_inv05 = validate_replan_eligibility(0, 2, Some(eff_id)).unwrap_err();
    assert_eq!(err_inv05.code(), "BLIND_RETRY_FORBIDDEN");
    assert!(!err_inv05.is_retryable());
}

proptest! {
    #[test]
    fn prop_untrusted_plan_never_exceeds_max_tasks_or_budget(
        task_count in 1usize..8,
        max_tasks in 1u32..5,
        per_task_cost in 100u64..1000,
        budget_limit in 500u64..2500,
    ) {
        let now = test_now();
        let a1 = Uuid::new_v4().to_string();
        let agents: HashSet<String> = [a1.clone()].into_iter().collect();
        let ceiling = CapabilitySet::new();
        let cfg = PlannerConfig {
            max_plan_tasks: max_tasks,
            max_replans: 2,
            budget_limit_nano_usd: Some(budget_limit),
            ..Default::default()
        };
        let tasks = (0..task_count)
            .map(|i| task_spec(&format!("n{i}"), &a1, vec![], vec![], per_task_cost))
            .collect();
        let plan = sample_plan(tasks, now);
        let res = validate_untrusted_plan(&plan, &cfg, &agents, &ceiling, now);
        let total = (task_count as u64) * per_task_cost;
        if task_count > max_tasks as usize {
            prop_assert!(matches!(res, Err(CoreError::PlanValidationFailed { .. })), "expected PlanValidationFailed");
        } else if total > budget_limit {
            prop_assert!(matches!(res, Err(CoreError::PlanBudgetExceeded { .. })), "expected PlanBudgetExceeded");
        } else {
            prop_assert!(res.is_ok());
        }
    }
}

#[test]
fn p01_complexity_short_circuit_and_parent_bundle_inputs_are_deterministic() {
    use orbit_core::{assess_goal_complexity, collect_parent_bundle_inputs};

    let simple = assess_goal_complexity("Summarize the quarterly sales report.", None, false);
    assert!(simple.single_agent_recommended, "simple={simple:?}");
    assert!(simple.score < 40);

    let complex = assess_goal_complexity(
        "Research competitor pricing, then cross-verify against benchmarks and audit and summarize in parallel.",
        None,
        false,
    );
    assert!(!complex.single_agent_recommended, "complex={complex:?}");
    assert!(complex.score >= 40);

    let fanout = assess_goal_complexity("Summarize this.", None, true);
    assert!(!fanout.single_agent_recommended);

    let hinted = assess_goal_complexity("Summarize this.", Some(3), false);
    assert!(!hinted.single_agent_recommended);

    // UTF-8 safe bounded truncation & deterministic node_key ordering
    let parents = vec![
        (
            "z_node".to_string(),
            json!({ "summary": "🦀🦀🦀🦀🦀 alpha beta gamma delta" }),
        ),
        (
            "a_node".to_string(),
            json!({ "artifact_ref": "sha256:abc" }),
        ),
    ];
    let collected = collect_parent_bundle_inputs(&parents, 40);
    assert_eq!(collected.len(), 2);
    assert_eq!(collected[0].0, "a_node");
    assert_eq!(collected[0].1, "artifact:sha256:abc");
    assert_eq!(collected[1].0, "z_node");
    assert!(collected[0].1.len() + collected[1].1.len() <= 40);
    assert!(std::str::from_utf8(collected[1].1.as_bytes()).is_ok());
}
