//! SQLite `SqliteStore` tasks operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl SqliteStore {
    pub(super) async fn register_agent_impl(&self, spec: &AgentSpec) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        let existing_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .fetch_optional(&mut *tx)
        .await?;

        let existing = existing_row.as_ref().map(row_to_agent).transpose()?;
        validate_registration(existing.as_ref(), spec)?;

        if existing.is_some() {
            // Identical re-registration is idempotent.
            tx.commit().await?;
            return Ok(());
        }

        let cap_json = serde_json::to_string(&spec.capability_ceiling)?;
        let budget_json = serde_json::to_string(&spec.default_budget)?;
        let status_str = enum_to_wire(&spec.status)?;
        let created_str = fmt_ts(spec.created_at)?;

        sqlx::query(
            "INSERT INTO agents (agent_id, version, name, runtime, entrypoint,
                                 capability_ceiling_json, default_budget_json,
                                 checkpoint_schema_version, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .bind(&spec.name)
        .bind(&spec.runtime)
        .bind(&spec.entrypoint)
        .bind(cap_json)
        .bind(budget_json)
        .bind(i64::from(spec.checkpoint_schema_version))
        .bind(status_str)
        .bind(created_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: spec.created_at,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::AgentRegistered,
                detail: serde_json::json!({
                    "agent_id": spec.agent_id,
                    "version": spec.version,
                    "runtime": spec.runtime,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_agent_impl(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError> {
        let row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(agent_id.as_uuid().to_string())
        .bind(version)
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_agent).transpose()
    }

    pub(super) async fn get_agents_by_id_impl(
        &self,
        agent_id: AgentId,
    ) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 ORDER BY created_at ASC",
        )
        .bind(agent_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_agent).collect()
    }

    pub(super) async fn list_agents_impl(&self) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_agent).collect()
    }

    pub(super) async fn ensure_workflow_impl(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        limits.validate()?;
        let ts_str = fmt_ts(now)?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'active', ?4, ?5)",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn ensure_workflow_for_tenant_impl(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<orbit_core::TenantId, StateError> {
        limits.validate()?;
        let ts_str = fmt_ts(now)?;
        let wf_str = workflow_id.as_uuid().to_string();
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO workflows (workflow_id, tenant_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6)",
        )
        .bind(&wf_str)
        .bind(tenant_id.as_str())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .execute(&mut *tx)
        .await?;
        let owner: String =
            sqlx::query_scalar("SELECT tenant_id FROM workflows WHERE workflow_id = ?1")
                .bind(&wf_str)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        orbit_core::TenantId::new(owner).map_err(StateError::Core)
    }

    pub(super) async fn submit_task_impl(
        &self,
        params: SubmitTaskParams,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        // Check idempotency key on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        // Validate registered agent status and capability ceiling
        let agent_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!(
                "agent {}@{} not registered",
                params.agent_id, params.agent_version
            ))
        })?;

        let agent_spec = row_to_agent(&agent_row)?;
        validate_task_admission(&agent_spec, &params.requested_caps, params.now)?;
        params.budget_limits.validate()?;

        let record = TaskRecord::new(
            params.task_id,
            params.workflow_id,
            params.agent_id,
            params.now,
        );
        let status_str = enum_to_wire(&record.state)?;
        let ts_str = fmt_ts(params.now)?;
        let deadline_str = params.deadline_at.map(fmt_ts).transpose()?;
        let tags_json = serde_json::to_string(&params.required_tags)?;

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                deadline_at, required_tags_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(status_str)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(deadline_str.as_deref())
        .bind(&tags_json)
        .execute(&mut *tx)
        .await?;

        for grant in params.requested_caps.grants() {
            let bound_json = if grant.bound_params.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&grant.bound_params)?)
            };
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
            )
            .bind(grant.id.as_uuid().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(serde_json::to_string(&grant.capability)?)
            .bind(bound_json)
            .bind(fmt_ts(grant.expires_at)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": null,
                    "to": TaskState::Created,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredTask {
            record,
            agent_version: params.agent_version,
            priority: params.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json: params.input_json,
            output_json: None,
            budget_limits: params.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: ExecutionMode::Live,
            source_task_id: None,
            fork_after_step: None,
            taint_state: TaintState::Clean,
            traceparent: None,
            deadline_at: params.deadline_at,
            required_tags: params.required_tags,
            auto_steer_topics: Vec::new(),
            parent_task_id: None,
            dag_node_key: None,
            dag_failure_policy: DagFailurePolicy::FailFast,
            supervision_restarts: 0,
        })
    }

    pub(super) async fn create_replay_task_impl(
        &self,
        params: crate::store::CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        let source_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.source_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("source task {} not found", params.source_task_id))
        })?;
        let source = row_to_stored_task(&source_row)?;

        // Idempotency check on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(source.record.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        if params.mode == ExecutionMode::HybridFork {
            let step_key = params.fork_after_step.as_deref().unwrap_or("");
            if step_key.is_empty() {
                return Err(CoreError::ReplayForkPointNotFound {
                    step_key: step_key.to_string(),
                }
                .into());
            }
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM checkpoints WHERE task_id = ?1 AND step_key = ?2 LIMIT 1",
            )
            .bind(params.source_task_id.as_uuid().to_string())
            .bind(step_key)
            .fetch_optional(&mut *tx)
            .await?;
            if exists.is_none() {
                return Err(CoreError::ReplayForkPointNotFound {
                    step_key: step_key.to_string(),
                }
                .into());
            }
        }

        let record = TaskRecord::new(
            params.replay_task_id,
            source.record.workflow_id,
            source.record.agent_id,
            params.now,
        );
        let status_str = enum_to_wire(&record.state)?;
        let mode_str = enum_to_wire(&params.mode)?;
        let ts_str = fmt_ts(params.now)?;
        let input_json = params.input_override.unwrap_or(source.input_json);

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                execution_mode, source_task_id, fork_after_step)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&source.agent_version)
        .bind(status_str)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&source.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&input_json)?)
        .bind(serde_json::to_string(&source.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(mode_str)
        .bind(params.source_task_id.as_uuid().to_string())
        .bind(params.fork_after_step.as_deref())
        .execute(&mut *tx)
        .await?;

        // Copy active capability grants from source task so hybrid-fork live steps can execute
        let grant_rows = sqlx::query(
            "SELECT capability_json, bound_params_json, expires_at FROM capability_grants
             WHERE task_id = ?1 AND revoked_at IS NULL",
        )
        .bind(params.source_task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;

        for row in grant_rows {
            let cap_json: String = row.try_get("capability_json")?;
            let bound_json: Option<String> = row.try_get("bound_params_json")?;
            let expires_at: String = row.try_get("expires_at")?;
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(cap_json)
            .bind(bound_json)
            .bind(expires_at)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: params.mode,
                kind: EventKind::ReplayStarted,
                detail: serde_json::json!({
                    "source_task_id": params.source_task_id,
                    "mode": params.mode,
                    "fork_after_step": params.fork_after_step,
                }),
            },
        )
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: params.mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": null,
                    "to": TaskState::Created,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredTask {
            record,
            agent_version: source.agent_version,
            priority: source.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json,
            output_json: None,
            budget_limits: source.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: params.mode,
            source_task_id: Some(params.source_task_id),
            fork_after_step: params.fork_after_step,
            taint_state: TaintState::Clean,
            traceparent: None,
            deadline_at: None,
            required_tags: source.required_tags,
            auto_steer_topics: Vec::new(),
            parent_task_id: None,
            dag_node_key: None,
            dag_failure_policy: DagFailurePolicy::FailFast,
            supervision_restarts: 0,
        })
    }

    pub(super) async fn get_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Option<StoredTask>, StateError> {
        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, auto_steer_topics_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_stored_task).transpose()
    }

    pub(super) async fn list_tasks_by_state_impl(
        &self,
        state: TaskState,
    ) -> Result<Vec<StoredTask>, StateError> {
        let status_str = enum_to_wire(&state)?;
        let rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE status = ?1 ORDER BY created_at ASC",
        )
        .bind(status_str)
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_stored_task).collect()
    }

    pub(super) async fn count_running_tasks_grouped_impl(
        &self,
    ) -> Result<crate::store::RunningTaskCounts, StateError> {
        let rows = sqlx::query(
            "SELECT tenant_id, workflow_id, agent_id, COUNT(*) AS cnt
             FROM tasks WHERE status = 'running'
             GROUP BY tenant_id, workflow_id, agent_id",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut counts = crate::store::RunningTaskCounts::default();
        for row in rows {
            let tenant_raw: String = row.try_get("tenant_id")?;
            let wf_raw: String = row.try_get("workflow_id")?;
            let agent_raw: String = row.try_get("agent_id")?;
            let cnt: i64 = row.try_get("cnt")?;
            let c = usize::try_from(cnt.max(0)).unwrap_or(0);
            if c == 0 {
                continue;
            }
            let tenant_id = orbit_core::TenantId::new(tenant_raw)?;
            let workflow_id = WorkflowId::from_uuid(parse_uuid(&wf_raw)?);
            let agent_id = AgentId::from_uuid(parse_uuid(&agent_raw)?);
            counts.total_running += c;
            *counts.by_tenant.entry(tenant_id).or_insert(0) += c;
            *counts.by_workflow.entry(workflow_id).or_insert(0) += c;
            *counts.by_agent.entry(agent_id).or_insert(0) += c;
        }
        Ok(counts)
    }

    pub(super) async fn get_queued_task_tenants_impl(
        &self,
    ) -> Result<std::collections::HashMap<TaskId, orbit_core::TenantId>, StateError> {
        let rows = sqlx::query(
            "SELECT task_id, tenant_id FROM tasks WHERE status = 'queued' ORDER BY created_at ASC LIMIT 2000",
        )
            .fetch_all(&self.reader_pool)
            .await?;
        let mut map = std::collections::HashMap::with_capacity(rows.len());
        for row in rows {
            let tid = TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?);
            let tenant_id = orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?;
            map.insert(tid, tenant_id);
        }
        Ok(map)
    }

    pub(super) async fn list_tasks_impl(
        &self,
        state: Option<TaskState>,
    ) -> Result<Vec<StoredTask>, StateError> {
        match state {
            Some(s) => self.list_tasks_by_state(s).await,
            None => {
                let rows = sqlx::query(
                    "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                            priority, idempotency_key, request_digest, input_json, output_json,
                            budget_limits_json, budget_usage_json, created_at, updated_at,
                            execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, auto_steer_topics_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
                     FROM tasks ORDER BY created_at DESC",
                )
                .fetch_all(&self.reader_pool)
                .await?;
                rows.iter().map(row_to_stored_task).collect()
            }
        }
    }

    pub(super) async fn transition_task_impl(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let stored = row_to_stored_task(&row)?;
        let execution_mode = stored.execution_mode;
        let mut record = stored.record;
        let prev_state = record.state;
        let prev_epoch = record.attempt_epoch;

        let res = match presented_epoch {
            Some(epoch) => record.transition_fenced(trigger, epoch, now),
            None => record.transition(trigger, now),
        };

        if let Err(err) = res {
            if matches!(
                err,
                CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
            ) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(prev_epoch),
                        execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": prev_epoch,
                            "presented_epoch": presented_epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let new_status = enum_to_wire(&record.state)?;
        let updated_str = fmt_ts(now)?;

        let set_queued = matches!(record.state, TaskState::Queued);
        let set_started = matches!(record.state, TaskState::Running);
        let set_completed = matches!(
            record.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        );
        let set_rec_started = matches!(record.state, TaskState::Recovering);
        let set_rec_completed =
            prev_state == TaskState::Recovering && record.state != TaskState::Recovering;

        let result = sqlx::query(
            "UPDATE tasks
             SET status = ?1,
                 attempt_epoch = ?2,
                 updated_at = ?3,
                 queued_at = CASE WHEN ?6 THEN COALESCE(queued_at, ?3) ELSE queued_at END,
                 started_at = CASE WHEN ?7 THEN COALESCE(started_at, ?3) ELSE started_at END,
                 completed_at = CASE WHEN ?8 THEN ?3 ELSE completed_at END,
                 last_recovery_started_at = CASE WHEN ?9 THEN ?3 ELSE last_recovery_started_at END,
                 last_recovery_completed_at = CASE WHEN ?10 THEN ?3 ELSE last_recovery_completed_at END
             WHERE task_id = ?4 AND attempt_epoch = ?5",
        )
        .bind(new_status)
        .bind(record.attempt_epoch.as_u64() as i64)
        .bind(&updated_str)
        .bind(task_id.as_uuid().to_string())
        .bind(prev_epoch.as_u64() as i64)
        .bind(set_queued)
        .bind(set_started)
        .bind(set_completed)
        .bind(set_rec_started)
        .bind(set_rec_completed)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            return Err(CoreError::StaleEpoch {
                expected: prev_epoch,
                presented: presented_epoch.unwrap_or(prev_epoch),
            }
            .into());
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(record.attempt_epoch),
                execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": record.state,
                    "reason": record.last_transition_reason,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    pub(super) async fn complete_task_fenced_impl(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let stored = row_to_stored_task(&row)?;
        let execution_mode = stored.execution_mode;
        let mut record = stored.record;
        let prev_state = record.state;
        let prev_epoch = record.attempt_epoch;

        if let Err(err) =
            record.transition_fenced(TaskTransitionTrigger::Completed, presented_epoch, now)
        {
            if matches!(
                err,
                CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
            ) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(prev_epoch),
                        execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": prev_epoch,
                            "presented_epoch": presented_epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let result = sqlx::query(
            "UPDATE tasks
             SET status = ?1, output_json = ?2, updated_at = ?3, completed_at = ?3
             WHERE task_id = ?4 AND attempt_epoch = ?5",
        )
        .bind(enum_to_wire(&record.state)?)
        .bind(serde_json::to_string(&output_json)?)
        .bind(fmt_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(prev_epoch.as_u64() as i64)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            return Err(CoreError::StaleEpoch {
                expected: prev_epoch,
                presented: presented_epoch,
            }
            .into());
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(record.attempt_epoch),
                execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": record.state,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    pub(super) async fn commit_checkpoint_impl(
        &self,
        checkpoint: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(checkpoint.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {} not found", checkpoint.task_id)))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;
        current_epoch.verify(checkpoint.attempt_epoch)?;

        sqlx::query(
            "INSERT OR REPLACE INTO checkpoints
                (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(checkpoint.task_id.as_uuid().to_string())
        .bind(checkpoint.step_key.as_str())
        .bind(checkpoint.attempt_epoch.as_u64() as i64)
        .bind(i64::from(checkpoint.schema_version))
        .bind(enum_to_wire(&checkpoint.kind)?)
        .bind(serde_json::to_string(&checkpoint.payload_ref)?)
        .bind(checkpoint.payload_digest.as_str())
        .bind(checkpoint.request_digest.as_ref().map(|d| d.as_str()))
        .bind(checkpoint.cost_nano_usd.as_u64() as i64)
        .bind(fmt_ts(checkpoint.created_at)?)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(checkpoint.task_id),
                attempt_epoch: Some(checkpoint.attempt_epoch),
                execution_mode,
                kind: EventKind::CheckpointCommitted,
                detail: serde_json::json!({
                    "step_key": checkpoint.step_key,
                    "schema_version": checkpoint.schema_version,
                    "digest": checkpoint.payload_digest,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_checkpoints_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<CheckpointRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT task_id, step_key, attempt_epoch, schema_version, kind,
                    payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at
             FROM checkpoints WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let kind_str: String = row.try_get("kind")?;
            let payload_ref_str: String = row.try_get("payload_ref_json")?;
            let digest_str: String = row.try_get("payload_digest")?;
            let req_digest_str: Option<String> = row.try_get("request_digest")?;
            let created_str: String = row.try_get("created_at")?;
            out.push(CheckpointRecord {
                task_id,
                step_key: StepKey::new(row.try_get::<String, _>("step_key")?)?,
                attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
                schema_version: row.try_get::<i64, _>("schema_version")? as u32,
                kind: enum_from_wire::<CheckpointKind>(&kind_str)?,
                payload_ref: serde_json::from_str(&payload_ref_str)?,
                payload_digest: ContentDigest::new(digest_str)?,
                request_digest: req_digest_str.map(ContentDigest::new).transpose()?,
                cost_nano_usd: NanoUsd::try_from_u64(
                    row.try_get::<i64, _>("cost_nano_usd")? as u64
                )?,
                created_at: parse_ts(&created_str)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn begin_effect_impl(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        // Check idempotency key first
        let existing_row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE idempotency_key = ?1",
        )
        .bind(effect.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing_row {
            let existing = row_to_effect(&row)?;
            verify_idempotent_lookup(&existing, &effect.request_digest)?;
            tx.commit().await?;
            return Ok(existing);
        }

        // Verify task fencing epoch
        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(effect.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {} not found", effect.task_id)))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;
        current_epoch.verify(effect.attempt_epoch)?;

        // Durable-First: transition Pending -> InFlight BEFORE persisting and before external call leaves gateway
        let mut in_flight = effect.clone();
        in_flight.transition(EffectTransition::MarkInFlight, now)?;

        sqlx::query(
            "INSERT INTO effects (effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                                  request_digest, status, receipt_ref_json, resolution_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8)",
        )
        .bind(in_flight.effect_id.as_uuid().to_string())
        .bind(in_flight.task_id.as_uuid().to_string())
        .bind(in_flight.attempt_epoch.as_u64() as i64)
        .bind(serde_json::to_string(&in_flight.capability)?)
        .bind(in_flight.idempotency_key.as_str())
        .bind(in_flight.request_digest.as_str())
        .bind(enum_to_wire(&in_flight.status)?)
        .bind(fmt_ts(now)?)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(in_flight.task_id),
                attempt_epoch: Some(in_flight.attempt_epoch),
                execution_mode,
                kind: EventKind::EffectStateChanged,
                detail: serde_json::json!({
                    "effect_id": in_flight.effect_id,
                    "from": EffectStatus::Pending,
                    "to": in_flight.status,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(in_flight)
    }

    pub(super) async fn transition_effect_impl(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_immediate().await?;

        let row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE effect_id = ?1",
        )
        .bind(effect_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("effect {effect_id} not found")))?;

        let mut record = row_to_effect(&row)?;
        let prev_status = record.status;

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(record.task_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        let execution_mode: ExecutionMode =
            enum_from_wire(&task_row.try_get::<String, _>("execution_mode")?)?;

        if let Some(epoch) = presented_epoch {
            current_epoch.verify(epoch)?;
        }

        record.transition(trigger, now)?;

        let receipt_json = record
            .receipt_ref
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let resolution_json = record
            .resolution_source
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        sqlx::query(
            "UPDATE effects
             SET status = ?1, receipt_ref_json = ?2, resolution_json = ?3, updated_at = ?4
             WHERE effect_id = ?5",
        )
        .bind(enum_to_wire(&record.status)?)
        .bind(receipt_json)
        .bind(resolution_json)
        .bind(fmt_ts(now)?)
        .bind(effect_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(record.task_id),
                attempt_epoch: Some(current_epoch),
                execution_mode,
                kind: EventKind::EffectStateChanged,
                detail: serde_json::json!({
                    "effect_id": effect_id,
                    "from": prev_status,
                    "to": record.status,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(record)
    }

    pub(super) async fn get_effect_impl(
        &self,
        effect_id: EffectId,
    ) -> Result<Option<EffectRecord>, StateError> {
        let row = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE effect_id = ?1",
        )
        .bind(effect_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;

        row.as_ref().map(row_to_effect).transpose()
    }

    pub(super) async fn list_effects_for_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT effect_id, task_id, attempt_epoch, capability_json, idempotency_key,
                    request_digest, status, receipt_ref_json, resolution_json, updated_at
             FROM effects WHERE task_id = ?1 ORDER BY updated_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter().map(row_to_effect).collect()
    }

    pub(super) async fn list_events_for_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
             FROM events WHERE task_id = ?1 ORDER BY seq_id ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq_id")?;
            let ts_str: String = row.try_get("ts")?;
            let wf_str: String = row.try_get("workflow_id")?;
            let t_str: Option<String> = row.try_get("task_id")?;
            let ep_i64: Option<i64> = row.try_get("attempt_epoch")?;
            let mode_str: String = row.try_get("execution_mode")?;
            let kind_str: String = row.try_get("event_kind")?;
            let detail_json: String = row.try_get("detail_json")?;

            out.push(EventRecord {
                seq_id: EventSeq::new(seq as u64),
                ts: parse_ts(&ts_str)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(&wf_str)?),
                task_id: t_str
                    .map(|s| parse_uuid(&s).map(TaskId::from_uuid))
                    .transpose()?,
                attempt_epoch: ep_i64.map(|e| AttemptEpoch::new(e as u64)),
                execution_mode: enum_from_wire(&mode_str)?,
                kind: enum_from_wire(&kind_str)?,
                detail_json,
            });
        }
        Ok(out)
    }

    pub(super) async fn task_has_inflight_effect_impl(
        &self,
        task_id: TaskId,
    ) -> Result<bool, StateError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_one(&self.reader_pool)
        .await?;
        Ok(count > 0)
    }

    pub(super) async fn preempt_task_impl(
        &self,
        task_id: TaskId,
        expected_epoch: AttemptEpoch,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_immediate().await?;
        let tid_str = task_id.as_uuid().to_string();

        let inflight: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
        )
        .bind(&tid_str)
        .fetch_one(&mut *tx)
        .await?;
        if inflight > 0 {
            return Err(StateError::Core(CoreError::InvalidTransition {
                from: TaskState::Running,
                to: TaskState::Queued,
                reason: "cannot preempt task with an in_flight side effect (INV-05)".to_string(),
            }));
        }

        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, status, attempt_epoch, created_at, updated_at
             FROM tasks WHERE task_id = ?1",
        )
        .bind(&tid_str)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let mut rec = TaskRecord {
            id: TaskId::from_uuid(parse_uuid(row.try_get("task_id")?)?),
            workflow_id: WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?),
            agent_id: AgentId::from_uuid(parse_uuid(row.try_get("agent_id")?)?),
            state: enum_from_wire(&row.try_get::<String, _>("status")?)?,
            attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64),
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
            last_transition_reason: None,
        };
        rec.transition_fenced(
            TaskTransitionTrigger::Preempt {
                reason: reason.to_string(),
            },
            expected_epoch,
            now,
        )?;

        sqlx::query(
            "UPDATE tasks SET status = ?1, attempt_epoch = ?2, updated_at = ?3
             WHERE task_id = ?4",
        )
        .bind(enum_to_wire(&rec.state)?)
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(fmt_ts(now)?)
        .bind(&tid_str)
        .execute(&mut *tx)
        .await?;

        let detail = serde_json::json!({
            "from": "running",
            "to": "queued",
            "attempt_epoch": rec.attempt_epoch.as_u64(),
            "reason": reason,
        });
        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: rec.workflow_id,
                task_id: Some(rec.id),
                attempt_epoch: Some(rec.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskPreempted,
                detail,
            },
        )
        .await?;

        tx.commit().await?;
        Ok(rec)
    }

    pub(super) async fn list_capability_grants_impl(
        &self,
        task_id: TaskId,
    ) -> Result<CapabilitySet, StateError> {
        let rows = sqlx::query(
            "SELECT grant_id, capability_json, bound_params_json, expires_at, revoked_at
             FROM capability_grants WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut set = CapabilitySet::new();
        for row in rows {
            let gid = GrantId::from_uuid(parse_uuid(row.try_get("grant_id")?)?);
            let cap_json: String = row.try_get("capability_json")?;
            let bound_json: Option<String> = row.try_get("bound_params_json")?;
            let bound_params = match bound_json {
                Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
                _ => std::collections::BTreeMap::new(),
            };
            let exp_str: String = row.try_get("expires_at")?;
            let revoked_at: Option<String> = row.try_get("revoked_at")?;
            set.insert(CapabilityGrant {
                id: gid,
                capability: serde_json::from_str(&cap_json)?,
                expires_at: parse_ts(&exp_str)?,
                revoked: revoked_at.is_some(),
                bound_params,
            })?;
        }
        Ok(set)
    }

    pub(super) async fn revoke_capability_grant_impl(
        &self,
        task_id: TaskId,
        grant_id: GrantId,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let task_row =
            sqlx::query("SELECT workflow_id, attempt_epoch FROM tasks WHERE task_id = ?1")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;
        let wf_id = WorkflowId::from_uuid(parse_uuid(task_row.try_get("workflow_id")?)?);
        let epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);

        let res = sqlx::query(
            "UPDATE capability_grants SET revoked_at = ?1 WHERE task_id = ?2 AND grant_id = ?3",
        )
        .bind(fmt_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(grant_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "capability grant {grant_id} not found on task {task_id}"
            )));
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::CapabilityRevoked,
                detail: serde_json::json!({ "grant_id": grant_id }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_workflow_limits_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError> {
        let row = sqlx::query("SELECT budget_limits_json FROM workflows WHERE workflow_id = ?1")
            .bind(workflow_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;

        match row {
            Some(r) => {
                let s: String = r.try_get("budget_limits_json")?;
                Ok(Some(serde_json::from_str(&s)?))
            }
            None => Ok(None),
        }
    }

    pub(super) async fn update_task_taint_impl(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let wf_id = WorkflowId::from_uuid(parse_uuid(row.try_get("workflow_id")?)?);
        let epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        let exec_mode: ExecutionMode =
            enum_from_wire(&row.try_get::<String, _>("execution_mode")?)?;
        let taint_json = serde_json::to_string(taint)?;

        sqlx::query("UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3")
            .bind(&taint_json)
            .bind(fmt_ts(now)?)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(task_id),
                attempt_epoch: Some(epoch),
                execution_mode: exec_mode,
                kind: EventKind::TaskTainted,
                detail: serde_json::json!({ "taint": taint }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn set_task_traceparent_impl(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tasks SET traceparent = ?1 WHERE task_id = ?2")
            .bind(traceparent)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn settle_llm_call_atomic_impl(
        &self,
        params: SettleLlmCallParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;

        // 1. Fence check + task budget_usage update
        let row =
            sqlx::query("SELECT attempt_epoch, budget_usage_json FROM tasks WHERE task_id = ?1")
                .bind(params.task_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    StateError::NotFound(format!("task {} not found", params.task_id))
                })?;

        let current_epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(params.attempt_epoch)?;

        let prev_usage_str: String = row.try_get("budget_usage_json")?;
        let prev_usage: BudgetDelta = serde_json::from_str(&prev_usage_str)?;
        let next_usage = prev_usage.checked_add(params.actual_delta)?;
        let ts_str = fmt_ts(params.ts)?;

        sqlx::query(
            "UPDATE tasks SET budget_usage_json = ?1, updated_at = ?2 WHERE task_id = ?3 AND attempt_epoch = ?4",
        )
        .bind(serde_json::to_string(&next_usage)?)
        .bind(&ts_str)
        .bind(params.task_id.as_uuid().to_string())
        .bind(current_epoch.as_u64() as i64)
        .execute(&mut *tx)
        .await?;

        // 2. Insert usage record
        sqlx::query(
            "INSERT INTO usage_records
                (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider,
                 target_name, usage_source, input_tokens, output_tokens, cost_nano_usd,
                 replayed, kernel_overhead_us, upstream_latency_ms, cache_hit, fallback_used, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(params.usage.record_id.to_string())
        .bind(params.usage.workflow_id.as_uuid().to_string())
        .bind(params.usage.task_id.as_uuid().to_string())
        .bind(params.usage.attempt_epoch.as_u64() as i64)
        .bind(&params.usage.operation_kind)
        .bind(&params.usage.provider)
        .bind(&params.usage.target_name)
        .bind(enum_to_wire(&params.usage.usage_source)?)
        .bind(params.usage.input_tokens as i64)
        .bind(params.usage.output_tokens as i64)
        .bind(params.usage.cost_nano_usd.as_u64() as i64)
        .bind(if params.usage.replayed { 1_i64 } else { 0_i64 })
        .bind(params.usage.kernel_overhead_us as i64)
        .bind(params.usage.upstream_latency_ms as i64)
        .bind(if params.usage.cache_hit { 1_i64 } else { 0_i64 })
        .bind(if params.usage.fallback_used { 1_i64 } else { 0_i64 })
        .bind(fmt_ts(params.usage.created_at)?)
        .execute(&mut *tx)
        .await?;

        // 3. Optional LlmResponse checkpoint + event
        if let Some(ref cp) = params.checkpoint {
            sqlx::query(
                "INSERT OR REPLACE INTO checkpoints
                    (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, payload_digest, request_digest, cost_nano_usd, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .bind(cp.task_id.as_uuid().to_string())
            .bind(cp.step_key.as_str())
            .bind(cp.attempt_epoch.as_u64() as i64)
            .bind(i64::from(cp.schema_version))
            .bind(enum_to_wire(&cp.kind)?)
            .bind(serde_json::to_string(&cp.payload_ref)?)
            .bind(cp.payload_digest.as_str())
            .bind(cp.request_digest.as_ref().map(|d| d.as_str()))
            .bind(cp.cost_nano_usd.as_u64() as i64)
            .bind(fmt_ts(cp.created_at)?)
            .execute(&mut *tx)
            .await?;

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.ts,
                    workflow_id: params.workflow_id,
                    task_id: Some(cp.task_id),
                    attempt_epoch: Some(cp.attempt_epoch),
                    execution_mode: params.execution_mode,
                    kind: EventKind::CheckpointCommitted,
                    detail: serde_json::json!({
                        "step_key": cp.step_key,
                        "schema_version": cp.schema_version,
                        "digest": cp.payload_digest,
                    }),
                },
            )
            .await?;
        }

        // 4. BudgetThresholdCrossed events
        for th in params.thresholds {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.ts,
                    workflow_id: params.workflow_id,
                    task_id: Some(params.task_id),
                    attempt_epoch: Some(params.attempt_epoch),
                    execution_mode: params.execution_mode,
                    kind: EventKind::BudgetThresholdCrossed,
                    detail: serde_json::to_value(th)?,
                },
            )
            .await?;
        }

        // 5. BudgetSettled event
        append_event(
            &mut tx,
            NewEvent {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: params.execution_mode,
                kind: EventKind::BudgetSettled,
                detail: serde_json::json!({
                    "reservation_id": params.reservation_id,
                    "usage": params.raw_usage,
                    "refunded_nano_usd": params.refunded_nano_usd,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn submit_dag_impl(
        &self,
        params: SubmitDagParams,
    ) -> Result<SubmitDagResult, StateError> {
        let mut node_keys = Vec::with_capacity(params.nodes.len());
        let mut edges = Vec::new();
        for node in &params.nodes {
            node_keys.push(node.node_key.clone());
            for dep in &node.depends_on {
                edges.push((dep.clone(), node.node_key.clone()));
            }
        }
        let topo_order = validate_dag(&node_keys, &edges)?;

        let mut node_by_key: HashMap<String, _> = params
            .nodes
            .into_iter()
            .map(|n| (n.node_key.clone(), n))
            .collect();

        let mut tx = self.begin_immediate().await?;
        let ts_str = fmt_ts(params.now)?;

        // Ensure workflow exists
        let wf_exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM workflows WHERE workflow_id = ?1 LIMIT 1")
                .bind(params.workflow_id.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?;
        if wf_exists.is_none() {
            sqlx::query(
                "INSERT OR IGNORE INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?4)",
            )
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(serde_json::to_string(&BudgetLimits::default())?)
            .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        let mut task_ids_by_node: BTreeMap<String, TaskId> = BTreeMap::new();
        let mut root_task_ids = Vec::new();
        let mut waiting_task_ids = Vec::new();
        let policy_str = params.failure_policy.as_str();

        // Insert nodes in topological order so task_dependencies FKs always resolve
        for key in &topo_order {
            let node = node_by_key.remove(key).expect("validated node");

            // Check idempotency key inside workflow
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT request_digest FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
            )
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(node.idempotency_key.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(prev_digest) = existing {
                if prev_digest != node.request_digest.as_str() {
                    return Err(CoreError::IdempotencyConflict {
                        key: node.idempotency_key,
                    }
                    .into());
                }
            }

            let agent_row = sqlx::query(
                "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                        default_budget_json, checkpoint_schema_version, status, created_at
                 FROM agents WHERE agent_id = ?1 AND version = ?2",
            )
            .bind(node.agent_id.as_uuid().to_string())
            .bind(&node.agent_version)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!(
                    "agent {}@{} not registered",
                    node.agent_id, node.agent_version
                ))
            })?;
            let agent_spec = row_to_agent(&agent_row)?;
            validate_task_admission(&agent_spec, &node.requested_caps, params.now)?;
            node.budget_limits.validate()?;

            let is_root = node.depends_on.is_empty();
            let initial_state = if is_root {
                TaskState::Queued
            } else {
                TaskState::WaitingSync
            };
            let status_str = enum_to_wire(&initial_state)?;
            let deadline_str = node.deadline_at.map(fmt_ts).transpose()?;
            let tags_json = serde_json::to_string(&node.required_tags)?;

            sqlx::query(
                "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                    priority, idempotency_key, request_digest, input_json, output_json,
                                    budget_limits_json, budget_usage_json, created_at, updated_at,
                                    queued_at, traceparent, deadline_at, required_tags_json,
                                    parent_task_id, dag_node_key, dag_failure_policy)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, NULL, ?10, ?11, ?12, ?12, ?13, ?14, ?15, ?16, NULL, ?17, ?18)",
            )
            .bind(node.task_id.as_uuid().to_string())
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(node.agent_id.as_uuid().to_string())
            .bind(&node.agent_version)
            .bind(status_str)
            .bind(&node.priority)
            .bind(node.idempotency_key.as_str())
            .bind(node.request_digest.as_str())
            .bind(serde_json::to_string(&node.input_json)?)
            .bind(serde_json::to_string(&node.budget_limits)?)
            .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
            .bind(&ts_str)
            .bind(if is_root { Some(ts_str.as_str()) } else { None })
            .bind(params.traceparent.as_deref())
            .bind(deadline_str.as_deref())
            .bind(&tags_json)
            .bind(&node.node_key)
            .bind(policy_str)
            .execute(&mut *tx)
            .await?;

            for grant in node.requested_caps.grants() {
                let bound_json = if grant.bound_params.is_empty() {
                    None
                } else {
                    Some(serde_json::to_string(&grant.bound_params)?)
                };
                sqlx::query(
                    "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, revoked_at, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
                )
                .bind(grant.id.as_uuid().to_string())
                .bind(node.task_id.as_uuid().to_string())
                .bind(serde_json::to_string(&grant.capability)?)
                .bind(bound_json)
                .bind(fmt_ts(grant.expires_at)?)
                .bind(&ts_str)
                .execute(&mut *tx)
                .await?;
            }

            for dep_key in &node.depends_on {
                let dep_tid = task_ids_by_node[dep_key];
                sqlx::query(
                    "INSERT INTO task_dependencies (workflow_id, task_id, depends_on_task_id)
                     VALUES (?1, ?2, ?3)",
                )
                .bind(params.workflow_id.as_uuid().to_string())
                .bind(node.task_id.as_uuid().to_string())
                .bind(dep_tid.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            }

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: params.workflow_id,
                    task_id: Some(node.task_id),
                    attempt_epoch: Some(AttemptEpoch::ZERO),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::TaskStateChanged,
                    detail: serde_json::json!({
                        "from": serde_json::Value::Null,
                        "to": initial_state,
                        "dag_node_key": node.node_key,
                    }),
                },
            )
            .await?;

            if is_root {
                root_task_ids.push(node.task_id);
            } else {
                waiting_task_ids.push(node.task_id);
            }
            task_ids_by_node.insert(node.node_key, node.task_id);
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::DagSubmitted,
                detail: serde_json::json!({
                    "node_count": task_ids_by_node.len(),
                    "failure_policy": params.failure_policy,
                    "root_count": root_task_ids.len(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(SubmitDagResult {
            workflow_id: params.workflow_id,
            task_ids_by_node,
            root_task_ids,
            waiting_task_ids,
        })
    }

    pub(super) async fn spawn_child_task_impl(
        &self,
        params: SpawnChildParams,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;

        let parent_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.parent_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("parent task {} not found", params.parent_task_id))
        })?;
        let parent = row_to_stored_task(&parent_row)?;

        if parent.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: parent.record.state,
                to: TaskState::Running,
                reason: "spawning a child task requires parent task to be RUNNING".to_string(),
            }
            .into());
        }

        if let Err(err) = parent.record.verify_epoch(params.parent_epoch) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: parent.record.workflow_id,
                    task_id: Some(parent.record.id),
                    attempt_epoch: Some(parent.record.attempt_epoch),
                    execution_mode: parent.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": parent.record.attempt_epoch,
                        "presented_epoch": params.parent_epoch,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        // Idempotency check on (workflow_id, idempotency_key)
        let existing_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE workflow_id = ?1 AND idempotency_key = ?2",
        )
        .bind(parent.record.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = existing_row {
            let existing = row_to_stored_task(&row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        // Load parent active capability grants and enforce attenuated child delegation (`INV-06`)
        let grant_rows = sqlx::query(
            "SELECT grant_id, capability_json, bound_params_json, expires_at, revoked_at
             FROM capability_grants WHERE task_id = ?1 ORDER BY created_at ASC",
        )
        .bind(parent.record.id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let mut parent_caps = CapabilitySet::new();
        for r in grant_rows {
            let gid = GrantId::from_uuid(parse_uuid(r.try_get("grant_id")?)?);
            let cap: Capability = serde_json::from_str(r.try_get("capability_json")?)?;
            let bound_json: Option<String> = r.try_get("bound_params_json")?;
            let bound_params = match bound_json {
                Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
                _ => std::collections::BTreeMap::new(),
            };
            let exp = parse_ts(r.try_get("expires_at")?)?;
            let rev: Option<String> = r.try_get("revoked_at")?;
            parent_caps.insert(CapabilityGrant {
                id: gid,
                capability: cap,
                expires_at: exp,
                revoked: rev.is_some(),
                bound_params,
            })?;
        }

        let mut child_caps = CapabilitySet::new();
        for (gid, cap, exp) in &params.requested_grant_specs {
            let delegated = parent_caps
                .delegate(&[(*gid, cap.clone())], *exp, params.now)
                .map_err(|e| match e {
                    CoreError::CapabilityEscalation { reason } => {
                        CoreError::CapabilityEscalationDenied { reason }
                    }
                    other => other,
                })?;
            for g in delegated.grants() {
                child_caps.insert(g.clone())?;
            }
        }

        // Also validate child agent blueprint status and ceiling
        let agent_row = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE agent_id = ?1 AND version = ?2",
        )
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!(
                "agent {}@{} not registered",
                params.agent_id, params.agent_version
            ))
        })?;
        let agent_spec = row_to_agent(&agent_row)?;
        validate_task_admission(&agent_spec, &child_caps, params.now)?;
        params.budget_limits.validate()?;

        // Inherit parent taint state monotonically (anti-laundering rule)
        let child_taint = parent.taint_state.clone();
        let taint_json = serde_json::to_string(&child_taint)?;
        let ts_str = fmt_ts(params.now)?;
        let deadline_str = params.deadline_at.map(fmt_ts).transpose()?;
        let tags_json = serde_json::to_string(&params.required_tags)?;

        let mut record = TaskRecord::new(
            params.child_task_id,
            parent.record.workflow_id,
            params.agent_id,
            params.now,
        );
        record.transition(TaskTransitionTrigger::Admitted, params.now)?;
        let status_str = enum_to_wire(&record.state)?;

        sqlx::query(
            "INSERT INTO tasks (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                                priority, idempotency_key, request_digest, input_json, output_json,
                                budget_limits_json, budget_usage_json, created_at, updated_at,
                                queued_at, taint_state_json, traceparent, deadline_at, required_tags_json,
                                parent_task_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, NULL, ?10, ?11, ?12, ?12, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(record.id.as_uuid().to_string())
        .bind(record.workflow_id.as_uuid().to_string())
        .bind(record.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(status_str)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::ZERO)?)
        .bind(&ts_str)
        .bind(&taint_json)
        .bind(params.traceparent.as_deref())
        .bind(deadline_str.as_deref())
        .bind(&tags_json)
        .bind(parent.record.id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        for grant in child_caps.grants() {
            let bound_json = if grant.bound_params.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&grant.bound_params)?)
            };
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
            )
            .bind(grant.id.as_uuid().to_string())
            .bind(record.id.as_uuid().to_string())
            .bind(serde_json::to_string(&grant.capability)?)
            .bind(bound_json)
            .bind(fmt_ts(grant.expires_at)?)
            .bind(&ts_str)
            .execute(&mut *tx)
            .await?;
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: parent.record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::ChildTaskSpawned,
                detail: serde_json::json!({
                    "parent_task_id": parent.record.id,
                    "parent_epoch": parent.record.attempt_epoch,
                    "taint_inherited": !matches!(child_taint, TaintState::Clean),
                }),
            },
        )
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: parent.record.workflow_id,
                task_id: Some(record.id),
                attempt_epoch: Some(AttemptEpoch::ZERO),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": TaskState::Created,
                    "to": TaskState::Queued,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredTask {
            record,
            agent_version: params.agent_version,
            priority: params.priority,
            idempotency_key: params.idempotency_key,
            request_digest: params.request_digest,
            input_json: params.input_json,
            output_json: None,
            budget_limits: params.budget_limits,
            budget_usage: BudgetDelta::ZERO,
            execution_mode: ExecutionMode::Live,
            source_task_id: None,
            fork_after_step: None,
            taint_state: child_taint,
            traceparent: params.traceparent,
            deadline_at: params.deadline_at,
            required_tags: params.required_tags,
            auto_steer_topics: Vec::new(),
            parent_task_id: Some(parent.record.id),
            dag_node_key: None,
            dag_failure_policy: parent.dag_failure_policy,
            supervision_restarts: 0,
        })
    }

    pub(super) async fn get_workflow_summary_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError> {
        let wf_sup_json: Option<String> = sqlx::query_scalar(
            "SELECT supervision_policy_json FROM workflows WHERE workflow_id = ?1 LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        let Some(wf_sup_str) = wf_sup_json else {
            return Ok(None);
        };
        let supervision_policy: SupervisionPolicy = serde_json::from_str(&wf_sup_str)?;

        let task_rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, auto_steer_topics_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE workflow_id = ?1 ORDER BY created_at ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let tasks: Vec<StoredTask> = task_rows
            .iter()
            .map(row_to_stored_task)
            .collect::<Result<_, _>>()?;

        let failure_policy = tasks
            .first()
            .map(|t| t.dag_failure_policy)
            .unwrap_or(DagFailurePolicy::FailFast);

        let dep_rows = sqlx::query(
            "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE workflow_id = ?1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut dependencies = Vec::with_capacity(dep_rows.len());
        for r in dep_rows {
            dependencies.push(DagEdge {
                task_id: TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?),
                depends_on_task_id: TaskId::from_uuid(parse_uuid(
                    r.try_get("depends_on_task_id")?,
                )?),
            });
        }

        let barrier_rows = sqlx::query(
            "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                    quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
             FROM barriers WHERE workflow_id = ?1 ORDER BY created_at ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let barriers = barrier_rows
            .iter()
            .map(row_to_barrier)
            .collect::<Result<_, _>>()?;

        Ok(Some(WorkflowSummaryData {
            workflow_id,
            failure_policy,
            supervision_policy,
            tasks,
            dependencies,
            barriers,
        }))
    }

    pub(super) async fn get_dependency_outputs_impl(
        &self,
        task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let rows = sqlx::query(
            "SELECT t.dag_node_key, t.status, t.output_json
             FROM task_dependencies d
             JOIN tasks t ON d.depends_on_task_id = t.task_id
             WHERE d.task_id = ?1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut map = serde_json::Map::new();
        for r in rows {
            let Some(key) = r.try_get::<Option<String>, _>("dag_node_key")? else {
                continue;
            };
            let out_str: Option<String> = r.try_get("output_json")?;
            let val = match out_str {
                Some(s) => serde_json::from_str(&s).unwrap_or(serde_json::Value::Null),
                None => serde_json::Value::Null,
            };
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    pub(super) async fn workflow_outcome_unknown_effect_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError> {
        let row = sqlx::query(
            "SELECT e.effect_id
             FROM effects e
             JOIN tasks t ON e.task_id = t.task_id
             WHERE t.workflow_id = ?1 AND e.status = 'outcome_unknown'
             LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        match row {
            Some(r) => Ok(Some(EffectId::from_uuid(parse_uuid(
                r.try_get("effect_id")?,
            )?))),
            None => Ok(None),
        }
    }

    pub(super) async fn list_workflow_progress_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::WorkflowProgressRecord>, StateError> {
        let bounded_limit = limit.clamp(1, 500) as i64;
        let task_rows = sqlx::query(
            "SELECT t.task_id, t.workflow_id, t.agent_id, t.status, t.attempt_epoch,
                    t.created_at, t.updated_at,
                    (SELECT c.step_key FROM checkpoints c WHERE c.task_id = t.task_id
                     ORDER BY c.created_at DESC LIMIT 1) AS latest_step
             FROM tasks t
             WHERE t.tenant_id = ?1
             ORDER BY t.updated_at DESC
             LIMIT ?2",
        )
        .bind(tenant_id.as_str())
        .bind(bounded_limit)
        .fetch_all(&self.reader_pool)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid(&row.try_get::<String, _>("agent_id")?)?),
                state: enum_from_wire(&row.try_get::<String, _>("status")?)?,
                attempt_epoch: AttemptEpoch::new(
                    row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64
                ),
                worker_id: None,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
                latest_step: row.try_get("latest_step")?,
            });
        }

        let wf_ids: Vec<String> = {
            let mut set = std::collections::BTreeSet::new();
            for t in &tasks {
                set.insert(t.workflow_id.as_uuid().to_string());
            }
            set.into_iter().collect()
        };

        let usage_rows = if wf_ids.is_empty() {
            Vec::new()
        } else {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name,
                        u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd,
                        u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at
                 FROM usage_records u
                 INNER JOIN tasks t ON t.task_id = u.task_id
                 WHERE t.tenant_id = ",
            );
            qb.push_bind(tenant_id.as_str());
            qb.push(" AND u.workflow_id IN (");
            let mut sep = qb.separated(", ");
            for wf in &wf_ids {
                sep.push_bind(wf);
            }
            sep.push_unseparated(")");
            qb.build().fetch_all(&self.reader_pool).await?
        };

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i64, _>("replayed")? != 0,
                cache_hit: row.try_get::<i64, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i64, _>("fallback_used")? != 0,
                upstream_latency_ms: row.try_get::<i64, _>("upstream_latency_ms")?.max(0) as u64,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }

        Ok(crate::analytics::build_workflow_progress(
            &tasks,
            &usage,
            limit,
            OffsetDateTime::now_utc(),
        ))
    }

    pub(super) async fn set_task_auto_steer_topics_impl(
        &self,
        task_id: TaskId,
        topics: &[String],
    ) -> Result<(), StateError> {
        let json_str = serde_json::to_string(topics)?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tasks SET auto_steer_topics_json = ?1 WHERE task_id = ?2")
            .bind(json_str)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_running_tasks_subscribed_to_topic_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        workflow_id: WorkflowId,
        topic: &str,
        exclude_task_id: Option<TaskId>,
    ) -> Result<Vec<StoredTask>, StateError> {
        let rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, auto_steer_topics_json, parent_task_id,
                    dag_node_key, dag_failure_policy, supervision_restarts
             FROM tasks
             WHERE tenant_id = ?1 AND workflow_id = ?2 AND status = 'running'",
        )
        .bind(tenant_id.as_str())
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::new();
        for r in rows {
            let st = row_to_stored_task(&r)?;
            if exclude_task_id == Some(st.record.id) {
                continue;
            }
            if st.auto_steer_topics.iter().any(|t| t == topic) {
                out.push(st);
            }
        }
        Ok(out)
    }
}
