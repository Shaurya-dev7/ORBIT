//! Pure Smart Goal Runner domain types and complexity short-circuit classifier.
//! Zero I/O and zero system-clock dependencies.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::agent::{AgentSpec, AgentStatus};
use crate::auth::TenantId;
use crate::ids::{AgentId, GoalId, PlanId, TaskId, WorkflowId};

/// Structured capability/role card attached to an agent blueprint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRoleCard {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
}

/// Lifecycle state of a persisted Smart Goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Pending,
    Planning,
    Running,
    Verifying,
    AwaitingApproval,
    Completed,
    Failed,
    Cancelled,
}

impl GoalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Planning => "planning",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Requested execution strategy for `POST /v1/goals`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalExecutionMode {
    #[default]
    Auto,
    ForceSingleAgent,
    ForceMultiAgent,
}

impl GoalExecutionMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ForceSingleAgent => "force_single_agent",
            Self::ForceMultiAgent => "force_multi_agent",
        }
    }
}

/// Deterministic routing decision produced by [`evaluate_goal_complexity`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoalRoutingDecision {
    SingleAgentFastPath { agent_id: AgentId, reason: String },
    MultiAgentDag { reason: String },
}

/// Persisted Smart Goal record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRecord {
    pub goal_id: GoalId,
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub goal_text: String,
    pub execution_mode: GoalExecutionMode,
    pub routing_decision: GoalRoutingDecision,
    pub status: GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<PlanId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_result_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_output_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_artifact_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<OffsetDateTime>,
}

/// Pure skill-overlap + multi-stage classifier that skips planner LLM overhead
/// for simple single-domain goals while escalating multi-domain/multi-stage goals to a DAG.
#[must_use]
pub fn evaluate_goal_complexity(
    goal: &str,
    agents: &[(AgentSpec, AgentRoleCard)],
    mode: GoalExecutionMode,
) -> GoalRoutingDecision {
    let active: Vec<&(AgentSpec, AgentRoleCard)> = agents
        .iter()
        .filter(|(spec, _)| spec.status == AgentStatus::Active)
        .collect();

    if active.is_empty() {
        return GoalRoutingDecision::MultiAgentDag {
            reason: "no active agents registered for fast-path selection".to_string(),
        };
    }

    let lower = goal.to_ascii_lowercase();

    let score_agent = |(spec, card): &&(AgentSpec, AgentRoleCard)| -> usize {
        let mut score = 0usize;
        for skill in &card.skills {
            let s = skill.trim().to_ascii_lowercase();
            if s.is_empty() {
                continue;
            }
            if lower.contains(&s) {
                score += 3;
            } else if s.len() >= 4 && lower.contains(&s[..4]) {
                // Stem match (e.g. "coding" -> "code", "research" -> "rese")
                score += 1;
            }
        }
        let name_lower = spec.name.to_ascii_lowercase();
        if !name_lower.is_empty() && lower.contains(&name_lower) {
            score += 2;
        }
        for tok in card.description.split(|c: char| !c.is_alphanumeric()) {
            let t = tok.to_ascii_lowercase();
            if t.len() >= 5 && lower.contains(&t) {
                score += 1;
            }
        }
        score
    };

    // Rank agents by skill/name/description score.
    let mut scored: Vec<(usize, &(AgentSpec, AgentRoleCard))> = active
        .iter()
        .map(|entry| (score_agent(entry), *entry))
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    let top_score = scored[0].0;
    let best_match = scored[0].1;

    match mode {
        GoalExecutionMode::ForceSingleAgent => {
            return GoalRoutingDecision::SingleAgentFastPath {
                agent_id: best_match.0.agent_id,
                reason: "explicit force_single_agent mode".to_string(),
            };
        }
        GoalExecutionMode::ForceMultiAgent => {
            return GoalRoutingDecision::MultiAgentDag {
                reason: "explicit force_multi_agent mode".to_string(),
            };
        }
        GoalExecutionMode::Auto => {}
    }

    if active.len() == 1 {
        return GoalRoutingDecision::SingleAgentFastPath {
            agent_id: active[0].0.agent_id,
            reason: "only one active agent registered; skipping planner call".to_string(),
        };
    }

    // Count distinct agents with positive skill matches
    let matched_agents: usize = scored.iter().filter(|(s, _)| *s > 0).count();
    let multi_stage_connectors = [
        " then ",
        " after that ",
        " and then ",
        " followed by ",
        ", then ",
        " verify ",
        " and audit ",
        " and write ",
        " and build ",
        " and test ",
    ];
    let has_multi_stage = multi_stage_connectors.iter().any(|c| lower.contains(c));

    // When a goal has no multi-stage connector and either one specialist clearly outscores
    // the runner-up or all top-scoring agents share the exact same skill set (duplicate agents),
    // take the single-agent fast path instead of unnecessarily escalating to a DAG.
    let second_score = scored.get(1).map(|(s, _)| *s).unwrap_or(0);
    let canonical_skills = |card: &AgentRoleCard| -> Vec<String> {
        let mut s: Vec<String> = card
            .skills
            .iter()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        s.sort();
        s.dedup();
        s
    };
    let top_skills = canonical_skills(&best_match.1);
    let tied_same_skills = scored
        .iter()
        .filter(|(s, _)| *s == top_score && top_score > 0)
        .all(|(_, entry)| canonical_skills(&entry.1) == top_skills);

    if has_multi_stage && matched_agents >= 1 {
        return GoalRoutingDecision::MultiAgentDag {
            reason: format!(
                "multi-domain/multi-stage goal matched {matched_agents} specialist agents (multi_stage={has_multi_stage})"
            ),
        };
    }

    if matched_agents >= 2 && top_score == second_score && !tied_same_skills {
        return GoalRoutingDecision::MultiAgentDag {
            reason: format!(
                "multi-domain goal tied {matched_agents} distinct specialist agents (multi_stage=false)"
            ),
        };
    }

    GoalRoutingDecision::SingleAgentFastPath {
        agent_id: best_match.0.agent_id,
        reason: "single-domain goal matched one best-fit agent; skipping planner LLM call"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::BudgetLimits;
    use crate::capability::CapabilitySet;
    use uuid::Uuid;

    fn mk_agent(name: &str, skills: &[&str], desc: &str) -> (AgentSpec, AgentRoleCard) {
        (
            AgentSpec {
                agent_id: AgentId::from_uuid(Uuid::new_v4()),
                version: "1.0.0".to_string(),
                name: name.to_string(),
                runtime: "python".to_string(),
                entrypoint: format!("{name}:run"),
                capability_ceiling: CapabilitySet::new(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: OffsetDateTime::UNIX_EPOCH,
            },
            AgentRoleCard {
                description: desc.to_string(),
                skills: skills.iter().map(|s| (*s).to_string()).collect(),
                input_schema: None,
                output_schema: None,
            },
        )
    }

    #[test]
    fn short_circuits_single_skill_goal_to_best_agent() {
        let researcher = mk_agent("researcher", &["research", "web"], "Web researcher");
        let coder = mk_agent("coder", &["coding", "python"], "Python engineer");
        let coder_id = coder.0.agent_id;

        let dec = evaluate_goal_complexity(
            "Write a Python fizzbuzz function",
            &[researcher, coder],
            GoalExecutionMode::Auto,
        );
        match dec {
            GoalRoutingDecision::SingleAgentFastPath { agent_id, .. } => {
                assert_eq!(agent_id, coder_id);
            }
            other => panic!("expected SingleAgentFastPath, got {other:?}"),
        }
    }

    #[test]
    fn clear_top_specialist_short_circuits_despite_secondary_keyword_match() {
        let kyc_researcher = mk_agent("kyc_researcher", &["research", "kyc"], "KYC researcher");
        let coder = mk_agent(
            "coder",
            &["coding", "python", "function", "format"],
            "Python coding engineer",
        );
        let coder_id = coder.0.agent_id;

        let dec = evaluate_goal_complexity(
            "Write a Python function to check a KYC account format",
            &[kyc_researcher, coder],
            GoalExecutionMode::Auto,
        );
        match dec {
            GoalRoutingDecision::SingleAgentFastPath { agent_id, .. } => {
                assert_eq!(agent_id, coder_id);
            }
            other => panic!("expected SingleAgentFastPath, got {other:?}"),
        }
    }

    #[test]
    fn escalates_multi_domain_goal_to_dag() {
        let researcher = mk_agent("researcher", &["research", "specs"], "Research analyst");
        let coder = mk_agent("coder", &["coding", "python"], "Python engineer");
        let dec = evaluate_goal_complexity(
            "Research electric vehicle battery specs, then write a Python calculator using those specs",
            &[researcher, coder],
            GoalExecutionMode::Auto,
        );
        assert!(matches!(dec, GoalRoutingDecision::MultiAgentDag { .. }));
    }

    #[test]
    fn explicit_modes_override_heuristic() {
        let a = mk_agent("a", &["research"], "A");
        let b = mk_agent("b", &["coding"], "B");
        assert!(matches!(
            evaluate_goal_complexity(
                "simple",
                &[a.clone(), b.clone()],
                GoalExecutionMode::ForceMultiAgent
            ),
            GoalRoutingDecision::MultiAgentDag { .. }
        ));
        assert!(matches!(
            evaluate_goal_complexity(
                "research then write python",
                &[a, b],
                GoalExecutionMode::ForceSingleAgent
            ),
            GoalRoutingDecision::SingleAgentFastPath { .. }
        ));
    }

    #[test]
    fn agent_role_card_defaults_cleanly_from_empty_json() {
        let card: AgentRoleCard = serde_json::from_str("{}").unwrap();
        assert_eq!(card.description, "");
        assert!(card.skills.is_empty());
        assert!(card.input_schema.is_none());
        assert!(card.output_schema.is_none());
    }
}
