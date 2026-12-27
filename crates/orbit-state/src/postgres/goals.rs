//! PostgreSQL persistence for Agent Role Cards, Smart Goals, and idempotent DAG context injection.

use orbit_core::{
    AgentId, AgentRoleCard, GoalExecutionMode, GoalId, GoalRecord, GoalRoutingDecision, GoalStatus,
    PlanId, TaintState, TaskId, TenantId, WorkflowId,
};
use sqlx::{postgres::PgRow, Row};

use super::{format_ts, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;

fn parse_goal_status(raw: &str) -> Result<GoalStatus, StateError> {
    match raw {
        "pending" => Ok(GoalStatus::Pending),
        "planning" => Ok(GoalStatus::Planning),
        "running" => Ok(GoalStatus::Running),
        "verifying" => Ok(GoalStatus::Verifying),
        "awaiting_approval" => Ok(GoalStatus::AwaitingApproval),
        "completed" => Ok(GoalStatus::Completed),
        "failed" => Ok(GoalStatus::Failed),
        "cancelled" => Ok(GoalStatus::Cancelled),
        other => Err(StateError::InvalidState(format!(
            "unknown goal status: {other}"
        ))),
    }
}

fn parse_goal_mode(raw: &str) -> GoalExecutionMode {
    match raw {
        "force_single_agent" => GoalExecutionMode::ForceSingleAgent,
        "force_multi_agent" => GoalExecutionMode::ForceMultiAgent,
        _ => GoalExecutionMode::Auto,
    }
}

fn row_to_pg_goal(row: &PgRow) -> Result<GoalRecord, StateError> {
    let gid_str: String = row.try_get("goal_id")?;
    let tid_str: String = row.try_get("tenant_id")?;
    let mode_str: String = row.try_get("execution_mode")?;
    let routing_json: String = row.try_get("routing_decision_json")?;
    let status_str: String = row.try_get("status")?;
    let plan_str: Option<String> = row.try_get("plan_id")?;
    let wf_str: Option<String> = row.try_get("workflow_id")?;
    let root_str: Option<String> = row.try_get("root_task_id")?;
    let created_str: String = row.try_get("created_at")?;
    let updated_str: String = row.try_get("updated_at")?;
    let completed_str: Option<String> = row.try_get("completed_at")?;

    let routing_decision: GoalRoutingDecision = serde_json::from_str(&routing_json)?;
    Ok(GoalRecord {
        goal_id: GoalId::from_uuid(parse_uuid_str(&gid_str)?),
        tenant_id: TenantId::new(tid_str)?,
        project_id: row.try_get("project_id")?,
        goal_text: row.try_get("goal_text")?,
        execution_mode: parse_goal_mode(&mode_str),
        routing_decision,
        status: parse_goal_status(&status_str)?,
        plan_id: plan_str
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(PlanId::from_uuid),
        workflow_id: wf_str
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(WorkflowId::from_uuid),
        root_task_id: root_str
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(TaskId::from_uuid),
        verification_result_json: row.try_get("verification_result_json")?,
        final_output_json: row.try_get("final_output_json")?,
        final_artifact_ref: row.try_get("final_artifact_ref")?,
        error_message: row.try_get("error_message")?,
        created_at: parse_ts(&created_str)?,
        updated_at: parse_ts(&updated_str)?,
        completed_at: completed_str.as_deref().map(parse_ts).transpose()?,
    })
}

impl PostgresStore {
    pub(super) async fn set_agent_role_card_impl(
        &self,
        agent_id: AgentId,
        version: &str,
        card: &AgentRoleCard,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let skills_json = serde_json::to_string(&card.skills)?;
        let in_json = card
            .input_schema
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let out_json = card
            .output_schema
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        sqlx::query(
            "UPDATE agents SET description = $1, skills_json = $2, input_schema_json = $3, output_schema_json = $4
             WHERE agent_id = $5 AND version = $6",
        )
        .bind(&card.description)
        .bind(skills_json)
        .bind(in_json)
        .bind(out_json)
        .bind(agent_id.as_uuid().to_string())
        .bind(version)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_agent_role_card_impl(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentRoleCard>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT description, skills_json, input_schema_json, output_schema_json
             FROM agents WHERE agent_id = $1 AND version = $2",
        )
        .bind(agent_id.as_uuid().to_string())
        .bind(version)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some(r) = row else { return Ok(None) };
        let desc: String = r.try_get("description").unwrap_or_default();
        let skills_raw: String = r
            .try_get("skills_json")
            .unwrap_or_else(|_| "[]".to_string());
        let in_raw: Option<String> = r.try_get("input_schema_json").ok().flatten();
        let out_raw: Option<String> = r.try_get("output_schema_json").ok().flatten();
        Ok(Some(AgentRoleCard {
            description: desc,
            skills: serde_json::from_str(&skills_raw).unwrap_or_default(),
            input_schema: in_raw.as_deref().and_then(|s| serde_json::from_str(s).ok()),
            output_schema: out_raw
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
        }))
    }

    pub(super) async fn create_goal_impl(&self, goal: &GoalRecord) -> Result<(), StateError> {
        let mut tx = self.begin_tenant_tx(goal.tenant_id.as_str()).await?;
        let routing_json = serde_json::to_string(&goal.routing_decision)?;
        let created_str = format_ts(goal.created_at)?;
        let updated_str = format_ts(goal.updated_at)?;
        let completed_str = goal.completed_at.map(format_ts).transpose()?;
        sqlx::query(
            "INSERT INTO goals (
                goal_id, tenant_id, project_id, goal_text, execution_mode, routing_decision_json,
                status, plan_id, workflow_id, root_task_id, verification_result_json,
                final_output_json, final_artifact_ref, error_message, created_at, updated_at, completed_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(goal.goal_id.as_uuid().to_string())
        .bind(goal.tenant_id.as_str())
        .bind(goal.project_id.as_deref())
        .bind(&goal.goal_text)
        .bind(goal.execution_mode.as_str())
        .bind(routing_json)
        .bind(goal.status.as_str())
        .bind(goal.plan_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.workflow_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.root_task_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.verification_result_json.as_deref())
        .bind(goal.final_output_json.as_deref())
        .bind(goal.final_artifact_ref.as_deref())
        .bind(goal.error_message.as_deref())
        .bind(created_str)
        .bind(updated_str)
        .bind(completed_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_goal_impl(
        &self,
        tenant_id: &TenantId,
        goal_id: GoalId,
    ) -> Result<Option<GoalRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query("SELECT * FROM goals WHERE tenant_id = $1 AND goal_id = $2")
            .bind(tenant_id.as_str())
            .bind(goal_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_goal).transpose()
    }

    pub(super) async fn update_goal_impl(&self, goal: &GoalRecord) -> Result<(), StateError> {
        let mut tx = self.begin_tenant_tx(goal.tenant_id.as_str()).await?;
        let routing_json = serde_json::to_string(&goal.routing_decision)?;
        let updated_str = format_ts(goal.updated_at)?;
        let completed_str = goal.completed_at.map(format_ts).transpose()?;
        sqlx::query(
            "UPDATE goals SET
                routing_decision_json = $1,
                status = $2,
                plan_id = $3,
                workflow_id = $4,
                root_task_id = $5,
                verification_result_json = $6,
                final_output_json = $7,
                final_artifact_ref = $8,
                error_message = $9,
                updated_at = $10,
                completed_at = $11
             WHERE tenant_id = $12 AND goal_id = $13",
        )
        .bind(routing_json)
        .bind(goal.status.as_str())
        .bind(goal.plan_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.workflow_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.root_task_id.map(|id| id.as_uuid().to_string()))
        .bind(goal.verification_result_json.as_deref())
        .bind(goal.final_output_json.as_deref())
        .bind(goal.final_artifact_ref.as_deref())
        .bind(goal.error_message.as_deref())
        .bind(updated_str)
        .bind(completed_str)
        .bind(goal.tenant_id.as_str())
        .bind(goal.goal_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_goals_impl(
        &self,
        tenant_id: &TenantId,
        limit: u32,
    ) -> Result<Vec<GoalRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let capped = i64::from(limit.clamp(1, 200));
        let rows = sqlx::query(
            "SELECT * FROM goals WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2",
        )
        .bind(tenant_id.as_str())
        .bind(capped)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_goal).collect()
    }

    pub(super) async fn inject_task_context_once_impl(
        &self,
        task_id: TaskId,
        context_value: serde_json::Value,
        parent_taint: TaintState,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row =
            sqlx::query("SELECT input_json, taint_state_json FROM tasks WHERE task_id = $1 FOR UPDATE")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?;
        let Some(r) = row else {
            tx.commit().await?;
            return Ok(false);
        };
        let input_raw: String = r.try_get("input_json")?;
        let taint_raw: Option<String> = r.try_get("taint_state_json").ok().flatten();
        let mut input_val: serde_json::Value =
            serde_json::from_str(&input_raw).unwrap_or_else(|_| serde_json::json!({}));
        let Some(obj) = input_val.as_object_mut() else {
            tx.commit().await?;
            return Ok(false);
        };
        if obj.contains_key("_orbit_context") {
            tx.commit().await?;
            return Ok(false);
        }
        obj.insert("_orbit_context".to_string(), context_value);
        let cur_taint: TaintState = taint_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let joined_taint = merge_taint_states(&cur_taint, &parent_taint);
        let new_input_str = serde_json::to_string(&input_val)?;
        let new_taint_str = serde_json::to_string(&joined_taint)?;
        sqlx::query("UPDATE tasks SET input_json = $1, taint_state_json = $2 WHERE task_id = $3")
            .bind(new_input_str)
            .bind(new_taint_str)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }
}

fn merge_taint_states(base: &TaintState, other: &TaintState) -> TaintState {
    use orbit_core::ToolTrustLevel;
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
