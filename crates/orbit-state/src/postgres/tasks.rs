//! PostgreSQL `PostgresStore` tasks operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;

impl PostgresStore {
    pub(super) async fn register_agent_impl(&self, spec: &AgentSpec) -> Result<(), StateError> {
        let existing = self.get_agent(spec.agent_id, &spec.version).await?;
        validate_registration(existing.as_ref(), spec)?;
        if existing.is_some() {
            return Ok(());
        }
        let grants_vec: Vec<&CapabilityGrant> = spec.capability_ceiling.grants().collect();
        let grants_json = serde_json::to_string(&grants_vec)?;
        let budget_json = serde_json::to_string(&spec.default_budget)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO agents \
             (agent_id, version, name, runtime, entrypoint, capability_ceiling_json, \
              default_budget_json, checkpoint_schema_version, status, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(spec.agent_id.as_uuid().to_string())
        .bind(&spec.version)
        .bind(&spec.name)
        .bind(&spec.runtime)
        .bind(&spec.entrypoint)
        .bind(grants_json)
        .bind(budget_json)
        .bind(spec.checkpoint_schema_version as i32)
        .bind(agent_status_to_str(spec.status))
        .bind(format_ts(spec.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_agent_impl(
        &self,
        agent_id: AgentId,
        version: &str,
    ) -> Result<Option<AgentSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM agents WHERE agent_id = $1 AND version = $2")
            .bind(agent_id.as_uuid().to_string())
            .bind(version)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_agent).transpose()
    }

    pub(super) async fn get_agents_by_id_impl(
        &self,
        agent_id: AgentId,
    ) -> Result<Vec<AgentSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            sqlx::query("SELECT * FROM agents WHERE agent_id = $1 ORDER BY version ASC LIMIT 500")
                .bind(agent_id.as_uuid().to_string())
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        rows.iter().map(row_to_agent).collect()
    }

    pub(super) async fn list_agents_impl(&self) -> Result<Vec<AgentSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            sqlx::query("SELECT * FROM agents ORDER BY agent_id ASC, version ASC LIMIT 1000")
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        rows.iter().map(row_to_agent).collect()
    }

    pub(super) async fn ensure_workflow_impl(
        &self,
        workflow_id: WorkflowId,
        limits: &BudgetLimits,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) \
             ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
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
        let wf_str = workflow_id.as_uuid().to_string();
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO workflows (workflow_id, tenant_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'active', $5, $5) \
             ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(tenant_id.as_str())
        .bind(serde_json::to_string(limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        let owner: String =
            sqlx::query_scalar("SELECT tenant_id FROM workflows WHERE workflow_id = $1")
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
        let agent = self
            .get_agent(params.agent_id, &params.agent_version)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!(
                    "agent '{}@{}' not registered",
                    params.agent_id, params.agent_version
                ))
            })?;
        validate_task_admission(&agent, &params.requested_caps, params.now)?;

        let mut tx = self.begin_system_tx().await?;
        let wf_str = params.workflow_id.as_uuid().to_string();
        let now_str = format_ts(params.now)?;

        if let Some(existing_row) =
            sqlx::query("SELECT * FROM tasks WHERE workflow_id = $1 AND idempotency_key = $2")
                .bind(&wf_str)
                .bind(params.idempotency_key.as_str())
                .fetch_optional(&mut *tx)
                .await?
        {
            let existing = row_to_stored_task(&existing_row)?;
            if existing.request_digest != params.request_digest {
                tx.commit().await?;
                return Err(StateError::Core(CoreError::IdempotencyConflict {
                    key: params.idempotency_key.clone(),
                }));
            }
            tx.commit().await?;
            return Ok(existing);
        }

        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(serde_json::to_string(&BudgetLimits::default())?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let tid_str = params.task_id.as_uuid().to_string();
        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, taint_state_json, deadline_at, required_tags_json, queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'created', 0, $5, $6, $7, $8, $9, $10, 'live', '{\"level\":\"clean\"}', $11, $12, $13, $13, $13)",
        )
        .bind(&tid_str)
        .bind(&wf_str)
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(params.deadline_at.map(format_ts).transpose()?)
        .bind(serde_json::to_string(&params.required_tags)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        for g in params.requested_caps.grants() {
            let bound_json = if g.bound_params.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&g.bound_params)?)
            };
            sqlx::query(
                "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(g.id.as_uuid().to_string())
            .bind(&tid_str)
            .bind(serde_json::to_string(&g.capability)?)
            .bind(bound_json)
            .bind(format_ts(g.expires_at)?)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(AttemptEpoch::new(0)),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TaskStateChanged,
                detail: json!({ "from": serde_json::Value::Null, "to": "created" }),
            },
        )
        .await?;

        Self::notify_wakeup_tx(&mut tx, "task_queued", Some(params.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("submitted task missing".to_string()))
    }

    pub(super) async fn create_replay_task_impl(
        &self,
        params: CreateReplayTaskParams,
    ) -> Result<StoredTask, StateError> {
        let source = self.get_task(params.source_task_id).await?.ok_or_else(|| {
            StateError::NotFound(format!("source task '{}' not found", params.source_task_id))
        })?;
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_system_tx().await?;
        let tid_str = params.replay_task_id.as_uuid().to_string();
        let input_json = params.input_override.unwrap_or(source.input_json);

        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, source_task_id, fork_after_step, taint_state_json, required_tags_json, \
              queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'queued', 0, $5, $6, $7, $8, $9, $10, $11, $12, $13, '{\"level\":\"clean\"}', $14, $15, $15, $15)",
        )
        .bind(&tid_str)
        .bind(source.record.workflow_id.as_uuid().to_string())
        .bind(source.record.agent_id.as_uuid().to_string())
        .bind(&source.agent_version)
        .bind(&source.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&input_json)?)
        .bind(serde_json::to_string(&source.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(execution_mode_to_str(params.mode))
        .bind(params.source_task_id.as_uuid().to_string())
        .bind(&params.fork_after_step)
        .bind(serde_json::to_string(&source.required_tags)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: source.record.workflow_id,
                task_id: Some(params.replay_task_id),
                attempt_epoch: Some(AttemptEpoch::new(0)),
                execution_mode: params.mode,
                kind: EventKind::ReplayStarted,
                detail: json!({
                    "source_task_id": params.source_task_id,
                    "fork_after_step": params.fork_after_step,
                }),
            },
        )
        .await?;
        Self::notify_wakeup_tx(&mut tx, "task_queued", Some(source.record.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.replay_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("replay task missing".to_string()))
    }

    pub(super) async fn get_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Option<StoredTask>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_stored_task).transpose()
    }

    pub(super) async fn list_tasks_by_state_impl(
        &self,
        state: TaskState,
    ) -> Result<Vec<StoredTask>, StateError> {
        self.list_tasks(Some(state)).await
    }

    pub(super) async fn count_running_tasks_grouped_impl(
        &self,
    ) -> Result<crate::store::RunningTaskCounts, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT tenant_id, workflow_id, agent_id, COUNT(*) AS cnt
             FROM tasks WHERE status = 'running'
             GROUP BY tenant_id, workflow_id, agent_id",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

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
            let workflow_id = WorkflowId::from_uuid(parse_uuid_str(&wf_raw)?);
            let agent_id = AgentId::from_uuid(parse_uuid_str(&agent_raw)?);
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
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT task_id, tenant_id FROM tasks WHERE status = 'queued' ORDER BY queued_at ASC LIMIT 2000",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut map = std::collections::HashMap::with_capacity(rows.len());
        for row in rows {
            let tid = TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?);
            let tenant_id = orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?;
            map.insert(tid, tenant_id);
        }
        Ok(map)
    }

    pub(super) async fn list_tasks_impl(
        &self,
        state: Option<TaskState>,
    ) -> Result<Vec<StoredTask>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = match state {
            Some(s) => {
                sqlx::query(
                    "SELECT * FROM tasks WHERE status = $1 ORDER BY created_at ASC LIMIT 1000",
                )
                .bind(state_to_str(s))
                .fetch_all(&mut *tx)
                .await?
            }
            None => {
                sqlx::query("SELECT * FROM tasks ORDER BY created_at ASC LIMIT 1000")
                    .fetch_all(&mut *tx)
                    .await?
            }
        };
        tx.commit().await?;
        rows.iter().map(row_to_stored_task).collect()
    }

    pub(super) async fn transition_task_impl(
        &self,
        task_id: TaskId,
        trigger: TaskTransitionTrigger,
        presented_epoch: Option<AttemptEpoch>,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task '{task_id}' not found")))?;
        let mut stored = row_to_stored_task(&row)?;

        if let Some(presented) = presented_epoch {
            if let Err(err) = stored.record.attempt_epoch.verify(presented) {
                insert_event_tx(
                    &mut tx,
                    RecordEventParams {
                        ts: now,
                        workflow_id: stored.record.workflow_id,
                        task_id: Some(task_id),
                        attempt_epoch: Some(stored.record.attempt_epoch),
                        execution_mode: stored.execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: json!({
                            "expected": stored.record.attempt_epoch.as_u64(),
                            "presented": presented.as_u64(),
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                return Err(err.into());
            }
        }

        let from_state = stored.record.state;
        stored.record.transition(trigger, now)?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "UPDATE tasks SET status = $1, attempt_epoch = $2, updated_at = $3 WHERE task_id = $4",
        )
        .bind(state_to_str(stored.record.state))
        .bind(stored.record.attempt_epoch.as_u64() as i64)
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(stored.record.attempt_epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: json!({
                    "from": state_to_str(from_state),
                    "to": state_to_str(stored.record.state),
                }),
            },
        )
        .await?;

        if stored.record.state == TaskState::Queued {
            Self::notify_wakeup_tx(&mut tx, "task_queued", Some(stored.record.workflow_id)).await;
        }
        tx.commit().await?;
        Ok(stored.record)
    }

    pub(super) async fn complete_task_fenced_impl(
        &self,
        task_id: TaskId,
        presented_epoch: AttemptEpoch,
        output_json: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("task '{task_id}' not found")))?;
        let mut stored = row_to_stored_task(&row)?;

        if let Err(err) = stored.record.attempt_epoch.verify(presented_epoch) {
            insert_event_tx(
                &mut tx,
                RecordEventParams {
                    ts: now,
                    workflow_id: stored.record.workflow_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(stored.record.attempt_epoch),
                    execution_mode: stored.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: json!({
                        "expected_epoch": stored.record.attempt_epoch,
                        "presented_epoch": presented_epoch,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }
        stored
            .record
            .transition(TaskTransitionTrigger::Completed, now)?;
        let now_str = format_ts(now)?;

        let updated = sqlx::query(
            "UPDATE tasks SET status = 'completed', output_json = $1, completed_at = $2, updated_at = $2 \
             WHERE task_id = $3 AND attempt_epoch = $4 RETURNING task_id",
        )
        .bind(serde_json::to_string(&output_json)?)
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(presented_epoch.as_u64() as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if updated.is_none() {
            tx.rollback().await?;
            return Err(StateError::Core(CoreError::StaleEpoch {
                expected: stored.record.attempt_epoch,
                presented: presented_epoch,
            }));
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(presented_epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: json!({ "from": "running", "to": "completed" }),
            },
        )
        .await?;
        Self::notify_wakeup_tx(&mut tx, "task_completed", Some(stored.record.workflow_id)).await;
        tx.commit().await?;
        Ok(stored.record)
    }

    pub(super) async fn commit_checkpoint_impl(
        &self,
        cp: &CheckpointRecord,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode, tenant_id FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(cp.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task '{}' not found", cp.task_id)))?;
        let current_epoch = AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(cp.attempt_epoch)?;
        let wf_id =
            WorkflowId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("workflow_id")?)?);
        let mode = str_to_execution_mode(&row.try_get::<String, _>("execution_mode")?);
        let tenant_id: String = row.try_get("tenant_id")?;

        let kind_str = serde_json::to_value(cp.kind)?
            .as_str()
            .unwrap_or("step")
            .to_string();
        sqlx::query(
            "INSERT INTO checkpoints \
             (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, \
              payload_digest, request_digest, cost_nano_usd, created_at, tenant_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             ON CONFLICT (task_id, step_key) DO UPDATE SET \
               attempt_epoch = EXCLUDED.attempt_epoch, \
               schema_version = EXCLUDED.schema_version, \
               kind = EXCLUDED.kind, \
               payload_ref_json = EXCLUDED.payload_ref_json, \
               payload_digest = EXCLUDED.payload_digest, \
               request_digest = EXCLUDED.request_digest, \
               cost_nano_usd = EXCLUDED.cost_nano_usd, \
               created_at = EXCLUDED.created_at, \
               tenant_id = EXCLUDED.tenant_id",
        )
        .bind(cp.task_id.as_uuid().to_string())
        .bind(cp.step_key.as_str())
        .bind(cp.attempt_epoch.as_u64() as i64)
        .bind(cp.schema_version as i32)
        .bind(kind_str)
        .bind(serde_json::to_string(&cp.payload_ref)?)
        .bind(cp.payload_digest.as_str())
        .bind(cp.request_digest.as_ref().map(ContentDigest::as_str))
        .bind(cp.cost_nano_usd.as_u64() as i64)
        .bind(format_ts(cp.created_at)?)
        .bind(&tenant_id)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(cp.task_id),
                attempt_epoch: Some(cp.attempt_epoch),
                execution_mode: mode,
                kind: EventKind::CheckpointCommitted,
                detail: json!({
                    "step_key": cp.step_key.as_str(),
                    "digest": cp.payload_digest.as_str(),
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
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM checkpoints WHERE task_id = $1 ORDER BY created_at ASC, step_key ASC LIMIT 2000",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_checkpoint).collect()
    }

    pub(super) async fn begin_effect_impl(
        &self,
        effect: &EffectRecord,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        if let Some(existing) = sqlx::query("SELECT * FROM effects WHERE idempotency_key = $1")
            .bind(effect.idempotency_key.as_str())
            .fetch_optional(&mut *tx)
            .await?
        {
            let rec = row_to_effect(&existing)?;
            if rec.status == EffectStatus::OutcomeUnknown {
                tx.commit().await?;
                return Err(StateError::Core(CoreError::BlindRetryForbidden {
                    effect_id: rec.effect_id,
                }));
            }
            verify_idempotent_lookup(&rec, &effect.request_digest)?;
            tx.commit().await?;
            return Ok(rec);
        }

        let task_row = sqlx::query(
            "SELECT workflow_id, attempt_epoch, execution_mode FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(effect.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task '{}' not found", effect.task_id)))?;
        let current_epoch = AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")? as u64);
        current_epoch.verify(effect.attempt_epoch)?;
        let wf_id = WorkflowId::from_uuid(parse_uuid_str(
            &task_row.try_get::<String, _>("workflow_id")?,
        )?);
        let mode = str_to_execution_mode(&task_row.try_get::<String, _>("execution_mode")?);

        let mut rec = effect.clone();
        if rec.status == EffectStatus::Pending {
            rec.transition(EffectTransition::MarkInFlight, now)?;
        }

        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO effects \
             (effect_id, task_id, attempt_epoch, capability_json, idempotency_key, \
              request_digest, status, receipt_ref_json, resolution_json, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(rec.effect_id.as_uuid().to_string())
        .bind(rec.task_id.as_uuid().to_string())
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(serde_json::to_string(&rec.capability)?)
        .bind(rec.idempotency_key.as_str())
        .bind(rec.request_digest.as_str())
        .bind(effect_status_to_str(rec.status))
        .bind(
            rec.receipt_ref
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            rec.resolution_source
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(rec.task_id),
                attempt_epoch: Some(rec.attempt_epoch),
                execution_mode: mode,
                kind: EventKind::EffectStateChanged,
                detail: json!({
                    "effect_id": rec.effect_id,
                    "status": effect_status_to_str(rec.status),
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(rec)
    }

    pub(super) async fn transition_effect_impl(
        &self,
        effect_id: EffectId,
        presented_epoch: Option<AttemptEpoch>,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM effects WHERE effect_id = $1 FOR UPDATE")
            .bind(effect_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("effect '{effect_id}' not found")))?;
        let mut rec = row_to_effect(&row)?;

        if let Some(presented) = presented_epoch {
            rec.attempt_epoch.verify(presented)?;
        }
        let is_human_resolve = matches!(trigger, EffectTransition::MarkOutcomeUnknown);
        rec.transition(trigger, now)?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "UPDATE effects SET status = $1, receipt_ref_json = $2, resolution_json = $3, updated_at = $4 \
             WHERE effect_id = $5",
        )
        .bind(effect_status_to_str(rec.status))
        .bind(
            rec.receipt_ref
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            rec.resolution_source
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(&now_str)
        .bind(effect_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if is_human_resolve {
            Self::notify_wakeup_tx(&mut tx, "effect_approved", None).await;
        }
        tx.commit().await?;
        Ok(rec)
    }

    pub(super) async fn get_effect_impl(
        &self,
        effect_id: EffectId,
    ) -> Result<Option<EffectRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM effects WHERE effect_id = $1")
            .bind(effect_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_effect).transpose()
    }

    pub(super) async fn list_effects_for_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM effects WHERE task_id = $1 ORDER BY updated_at ASC LIMIT 1000",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_effect).collect()
    }

    pub(super) async fn list_events_for_task_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<EventRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            sqlx::query("SELECT * FROM events WHERE task_id = $1 ORDER BY seq_id ASC LIMIT 2000")
                .bind(task_id.as_uuid().to_string())
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        rows.iter().map(row_to_event).collect()
    }

    pub(super) async fn task_has_inflight_effect_impl(
        &self,
        task_id: TaskId,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = $1 AND status = 'in_flight'",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count > 0)
    }

    pub(super) async fn preempt_task_impl(
        &self,
        task_id: TaskId,
        expected_epoch: AttemptEpoch,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<TaskRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let tid_str = task_id.as_uuid().to_string();

        let inflight: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = $1 AND status = 'in_flight'",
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
             FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(&tid_str)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let mut rec = TaskRecord {
            id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
            workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                &row.try_get::<String, _>("workflow_id")?,
            )?),
            agent_id: AgentId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("agent_id")?)?),
            state: serde_json::from_str(&serde_json::to_string(
                &row.try_get::<String, _>("status")?,
            )?)?,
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
            "UPDATE tasks SET status = $1, attempt_epoch = $2, updated_at = $3
             WHERE task_id = $4",
        )
        .bind(state_to_str(rec.state))
        .bind(rec.attempt_epoch.as_u64() as i64)
        .bind(format_ts(now)?)
        .bind(&tid_str)
        .execute(&mut *tx)
        .await?;

        let detail = serde_json::json!({
            "from": "running",
            "to": "queued",
            "attempt_epoch": rec.attempt_epoch.as_u64(),
            "reason": reason,
        });
        insert_event_tx(
            &mut tx,
            RecordEventParams {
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
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM capability_grants WHERE task_id = $1")
            .bind(task_id.as_uuid().to_string())
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let mut set = CapabilitySet::new();
        for r in rows {
            let revoked = r.try_get::<Option<String>, _>("revoked_at")?.is_some();
            let bound_json = r
                .try_get::<Option<String>, _>("bound_params_json")
                .ok()
                .flatten();
            let bound_params = match bound_json {
                Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
                _ => std::collections::BTreeMap::new(),
            };
            set.insert(CapabilityGrant {
                id: GrantId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("grant_id")?)?),
                capability: serde_json::from_str(&r.try_get::<String, _>("capability_json")?)?,
                expires_at: parse_ts(&r.try_get::<String, _>("expires_at")?)?,
                revoked,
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
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE capability_grants SET revoked_at = $1 WHERE task_id = $2 AND grant_id = $3",
        )
        .bind(format_ts(now)?)
        .bind(task_id.as_uuid().to_string())
        .bind(grant_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_workflow_limits_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<BudgetLimits>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT budget_limits_json FROM workflows WHERE workflow_id = $1")
            .bind(workflow_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            serde_json::from_str(&r.try_get::<String, _>("budget_limits_json")?)
                .map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn update_task_taint_impl(
        &self,
        task_id: TaskId,
        taint: &TaintState,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE tasks SET taint_state_json = $1, updated_at = $2 WHERE task_id = $3")
            .bind(serde_json::to_string(taint)?)
            .bind(format_ts(now)?)
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn set_task_traceparent_impl(
        &self,
        task_id: TaskId,
        traceparent: Option<String>,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE tasks SET traceparent = $1 WHERE task_id = $2")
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
        let mut tx = self.begin_system_tx().await?;
        let task_row = sqlx::query(
            "SELECT attempt_epoch, budget_usage_json, tenant_id FROM tasks WHERE task_id = $1 FOR UPDATE",
        )
        .bind(params.task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;

        let current_epoch =
            AttemptEpoch::new(task_row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64);
        current_epoch.verify(params.attempt_epoch)?;

        let prev_usage_str: String = task_row.try_get("budget_usage_json")?;
        let prev_usage: BudgetDelta = serde_json::from_str(&prev_usage_str)?;
        let next_usage = prev_usage.checked_add(params.actual_delta)?;
        let ts_str = format_ts(params.ts)?;

        sqlx::query(
            "UPDATE tasks SET budget_usage_json = $1, updated_at = $2 \
             WHERE task_id = $3 AND attempt_epoch = $4",
        )
        .bind(serde_json::to_string(&next_usage)?)
        .bind(&ts_str)
        .bind(params.task_id.as_uuid().to_string())
        .bind(current_epoch.as_u64() as i64)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM budget_reservations WHERE reservation_id = $1")
            .bind(params.reservation_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

        let u = params.usage;
        let src_str = serde_json::to_value(u.usage_source)?
            .as_str()
            .unwrap_or("measured")
            .to_string();
        sqlx::query(
            "INSERT INTO usage_records \
             (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider, target_name, \
              usage_source, input_tokens, output_tokens, cost_nano_usd, replayed, kernel_overhead_us, \
              upstream_latency_ms, cache_hit, fallback_used, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(u.record_id.to_string())
        .bind(u.workflow_id.as_uuid().to_string())
        .bind(u.task_id.as_uuid().to_string())
        .bind(u.attempt_epoch.as_u64() as i64)
        .bind(&u.operation_kind)
        .bind(&u.provider)
        .bind(&u.target_name)
        .bind(src_str)
        .bind(u.input_tokens as i64)
        .bind(u.output_tokens as i64)
        .bind(u.cost_nano_usd.as_u64() as i64)
        .bind(i32::from(u.replayed))
        .bind(u.kernel_overhead_us as i64)
        .bind(u.upstream_latency_ms as i64)
        .bind(i32::from(u.cache_hit))
        .bind(i32::from(u.fallback_used))
        .bind(format_ts(u.created_at)?)
        .execute(&mut *tx)
        .await?;

        if let Some(cp) = params.checkpoint {
            let cp_tenant_id: String = task_row
                .try_get::<String, _>("tenant_id")
                .unwrap_or_else(|_| "default".to_string());
            let kind_str = serde_json::to_value(cp.kind)?
                .as_str()
                .unwrap_or("llm_response")
                .to_string();
            sqlx::query(
                "INSERT INTO checkpoints \
                 (task_id, step_key, attempt_epoch, schema_version, kind, payload_ref_json, \
                  payload_digest, request_digest, cost_nano_usd, created_at, tenant_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
                 ON CONFLICT (task_id, step_key) DO UPDATE SET \
                   attempt_epoch = EXCLUDED.attempt_epoch, \
                   payload_ref_json = EXCLUDED.payload_ref_json, \
                   payload_digest = EXCLUDED.payload_digest, \
                   request_digest = EXCLUDED.request_digest, \
                   cost_nano_usd = EXCLUDED.cost_nano_usd, \
                   created_at = EXCLUDED.created_at, \
                   tenant_id = EXCLUDED.tenant_id \
                 WHERE checkpoints.attempt_epoch <= EXCLUDED.attempt_epoch",
            )
            .bind(cp.task_id.as_uuid().to_string())
            .bind(cp.step_key.as_str())
            .bind(cp.attempt_epoch.as_u64() as i64)
            .bind(cp.schema_version as i32)
            .bind(kind_str)
            .bind(serde_json::to_string(&cp.payload_ref)?)
            .bind(cp.payload_digest.as_str())
            .bind(cp.request_digest.as_ref().map(ContentDigest::as_str))
            .bind(cp.cost_nano_usd.as_u64() as i64)
            .bind(format_ts(cp.created_at)?)
            .bind(&cp_tenant_id)
            .execute(&mut *tx)
            .await?;

            insert_event_tx(
                &mut tx,
                RecordEventParams {
                    ts: params.ts,
                    workflow_id: params.workflow_id,
                    task_id: Some(cp.task_id),
                    attempt_epoch: Some(cp.attempt_epoch),
                    execution_mode: params.execution_mode,
                    kind: EventKind::CheckpointCommitted,
                    detail: json!({
                        "step_key": cp.step_key,
                        "schema_version": cp.schema_version,
                        "digest": cp.payload_digest,
                    }),
                },
            )
            .await?;
        }

        for th in params.thresholds {
            insert_event_tx(
                &mut tx,
                RecordEventParams {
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

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: params.execution_mode,
                kind: EventKind::BudgetSettled,
                detail: json!({
                    "reservation_id": params.reservation_id,
                    "refunded_nano_usd": params.refunded_nano_usd,
                    "actual_cost_nano_usd": params.actual_delta.cost_nano_usd.as_u64(),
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
        let node_keys: Vec<String> = params.nodes.iter().map(|n| n.node_key.clone()).collect();
        let mut edges = Vec::new();
        for n in &params.nodes {
            for dep in &n.depends_on {
                edges.push((dep.clone(), n.node_key.clone()));
            }
        }
        validate_dag(&node_keys, &edges)?;

        let wf_str = params.workflow_id.as_uuid().to_string();
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO workflows (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4) ON CONFLICT (workflow_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(serde_json::to_string(&BudgetLimits::default())?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let mut task_ids_by_node = BTreeMap::new();
        let mut root_task_ids = Vec::new();
        let mut waiting_task_ids = Vec::new();

        for n in &params.nodes {
            task_ids_by_node.insert(n.node_key.clone(), n.task_id);
            let status = if n.depends_on.is_empty() {
                root_task_ids.push(n.task_id);
                "queued"
            } else {
                waiting_task_ids.push(n.task_id);
                "waiting_sync"
            };
            sqlx::query(
                "INSERT INTO tasks \
                 (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
                  idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
                  execution_mode, taint_state_json, traceparent, deadline_at, required_tags_json, \
                  dag_node_key, dag_failure_policy, queued_at, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, 0, $6, $7, $8, $9, $10, $11, 'live', '{\"level\":\"clean\"}', $12, $13, $14, $15, $16, $17, $17, $17)",
            )
            .bind(n.task_id.as_uuid().to_string())
            .bind(&wf_str)
            .bind(n.agent_id.as_uuid().to_string())
            .bind(&n.agent_version)
            .bind(status)
            .bind(&n.priority)
            .bind(n.idempotency_key.as_str())
            .bind(n.request_digest.as_str())
            .bind(serde_json::to_string(&n.input_json)?)
            .bind(serde_json::to_string(&n.budget_limits)?)
            .bind(serde_json::to_string(&BudgetDelta::default())?)
            .bind(&params.traceparent)
            .bind(n.deadline_at.map(format_ts).transpose()?)
            .bind(serde_json::to_string(&n.required_tags)?)
            .bind(&n.node_key)
            .bind(dag_failure_to_str(params.failure_policy))
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;

            let tid_str = n.task_id.as_uuid().to_string();
            for g in n.requested_caps.grants() {
                let bound_json = if g.bound_params.is_empty() {
                    None
                } else {
                    Some(serde_json::to_string(&g.bound_params)?)
                };
                sqlx::query(
                    "INSERT INTO capability_grants (grant_id, task_id, capability_json, bound_params_json, expires_at, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(g.id.as_uuid().to_string())
                .bind(&tid_str)
                .bind(serde_json::to_string(&g.capability)?)
                .bind(bound_json)
                .bind(format_ts(g.expires_at)?)
                .bind(&now_str)
                .execute(&mut *tx)
                .await?;
            }
        }

        for n in &params.nodes {
            for dep_key in &n.depends_on {
                let dep_id = task_ids_by_node[dep_key];
                sqlx::query(
                    "INSERT INTO task_dependencies (workflow_id, task_id, depends_on_task_id) \
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                )
                .bind(&wf_str)
                .bind(n.task_id.as_uuid().to_string())
                .bind(dep_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            }
        }

        Self::notify_wakeup_tx(&mut tx, "dag_submitted", Some(params.workflow_id)).await;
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
        let mut tx = self.begin_system_tx().await?;
        let parent_row = sqlx::query("SELECT * FROM tasks WHERE task_id = $1 FOR UPDATE")
            .bind(params.parent_task_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!("parent task '{}' not found", params.parent_task_id))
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

        if let Err(err) = parent.record.attempt_epoch.verify(params.parent_epoch) {
            insert_event_tx(
                &mut tx,
                RecordEventParams {
                    ts: params.now,
                    workflow_id: parent.record.workflow_id,
                    task_id: Some(parent.record.id),
                    attempt_epoch: Some(parent.record.attempt_epoch),
                    execution_mode: parent.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: json!({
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
        if let Some(existing_row) = sqlx::query(
            "SELECT * FROM tasks WHERE workflow_id = $1 AND idempotency_key = $2 LIMIT 1",
        )
        .bind(parent.record.workflow_id.as_uuid().to_string())
        .bind(params.idempotency_key.as_str())
        .fetch_optional(&mut *tx)
        .await?
        {
            let existing = row_to_stored_task(&existing_row)?;
            if existing.request_digest != params.request_digest {
                return Err(CoreError::IdempotencyConflict {
                    key: params.idempotency_key,
                }
                .into());
            }
            tx.commit().await?;
            return Ok(existing);
        }

        // Query capability_grants on `&mut *tx` (never `&self.pool` while holding FOR UPDATE)
        let grant_rows = sqlx::query(
            "SELECT grant_id, capability_json, bound_params_json, expires_at, revoked_at \
             FROM capability_grants WHERE task_id = $1 ORDER BY created_at ASC",
        )
        .bind(parent.record.id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let mut parent_caps = CapabilitySet::new();
        for r in grant_rows {
            let gid = GrantId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("grant_id")?)?);
            let cap: orbit_core::Capability =
                serde_json::from_str(&r.try_get::<String, _>("capability_json")?)?;
            let bound_json: Option<String> = r.try_get("bound_params_json")?;
            let bound_params = match bound_json {
                Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
                _ => std::collections::BTreeMap::new(),
            };
            let exp = parse_ts(&r.try_get::<String, _>("expires_at")?)?;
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

        let agent_row =
            sqlx::query("SELECT * FROM agents WHERE agent_id = $1 AND version = $2 LIMIT 1")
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

        let now_str = format_ts(params.now)?;
        let child_id_str = params.child_task_id.as_uuid().to_string();
        sqlx::query(
            "INSERT INTO tasks \
             (task_id, workflow_id, agent_id, agent_version, status, attempt_epoch, priority, \
              idempotency_key, request_digest, input_json, budget_limits_json, budget_usage_json, \
              execution_mode, taint_state_json, traceparent, deadline_at, required_tags_json, \
              parent_task_id, queued_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'queued', 0, $5, $6, $7, $8, $9, $10, 'live', $11, $12, $13, $14, $15, $16, $16, $16)",
        )
        .bind(&child_id_str)
        .bind(parent.record.workflow_id.as_uuid().to_string())
        .bind(params.agent_id.as_uuid().to_string())
        .bind(&params.agent_version)
        .bind(&params.priority)
        .bind(params.idempotency_key.as_str())
        .bind(params.request_digest.as_str())
        .bind(serde_json::to_string(&params.input_json)?)
        .bind(serde_json::to_string(&params.budget_limits)?)
        .bind(serde_json::to_string(&BudgetDelta::default())?)
        .bind(serde_json::to_string(&parent.taint_state)?)
        .bind(&params.traceparent)
        .bind(params.deadline_at.map(format_ts).transpose()?)
        .bind(serde_json::to_string(&params.required_tags)?)
        .bind(params.parent_task_id.as_uuid().to_string())
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        for g in child_caps.grants() {
            let bound_json = if g.bound_params.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&g.bound_params)?)
            };
            sqlx::query(
                "INSERT INTO capability_grants \
                 (grant_id, task_id, capability_json, bound_params_json, expires_at, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(g.id.as_uuid().to_string())
            .bind(&child_id_str)
            .bind(serde_json::to_string(&g.capability)?)
            .bind(bound_json)
            .bind(format_ts(g.expires_at)?)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        }

        Self::notify_wakeup_tx(&mut tx, "child_spawned", Some(parent.record.workflow_id)).await;
        tx.commit().await?;

        self.get_task(params.child_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("child task missing".to_string()))
    }

    pub(super) async fn get_workflow_summary_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<WorkflowSummaryData>, StateError> {
        let wf_str = workflow_id.as_uuid().to_string();
        let mut tx = self.begin_system_tx().await?;
        let wf_row =
            sqlx::query("SELECT supervision_policy_json FROM workflows WHERE workflow_id = $1")
                .bind(&wf_str)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(wf_row) = wf_row else {
            return Ok(None);
        };
        let supervision_policy: SupervisionPolicy =
            serde_json::from_str(&wf_row.try_get::<String, _>("supervision_policy_json")?)?;

        let task_rows = sqlx::query(
            "SELECT * FROM tasks WHERE workflow_id = $1 ORDER BY created_at ASC LIMIT 2000",
        )
        .bind(&wf_str)
        .fetch_all(&mut *tx)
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
            "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE workflow_id = $1 LIMIT 5000",
        )
        .bind(&wf_str)
        .fetch_all(&mut *tx)
        .await?;
        let mut dependencies = Vec::with_capacity(dep_rows.len());
        for d in dep_rows {
            dependencies.push(DagEdge {
                task_id: TaskId::from_uuid(parse_uuid_str(&d.try_get::<String, _>("task_id")?)?),
                depends_on_task_id: TaskId::from_uuid(parse_uuid_str(
                    &d.try_get::<String, _>("depends_on_task_id")?,
                )?),
            });
        }

        let barrier_rows = sqlx::query(
            "SELECT * FROM barriers WHERE workflow_id = $1 ORDER BY created_at ASC LIMIT 500",
        )
        .bind(&wf_str)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let barriers: Vec<StoredBarrier> = barrier_rows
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
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT t.dag_node_key, t.task_id, t.output_json \
             FROM task_dependencies d \
             JOIN tasks t ON t.task_id = d.depends_on_task_id \
             WHERE d.task_id = $1",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut map = serde_json::Map::new();
        for r in rows {
            let key = r
                .try_get::<Option<String>, _>("dag_node_key")?
                .unwrap_or(r.try_get::<String, _>("task_id")?);
            let out: serde_json::Value = r
                .try_get::<Option<String>, _>("output_json")?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or(serde_json::Value::Null);
            map.insert(key, out);
        }
        Ok(serde_json::Value::Object(map))
    }

    pub(super) async fn workflow_outcome_unknown_effect_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<EffectId>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT e.effect_id FROM effects e \
             JOIN tasks t ON t.task_id = e.task_id \
             WHERE t.workflow_id = $1 AND e.status = 'outcome_unknown' \
             LIMIT 1",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|r| parse_uuid_str(&r.try_get::<String, _>("effect_id")?).map(EffectId::from_uuid))
            .transpose()
    }

    pub(super) async fn list_workflow_progress_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: usize,
    ) -> Result<Vec<crate::store::WorkflowProgressRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let bounded_limit = limit.clamp(1, 500) as i64;
        let task_rows = sqlx::query(
            "SELECT t.task_id, t.workflow_id, t.agent_id, t.status, t.attempt_epoch, \
                    t.created_at, t.updated_at, \
                    (SELECT c.step_key FROM checkpoints c WHERE c.task_id = t.task_id \
                     ORDER BY c.created_at DESC LIMIT 1) AS latest_step \
             FROM tasks t WHERE t.tenant_id = $1 ORDER BY t.updated_at DESC LIMIT $2",
        )
        .bind(tenant_id.as_str())
        .bind(bounded_limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut tasks = Vec::with_capacity(task_rows.len());
        let mut task_id_strs = Vec::with_capacity(task_rows.len());
        for row in &task_rows {
            let tid_str: String = row.try_get("task_id")?;
            task_id_strs.push(tid_str.clone());
            tasks.push(crate::analytics::RawTaskRow {
                task_id: TaskId::from_uuid(parse_uuid_str(&tid_str)?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                agent_id: AgentId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("agent_id")?,
                )?),
                state: str_to_state(&row.try_get::<String, _>("status")?)?,
                attempt_epoch: AttemptEpoch::new(
                    row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64
                ),
                worker_id: None,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
                updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
                latest_step: row.try_get("latest_step")?,
            });
        }

        let usage_rows = if task_id_strs.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name, \
                        u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd, \
                        u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at \
                 FROM usage_records u \
                 WHERE u.task_id = ANY($1)",
            )
            .bind(&task_id_strs)
            .fetch_all(&mut *tx)
            .await?
        };
        tx.commit().await?;

        let mut usage = Vec::with_capacity(usage_rows.len());
        for row in &usage_rows {
            let src = match row.try_get::<String, _>("usage_source")?.as_str() {
                "measured" => orbit_core::UsageSource::Measured,
                _ => orbit_core::UsageSource::Estimated,
            };
            usage.push(crate::analytics::RawUsageRow {
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &row.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
                operation_kind: row.try_get("operation_kind")?,
                provider: row.try_get("provider")?,
                target_name: row.try_get("target_name")?,
                usage_source: src,
                input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
                output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
                cost_nano_usd: row.try_get::<i64, _>("cost_nano_usd")?.max(0) as u64,
                replayed: row.try_get::<i32, _>("replayed")? != 0,
                cache_hit: row.try_get::<i32, _>("cache_hit")? != 0,
                fallback_used: row.try_get::<i32, _>("fallback_used")? != 0,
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
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE tasks SET auto_steer_topics_json = $1 WHERE task_id = $2")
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
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT * FROM tasks WHERE tenant_id = $1 AND workflow_id = $2 AND status = 'running'",
        )
        .bind(tenant_id.as_str())
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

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
