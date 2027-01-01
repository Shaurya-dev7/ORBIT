//! SQLite `SqliteStore` coord operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl SqliteStore {
    pub(super) async fn upsert_worker_impl(
        &self,
        worker_id: Uuid,
        runtime: &str,
        pid: u32,
        status: &str,
        capabilities_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(now)?;
        let tags_json = serde_json::to_string(capabilities_tags)?;
        sqlx::query(
            "INSERT INTO workers (worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(worker_id) DO UPDATE SET
                runtime = excluded.runtime,
                pid = excluded.pid,
                status = excluded.status,
                capabilities_tags_json = excluded.capabilities_tags_json,
                last_heartbeat_at = excluded.last_heartbeat_at",
        )
        .bind(worker_id.to_string())
        .bind(runtime)
        .bind(i64::from(pid))
        .bind(status)
        .bind(tags_json)
        .bind(&ts_str)
        .bind(&ts_str)
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    pub(super) async fn heartbeat_worker_impl(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(now)?;
        sqlx::query("UPDATE workers SET last_heartbeat_at = ?1 WHERE worker_id = ?2")
            .bind(ts_str)
            .bind(worker_id.to_string())
            .execute(&self.writer_pool)
            .await?;
        Ok(())
    }

    pub(super) async fn list_workers_impl(&self) -> Result<Vec<StoredWorker>, StateError> {
        let rows = sqlx::query(
            "SELECT worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                    is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             FROM workers ORDER BY registered_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let wid = parse_uuid(row.try_get("worker_id")?)?;
            let runtime: String = row.try_get("runtime")?;
            let pid: i64 = row.try_get("pid")?;
            let status: String = row.try_get("status")?;
            let tags_str: String = row.try_get("capabilities_tags_json")?;
            let hb: String = row.try_get("last_heartbeat_at")?;
            let reg: String = row.try_get("registered_at")?;
            let is_remote: i64 = row.try_get("is_remote").unwrap_or(0);
            let hostname: Option<String> = row.try_get("hostname").unwrap_or(None);
            let labels_str: String = row
                .try_get("labels_json")
                .unwrap_or_else(|_| "{}".to_string());
            let max_concurrency: i64 = row.try_get("max_concurrency").unwrap_or(1);
            let active_tasks: i64 = row.try_get("active_tasks").unwrap_or(0);
            let cpu_load_pct: Option<f64> = row.try_get("cpu_load_pct").unwrap_or(None);
            let memory_rss_bytes: Option<i64> = row.try_get("memory_rss_bytes").unwrap_or(None);
            let draining: i64 = row.try_get("draining").unwrap_or(0);
            out.push(StoredWorker {
                worker_id: wid,
                runtime,
                pid: pid as u32,
                status,
                capabilities_tags: serde_json::from_str(&tags_str)?,
                last_heartbeat_at: parse_ts(&hb)?,
                registered_at: parse_ts(&reg)?,
                is_remote: is_remote != 0,
                hostname,
                labels: serde_json::from_str(&labels_str).unwrap_or_default(),
                max_concurrency: max_concurrency.max(1) as u32,
                active_tasks: active_tasks.max(0) as u32,
                cpu_load_pct: cpu_load_pct.map(|v| v as f32),
                memory_rss_bytes: memory_rss_bytes.and_then(|v| u64::try_from(v).ok()),
                draining: draining != 0,
            });
        }
        Ok(out)
    }

    pub(super) async fn upsert_worker_full_impl(
        &self,
        params: &crate::store::WorkerRegistrationParams,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(params.now)?;
        let tags_json = serde_json::to_string(&params.capabilities_tags)?;
        let labels_json = serde_json::to_string(&params.labels)?;
        let cpu_f64: Option<f64> = params.cpu_load_pct.map(f64::from);
        let mem_i64: Option<i64> = params.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "INSERT INTO workers (
                worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(worker_id) DO UPDATE SET
                runtime = excluded.runtime,
                pid = excluded.pid,
                status = excluded.status,
                capabilities_tags_json = excluded.capabilities_tags_json,
                last_heartbeat_at = excluded.last_heartbeat_at,
                is_remote = excluded.is_remote,
                hostname = excluded.hostname,
                labels_json = excluded.labels_json,
                max_concurrency = excluded.max_concurrency,
                active_tasks = excluded.active_tasks,
                cpu_load_pct = excluded.cpu_load_pct,
                memory_rss_bytes = excluded.memory_rss_bytes,
                draining = excluded.draining",
        )
        .bind(params.worker_id.to_string())
        .bind(&params.runtime)
        .bind(i64::from(params.pid))
        .bind(&params.status)
        .bind(tags_json)
        .bind(&ts_str)
        .bind(&ts_str)
        .bind(i64::from(params.is_remote))
        .bind(&params.hostname)
        .bind(labels_json)
        .bind(i64::from(params.max_concurrency.max(1)))
        .bind(i64::from(params.active_tasks))
        .bind(cpu_f64)
        .bind(mem_i64)
        .bind(i64::from(params.draining))
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    pub(super) async fn update_worker_heartbeat_impl(
        &self,
        worker_id: Uuid,
        telemetry: &crate::store::WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(now)?;
        let cpu_f64: Option<f64> = telemetry.cpu_load_pct.map(f64::from);
        let mem_i64: Option<i64> = telemetry.memory_rss_bytes.map(|v| v as i64);
        sqlx::query(
            "UPDATE workers
             SET last_heartbeat_at = ?1, active_tasks = ?2, cpu_load_pct = ?3, memory_rss_bytes = ?4
             WHERE worker_id = ?5",
        )
        .bind(ts_str)
        .bind(i64::from(telemetry.active_tasks))
        .bind(cpu_f64)
        .bind(mem_i64)
        .bind(worker_id.to_string())
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    pub(super) async fn set_worker_draining_impl(
        &self,
        worker_id: Uuid,
        draining: bool,
        now: OffsetDateTime,
    ) -> Result<StoredWorker, StateError> {
        let wid_str = worker_id.to_string();
        let res = sqlx::query("UPDATE workers SET draining = ?1 WHERE worker_id = ?2")
            .bind(i64::from(draining))
            .bind(&wid_str)
            .execute(&self.writer_pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "worker {worker_id} not found"
            )));
        }
        let detail = serde_json::json!({ "worker_id": wid_str, "draining": draining });
        let mut tx = self.begin_immediate().await?;
        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkerDraining,
                detail,
            },
        )
        .await?;
        tx.commit().await?;

        self.list_workers()
            .await?
            .into_iter()
            .find(|w| w.worker_id == worker_id)
            .ok_or_else(|| StateError::NotFound(format!("worker {worker_id} not found")))
    }

    pub(super) async fn create_barrier_impl(
        &self,
        params: CreateBarrierParams,
    ) -> Result<StoredBarrier, StateError> {
        let mut tx = self.begin_immediate().await?;

        let owner_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1",
        )
        .bind(params.owner_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::NotFound(format!("owner task {} not found", params.owner_task_id))
        })?;
        let owner = row_to_stored_task(&owner_row)?;

        if let Some(ref bkey) = params.barrier_key {
            let existing = sqlx::query(
                "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                        quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
                 FROM barriers WHERE owner_task_id = ?1 AND barrier_key = ?2 LIMIT 1",
            )
            .bind(params.owner_task_id.as_uuid().to_string())
            .bind(bkey)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                let stored = row_to_barrier(&row)?;
                tx.commit().await?;
                return Ok(stored);
            }
        }

        if owner.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: owner.record.state,
                to: TaskState::WaitingSync,
                reason: "barrier creation requires owner task to be RUNNING".to_string(),
            }
            .into());
        }
        if let Err(err) = owner.record.verify_epoch(params.owner_epoch) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: owner.record.workflow_id,
                    task_id: Some(owner.record.id),
                    attempt_epoch: Some(owner.record.attempt_epoch),
                    execution_mode: owner.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": owner.record.attempt_epoch,
                        "presented_epoch": params.owner_epoch,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        let spec = BarrierSpec {
            barrier_id: params.barrier_id,
            workflow_id: owner.record.workflow_id,
            owner_task_id: owner.record.id,
            watched_task_ids: params.watched_task_ids.clone(),
            quorum_count: params.quorum_count,
            on_timeout: params.on_timeout,
            timeout_at: params.timeout_at,
        };
        spec.validate()?;

        let mut states = HashMap::new();
        let mut outputs = HashMap::new();
        for &wtid in &spec.watched_task_ids {
            let row = sqlx::query("SELECT status, output_json FROM tasks WHERE task_id = ?1")
                .bind(wtid.as_uuid().to_string())
                .fetch_optional(&mut *tx)
                .await?;
            if let Some(r) = row {
                let st: TaskState = enum_from_wire(&r.try_get::<String, _>("status")?)?;
                states.insert(wtid, st);
                let out_str: Option<String> = r.try_get("output_json")?;
                if let Some(os) = out_str {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&os) {
                        outputs.insert(wtid, v);
                    }
                }
            }
        }

        let decision = evaluate_barrier(&spec, &states, params.now);
        let ts_str = fmt_ts(params.now)?;
        let watched_uuids: Vec<Uuid> = spec.watched_task_ids.iter().map(|t| t.as_uuid()).collect();
        let watched_json = serde_json::to_string(&watched_uuids)?;
        let timeout_str = spec.timeout_at.map(fmt_ts).transpose()?;

        let (status, result_json, resolved_at, ev_opt) = match decision {
            BarrierDecision::Waiting => (BarrierStatus::Waiting, None, None, None),
            BarrierDecision::Satisfied {
                completed_ids,
                failed_ids,
            } => {
                let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                    .iter()
                    .map(|id| {
                        (
                            id.to_string(),
                            outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                        )
                    })
                    .collect();
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "satisfied",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "completed": completed_map,
                });
                (
                    BarrierStatus::Satisfied,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierSatisfied),
                )
            }
            BarrierDecision::TimedOutProceed {
                completed_ids,
                failed_ids,
            } => {
                let completed_map: BTreeMap<String, serde_json::Value> = completed_ids
                    .iter()
                    .map(|id| {
                        (
                            id.to_string(),
                            outputs.get(id).cloned().unwrap_or(serde_json::Value::Null),
                        )
                    })
                    .collect();
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "timed_out",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "completed": completed_map,
                });
                (
                    BarrierStatus::TimedOut,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierTimedOut),
                )
            }
            BarrierDecision::Failed {
                completed_ids,
                failed_ids,
                reason,
            } => {
                let res = serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "status": "failed",
                    "completed_ids": completed_ids,
                    "failed_ids": failed_ids,
                    "reason": reason,
                });
                (
                    BarrierStatus::Failed,
                    Some(res),
                    Some(params.now),
                    Some(EventKind::BarrierTimedOut),
                )
            }
        };

        let status_str = enum_to_wire(&status)?;
        let res_str = result_json
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let resolved_str = resolved_at.map(fmt_ts).transpose()?;

        sqlx::query(
            "INSERT INTO barriers (barrier_id, workflow_id, owner_task_id, barrier_key,
                                   watched_task_ids_json, quorum_count, on_timeout, timeout_at,
                                   status, result_json, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )
        .bind(spec.barrier_id.as_uuid().to_string())
        .bind(spec.workflow_id.as_uuid().to_string())
        .bind(spec.owner_task_id.as_uuid().to_string())
        .bind(params.barrier_key.as_deref())
        .bind(watched_json)
        .bind(i64::from(spec.quorum_count))
        .bind(spec.on_timeout.as_str())
        .bind(timeout_str.as_deref())
        .bind(status_str)
        .bind(res_str.as_deref())
        .bind(&ts_str)
        .bind(resolved_str.as_deref())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: spec.workflow_id,
                task_id: Some(spec.owner_task_id),
                attempt_epoch: Some(owner.record.attempt_epoch),
                execution_mode: owner.execution_mode,
                kind: EventKind::BarrierCreated,
                detail: serde_json::json!({
                    "barrier_id": spec.barrier_id,
                    "barrier_key": params.barrier_key,
                    "watched_count": spec.watched_task_ids.len(),
                    "quorum_count": spec.quorum_count,
                }),
            },
        )
        .await?;

        if let Some(ev_kind) = ev_opt {
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: spec.workflow_id,
                    task_id: Some(spec.owner_task_id),
                    attempt_epoch: Some(owner.record.attempt_epoch),
                    execution_mode: owner.execution_mode,
                    kind: ev_kind,
                    detail: result_json.clone().unwrap_or(serde_json::Value::Null),
                },
            )
            .await?;
        }

        if status == BarrierStatus::Waiting {
            transition_task_in_tx(
                &mut tx,
                spec.owner_task_id,
                TaskTransitionTrigger::BlockedOnSync {
                    reason: format!("waiting on barrier {}", spec.barrier_id),
                },
                Some(params.owner_epoch),
                params.now,
            )
            .await?;
        }

        tx.commit().await?;
        Ok(StoredBarrier {
            barrier_id: spec.barrier_id,
            workflow_id: spec.workflow_id,
            owner_task_id: spec.owner_task_id,
            barrier_key: params.barrier_key,
            watched_task_ids: spec.watched_task_ids,
            quorum_count: spec.quorum_count,
            on_timeout: spec.on_timeout,
            timeout_at: spec.timeout_at,
            status,
            result_json,
            created_at: params.now,
            resolved_at,
        })
    }

    pub(super) async fn get_barrier_impl(
        &self,
        barrier_id: BarrierId,
    ) -> Result<Option<StoredBarrier>, StateError> {
        let row = sqlx::query(
            "SELECT barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json,
                    quorum_count, on_timeout, timeout_at, status, result_json, created_at, resolved_at
             FROM barriers WHERE barrier_id = ?1",
        )
        .bind(barrier_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_barrier).transpose()
    }

    pub(super) async fn get_barrier_results_for_task_impl(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let rows = sqlx::query(
            "SELECT barrier_id, barrier_key, status, result_json
             FROM barriers WHERE owner_task_id = ?1 AND status != 'waiting'
             ORDER BY created_at ASC
             LIMIT 1000",
        )
        .bind(owner_task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;

        let mut map = serde_json::Map::new();
        for r in rows {
            let bid: String = r.try_get("barrier_id")?;
            let bkey: Option<String> = r.try_get("barrier_key")?;
            let res_str: Option<String> = r.try_get("result_json")?;
            let key = bkey.unwrap_or(bid);
            let val = match res_str {
                Some(s) => serde_json::from_str(&s).unwrap_or(serde_json::Value::Null),
                None => serde_json::Value::Null,
            };
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    pub(super) async fn read_shared_state_impl(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError> {
        let (_ns, _read_cap, _write_cap) =
            validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;

        let row_opt = if let Some(ref tid) = params.tenant_id {
            sqlx::query(
                "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                        payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at
                 FROM shared_state
                 WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3 AND tenant_id = ?4",
            )
            .bind(params.scope.as_str())
            .bind(&params.scope_id)
            .bind(&params.key)
            .bind(tid.as_str())
            .fetch_optional(&self.reader_pool)
            .await?
        } else {
            sqlx::query(
                "SELECT scope_kind, scope_id, state_key, version, acl_json, conflict_policy,
                        payload_ref_json, taint_state_json, expires_at, updated_by_task_id, updated_at
                 FROM shared_state
                 WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
            )
            .bind(params.scope.as_str())
            .bind(&params.scope_id)
            .bind(&params.key)
            .fetch_optional(&self.reader_pool)
            .await?
        };

        let mut reader_principals: Vec<String> = params.caller.principals.clone();
        let mut caller_task: Option<StoredTask> = None;
        if let Some(tid) = params.caller.task_id {
            let task = self
                .get_task(tid)
                .await?
                .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;
            if let Some(epoch) = params.caller.attempt_epoch {
                task.record.verify_epoch(epoch)?;
            }
            let grants = self.list_capability_grants(tid).await?;
            authorize_state_cap_with_logical_fallback(
                &grants,
                params.scope,
                &params.scope_id,
                &params.key,
                false,
                params.now,
            )?;
            reader_principals.push(tid.to_string());
            reader_principals.push(task.record.agent_id.to_string());
            caller_task = Some(task);
        }

        let Some(row) = row_opt else {
            return Ok(None);
        };
        let entry = row_to_stored_state(&row, &self.default_artifacts)?;
        if let Some(exp) = entry.expires_at {
            if exp <= params.now {
                return Ok(None);
            }
        }

        if let Some(task) = caller_task {
            let principal_refs: Vec<&str> = reader_principals.iter().map(String::as_str).collect();
            authorize_state_read_any(&entry.acl, &principal_refs)?;

            // Anti-taint-laundering: reading a tainted blackboard entry taints the reader task!
            if entry.taint_state != TaintState::Clean {
                let merged = task.taint_state.merge_from(&entry.taint_state);
                if merged != task.taint_state {
                    let mut tx = self.begin_immediate().await?;
                    let taint_json = serde_json::to_string(&merged)?;
                    let now_str = fmt_ts(params.now)?;
                    sqlx::query(
                        "UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3",
                    )
                    .bind(&taint_json)
                    .bind(&now_str)
                    .bind(task.record.id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                    append_event(
                        &mut tx,
                        NewEvent {
                            ts: params.now,
                            workflow_id: task.record.workflow_id,
                            task_id: Some(task.record.id),
                            attempt_epoch: Some(task.record.attempt_epoch),
                            execution_mode: task.execution_mode,
                            kind: EventKind::TaskTainted,
                            detail: serde_json::json!({
                                "via": "shared_state_read",
                                "scope": entry.scope,
                                "scope_id": entry.scope_id,
                                "key": entry.key,
                                "taint_state": merged,
                            }),
                        },
                    )
                    .await?;
                    tx.commit().await?;
                }
            }
        }

        Ok(Some(entry))
    }

    pub(super) async fn list_shared_state_impl(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let scope_str = scope.map(|s| s.as_str().to_string());
        let rows = sqlx::query(
            "SELECT scope_kind, scope_id, state_key, version, conflict_policy,
                    payload_ref_json, expires_at, updated_at, summary, tags_json
             FROM shared_state
             WHERE (?1 IS NULL OR scope_kind = ?1)
               AND (?2 IS NULL OR scope_id = ?2)
             ORDER BY scope_kind ASC, scope_id ASC, state_key ASC
             LIMIT 1000",
        )
        .bind(scope_str)
        .bind(scope_id)
        .fetch_all(&self.reader_pool)
        .await?;

        Self::map_shared_state_summary_rows(rows, now)
    }

    pub(super) async fn list_shared_state_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let scope_str = scope.map(|s| s.as_str().to_string());
        let rows = sqlx::query(
            "SELECT scope_kind, scope_id, state_key, version, conflict_policy,
                    payload_ref_json, expires_at, updated_at, summary, tags_json
             FROM shared_state
             WHERE tenant_id = ?1
               AND (?2 IS NULL OR scope_kind = ?2)
               AND (?3 IS NULL OR scope_id = ?3)
             ORDER BY scope_kind ASC, scope_id ASC, state_key ASC
             LIMIT 1000",
        )
        .bind(tenant_id.as_str())
        .bind(scope_str)
        .bind(scope_id)
        .fetch_all(&self.reader_pool)
        .await?;

        Self::map_shared_state_summary_rows(rows, now)
    }

    fn map_shared_state_summary_rows(
        rows: Vec<SqliteRow>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let mut out = Vec::new();
        for r in rows {
            let exp_str: Option<String> = r.try_get("expires_at")?;
            let expires_at = exp_str.as_deref().map(parse_ts).transpose()?;
            if let Some(exp) = expires_at {
                if exp <= now {
                    continue;
                }
            }
            let scope = StateScope::parse(&r.try_get::<String, _>("scope_kind")?)?;
            let policy: ConflictPolicy =
                enum_from_wire(&r.try_get::<String, _>("conflict_policy")?)?;
            let payload_ref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            let ver_i64: i64 = r.try_get("version")?;
            let sum_raw: String = r.try_get("summary").unwrap_or_default();
            let tags_raw: String = r.try_get("tags_json").unwrap_or_else(|_| "[]".to_string());
            let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            out.push(StoredStateSummary {
                scope,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                version: ver_i64 as u64,
                conflict_policy: policy,
                offloaded: matches!(payload_ref, PayloadRef::Blob { .. }),
                expires_at,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
                summary: if sum_raw.is_empty() {
                    None
                } else {
                    Some(sum_raw)
                },
                tags,
            });
        }
        Ok(out)
    }

    pub(super) async fn write_shared_state_impl(
        &self,
        params: WriteStateParams,
    ) -> Result<StoredStateEntry, StateError> {
        let (_ns, _read_cap, _write_cap) =
            validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;

        let existing_policy = if params.conflict_policy.is_some() {
            None
        } else {
            self.peek_state_policy(params.scope, &params.scope_id, &params.key)
                .await?
        };
        let use_queue_lock = params.conflict_policy == Some(ConflictPolicy::SerializeQueue)
            || (params.conflict_policy.is_none()
                && existing_policy == Some(ConflictPolicy::SerializeQueue));

        let mut _queue_guard = None;
        let mut queue_contended = false;
        if use_queue_lock {
            let lock = self
                .queue_lock_for((params.scope, params.scope_id.clone(), params.key.clone()))
                .await;
            if let Ok(g) = lock.clone().try_lock_owned() {
                _queue_guard = Some(g);
            } else {
                queue_contended = true;
                _queue_guard = Some(lock.lock_owned().await);
            }
        }

        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        let outcome = apply_state_put_in_tx(
            &mut tx,
            &self.default_artifacts,
            StatePutSpec {
                scope: params.scope,
                scope_id: &params.scope_id,
                key: &params.key,
                value: &params.value,
                expected_version: params.expected_version,
                conflict_policy: params.conflict_policy,
                acl: params.acl.as_ref(),
                base_value: params.base_value.as_ref(),
                ttl_seconds: params.ttl_seconds,
                summary: params.summary.as_deref(),
                tags: &params.tags,
                embedding: params.embedding.as_deref(),
                embedding_model: params.embedding_model.as_deref(),
                tenant_id: params.tenant_id.as_ref(),
                queue_contended,
            },
            &auth,
            params.now,
        )
        .await?;

        match outcome {
            StateWriteTxOutcome::Applied(entry) => {
                tx.commit().await?;
                Ok(*entry)
            }
            StateWriteTxOutcome::Conflict {
                err,
                conflict_row,
                escalate,
            } => {
                if let Some(c) = conflict_row {
                    persist_conflict_and_event_in_tx(&mut tx, c, escalate, params.now).await?;
                }
                tx.commit().await?;
                Err(err)
            }
        }
    }

    pub(super) async fn delete_shared_state_impl(
        &self,
        params: DeleteStateParams,
    ) -> Result<(), StateError> {
        validate_state_key_and_namespace(params.scope, &params.scope_id, &params.key)?;
        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        match apply_state_delete_in_tx(
            &mut tx,
            &self.default_artifacts,
            params.scope,
            &params.scope_id,
            &params.key,
            params.expected_version,
            params.tenant_id.as_ref(),
            &auth,
            params.now,
        )
        .await?
        {
            StateDeleteTxOutcome::Deleted => {
                tx.commit().await?;
                Ok(())
            }
            StateDeleteTxOutcome::Conflict { err, conflict_row } => {
                if let Some(c) = conflict_row {
                    persist_conflict_and_event_in_tx(&mut tx, c, false, params.now).await?;
                }
                tx.commit().await?;
                Err(err)
            }
        }
    }

    pub(super) async fn commit_state_transaction_impl(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError> {
        let mut lock_keys: Vec<QueueLockKey> = Vec::new();
        for op in &params.operations {
            match op {
                StateTxOperation::Put {
                    scope,
                    scope_id,
                    key,
                    conflict_policy,
                    ..
                } => {
                    validate_state_key_and_namespace(*scope, scope_id, key)?;
                    if *conflict_policy == Some(ConflictPolicy::SerializeQueue) {
                        lock_keys.push((*scope, scope_id.clone(), key.clone()));
                    }
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    ..
                } => {
                    validate_state_key_and_namespace(*scope, scope_id, key)?;
                }
            }
        }
        lock_keys.sort();
        lock_keys.dedup();
        let mut _guards = Vec::with_capacity(lock_keys.len());
        for lk in lock_keys {
            let lock = self.queue_lock_for(lk).await;
            _guards.push(lock.lock_owned().await);
        }

        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        let mut results = Vec::new();
        let mut deleted_keys = Vec::new();

        for op in &params.operations {
            match op {
                StateTxOperation::Put {
                    scope,
                    scope_id,
                    key,
                    value,
                    expected_version,
                    conflict_policy,
                    acl,
                    base_value,
                    ttl_seconds,
                    summary,
                    tags,
                } => {
                    match apply_state_put_in_tx(
                        &mut tx,
                        &self.default_artifacts,
                        StatePutSpec {
                            scope: *scope,
                            scope_id,
                            key,
                            value,
                            expected_version: *expected_version,
                            conflict_policy: *conflict_policy,
                            acl: acl.as_ref(),
                            base_value: base_value.as_ref(),
                            ttl_seconds: *ttl_seconds,
                            summary: summary.as_deref(),
                            tags,
                            embedding: None,
                            embedding_model: None,
                            tenant_id: params.tenant_id.as_ref(),
                            queue_contended: false,
                        },
                        &auth,
                        params.now,
                    )
                    .await
                    {
                        Ok(StateWriteTxOutcome::Applied(entry)) => results.push(*entry),
                        Ok(StateWriteTxOutcome::Conflict { err, .. }) => {
                            tx.rollback().await?;
                            return Err(err);
                        }
                        Err(e) => {
                            tx.rollback().await?;
                            return Err(e);
                        }
                    }
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    expected_version,
                } => {
                    match apply_state_delete_in_tx(
                        &mut tx,
                        &self.default_artifacts,
                        *scope,
                        scope_id,
                        key,
                        *expected_version,
                        params.tenant_id.as_ref(),
                        &auth,
                        params.now,
                    )
                    .await
                    {
                        Ok(StateDeleteTxOutcome::Deleted) => deleted_keys.push(key.clone()),
                        Ok(StateDeleteTxOutcome::Conflict { err, .. }) => {
                            tx.rollback().await?;
                            return Err(err);
                        }
                        Err(e) => {
                            tx.rollback().await?;
                            return Err(e);
                        }
                    }
                }
            }
        }

        tx.commit().await?;
        Ok(StateTxResult {
            results,
            deleted_keys,
        })
    }

    pub(super) async fn list_state_conflicts_impl(
        &self,
        workflow_id: Option<WorkflowId>,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        let wf_str = workflow_id.map(|w| w.as_uuid().to_string());
        let scope_str = scope.map(|s| s.as_str().to_string());
        let rows = sqlx::query(
            "SELECT conflict_id, workflow_id, task_id, attempt_epoch, scope_kind, scope_id,
                    state_key, policy, expected_version, current_version, resolution_status,
                    detail_json, created_at
             FROM state_conflicts
             WHERE (?1 IS NULL OR workflow_id = ?1)
               AND (?2 IS NULL OR scope_kind = ?2)
               AND (?3 IS NULL OR scope_id = ?3)
               AND (?4 IS NULL OR state_key = ?4)
             ORDER BY created_at ASC
             LIMIT 10000",
        )
        .bind(wf_str)
        .bind(scope_str)
        .bind(scope_id)
        .bind(key)
        .fetch_all(&self.reader_pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let epoch_i64: i64 = r.try_get("attempt_epoch")?;
            let exp_i64: i64 = r.try_get("expected_version")?;
            let cur_i64: i64 = r.try_get("current_version")?;
            out.push(StoredStateConflict {
                conflict_id: parse_uuid(r.try_get("conflict_id")?)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?),
                task_id: TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?),
                attempt_epoch: AttemptEpoch::new(epoch_i64 as u64),
                scope: StateScope::parse(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                policy: enum_from_wire(&r.try_get::<String, _>("policy")?)?,
                expected_version: exp_i64 as u64,
                current_version: cur_i64 as u64,
                resolution_status: r.try_get("resolution_status")?,
                detail: serde_json::from_str(&r.try_get::<String, _>("detail_json")?)?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn search_shared_state_impl(
        &self,
        params: crate::store::SearchSharedStateParams,
    ) -> Result<crate::store::SearchSharedStateResult, StateError> {
        let limit = params.limit.clamp(1, orbit_core::MAX_STATE_SEARCH_LIMIT);
        let oversample = (limit * 5).clamp(25, 250) as i64;
        let filter_tags = orbit_core::validate_state_tags(&params.tags)?;
        let fts_query = orbit_core::sanitize_fts5_query(&params.query);
        let scope_str = params.scope_kind.map(|s| s.as_str().to_string());

        let mut tx = self.begin_immediate().await?;
        let auth = match resolve_caller_in_tx(&mut tx, &params.caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };

        if let Some(ref qvec) = params.query_embedding {
            if !orbit_core::validate_embedding(qvec) {
                return Err(StateError::InvalidState(format!(
                    "query_embedding must have 1..={} finite f32 values",
                    orbit_core::MAX_EMBEDDING_DIM
                )));
            }
        }
        let qdim = params.query_embedding.as_ref().map(|v| v.len() as i64);

        let lex_rows = if let Some(ref fq) = fts_query {
            sqlx::query(
                "SELECT s.scope_kind, s.scope_id, s.state_key, s.version, s.acl_json,
                        s.payload_ref_json, s.taint_state_json, s.expires_at, s.updated_at,
                        s.summary, s.tags_json, s.embedding_blob,
                        -bm25(shared_state_fts, 4.0, 3.0, 2.0, 1.0) AS rank_score,
                        snippet(shared_state_fts, 3, '[', ']', '...', 24) AS match_snippet
                 FROM shared_state_fts
                 INNER JOIN shared_state s ON s.rowid = shared_state_fts.rowid
                 WHERE shared_state_fts MATCH ?1
                   AND s.tenant_id = ?2
                   AND (?3 IS NULL OR s.scope_kind = ?3)
                   AND (?4 IS NULL OR s.scope_id = ?4)
                 ORDER BY rank_score DESC, s.updated_at DESC
                 LIMIT ?5",
            )
            .bind(fq)
            .bind(params.tenant_id.as_str())
            .bind(&scope_str)
            .bind(&params.scope_id)
            .bind(oversample)
            .fetch_all(&mut *tx)
            .await?
        } else if qdim.is_none() {
            sqlx::query(
                "SELECT s.scope_kind, s.scope_id, s.state_key, s.version, s.acl_json,
                        s.payload_ref_json, s.taint_state_json, s.expires_at, s.updated_at,
                        s.summary, s.tags_json, s.embedding_blob,
                        1.0 AS rank_score,
                        NULL AS match_snippet
                 FROM shared_state s
                 WHERE s.tenant_id = ?1
                   AND (?2 IS NULL OR s.scope_kind = ?2)
                   AND (?3 IS NULL OR s.scope_id = ?3)
                 ORDER BY s.updated_at DESC
                 LIMIT ?4",
            )
            .bind(params.tenant_id.as_str())
            .bind(&scope_str)
            .bind(&params.scope_id)
            .bind(oversample)
            .fetch_all(&mut *tx)
            .await?
        } else {
            Vec::new()
        };

        let vec_rows = if let Some(dim) = qdim {
            sqlx::query(
                "SELECT s.scope_kind, s.scope_id, s.state_key, s.version, s.acl_json,
                        s.payload_ref_json, s.taint_state_json, s.expires_at, s.updated_at,
                        s.summary, s.tags_json, s.embedding_blob,
                        NULL AS rank_score,
                        NULL AS match_snippet
                 FROM shared_state s
                 WHERE s.tenant_id = ?1
                   AND (?2 IS NULL OR s.scope_kind = ?2)
                   AND (?3 IS NULL OR s.scope_id = ?3)
                   AND s.embedding_dim = ?4
                   AND s.embedding_blob IS NOT NULL
                 ORDER BY s.updated_at DESC
                 LIMIT 512",
            )
            .bind(params.tenant_id.as_str())
            .bind(&scope_str)
            .bind(&params.scope_id)
            .bind(dim)
            .fetch_all(&mut *tx)
            .await?
        } else {
            Vec::new()
        };

        let hydrate_k = params
            .hydrate_top_k
            .unwrap_or(0)
            .min(orbit_core::MAX_STATE_HYDRATE_TOP_K);
        let max_hydrated_bytes = params
            .max_hydrated_bytes
            .unwrap_or(orbit_core::DEFAULT_STATE_HYDRATE_BYTES)
            .clamp(64, orbit_core::MAX_STATE_HYDRATE_BYTES);
        let mut merged_taint = auth
            .task
            .as_ref()
            .map(|t| t.taint_state.clone())
            .unwrap_or_default();
        let initial_taint = merged_taint.clone();

        let mut authorized_by_id: std::collections::BTreeMap<
            String,
            crate::store::HybridCandidateRow,
        > = std::collections::BTreeMap::new();
        for (is_lex, r) in lex_rows
            .into_iter()
            .map(|r| (true, r))
            .chain(vec_rows.into_iter().map(|r| (false, r)))
        {
            let exp_str: Option<String> = r.try_get("expires_at")?;
            let expires_at = exp_str.as_deref().map(parse_ts).transpose()?;
            if !params.include_expired {
                if let Some(exp) = expires_at {
                    if exp <= params.now {
                        continue;
                    }
                }
            }

            let scope = StateScope::parse(&r.try_get::<String, _>("scope_kind")?)?;
            let scope_id: String = r.try_get("scope_id")?;
            let key: String = r.try_get("state_key")?;
            let tags_raw: String = r.try_get("tags_json").unwrap_or_else(|_| "[]".to_string());
            let entry_tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            if !filter_tags.iter().all(|ft| entry_tags.contains(ft)) {
                continue;
            }

            let principal_refs: Vec<&str> = auth.principals.iter().map(String::as_str).collect();
            let acl: StateAcl = serde_json::from_str(&r.try_get::<String, _>("acl_json")?)?;
            if authorize_state_read_any(&acl, &principal_refs).is_err() {
                continue;
            }
            if auth.task.is_some()
                && authorize_state_cap_with_logical_fallback(
                    &auth.grants,
                    scope,
                    &scope_id,
                    &key,
                    false,
                    params.now,
                )
                .is_err()
            {
                continue;
            }

            let payload_ref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            let (byte_len, artifact_ref) = match &payload_ref {
                PayloadRef::Inline { body, .. } => (body.len(), None),
                PayloadRef::Blob {
                    digest, byte_len, ..
                } => (
                    *byte_len as usize,
                    Some(format!("orbit://artifact/{}", digest.as_str())),
                ),
            };
            let taint_state: TaintState =
                serde_json::from_str(&r.try_get::<String, _>("taint_state_json")?)?;
            let summary_raw: String = r.try_get("summary").unwrap_or_default();
            let snippet_raw: Option<String> = r.try_get("match_snippet")?;
            let snippet = if params.include_snippet {
                snippet_raw.filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let lex_score = if is_lex {
                r.try_get::<Option<f64>, _>("rank_score")?.or(Some(1.0))
            } else {
                None
            };
            let emb_blob: Option<Vec<u8>> = r.try_get("embedding_blob")?;
            let cand = crate::store::HybridCandidateRow {
                scope,
                scope_id,
                key,
                version: r.try_get::<i64, _>("version")? as u64,
                summary: summary_raw,
                tags: entry_tags,
                snippet,
                lexical_score: lex_score,
                payload_ref,
                byte_len,
                artifact_ref,
                taint_state,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
                embedding_blob: emb_blob,
            };
            let cid = cand.canonical_id();
            if let Some(existing) = authorized_by_id.get_mut(&cid) {
                if existing.lexical_score.is_none() {
                    existing.lexical_score = cand.lexical_score;
                }
                if existing.snippet.is_none() {
                    existing.snippet = cand.snippet;
                }
                if existing.embedding_blob.is_none() {
                    existing.embedding_blob = cand.embedding_blob;
                }
            } else {
                authorized_by_id.insert(cid, cand);
            }
        }

        let ranked = crate::store::rank_hybrid_candidates(
            authorized_by_id.into_values().collect(),
            params.query_embedding.as_deref(),
            params.rrf_k,
            limit,
        )?;

        let mut hits = Vec::with_capacity(ranked.len());
        for (row, score, vector_score, match_mode) in ranked {
            merged_taint = merged_taint.merge_from(&row.taint_state);
            let (hydrated_value, hydrated_truncated) = if hits.len() < hydrate_k {
                match &row.payload_ref {
                    PayloadRef::Inline { body, .. } => {
                        let (val, trunc) = orbit_core::build_hydrated_state_preview(
                            body,
                            max_hydrated_bytes,
                            row.artifact_ref.as_deref(),
                        );
                        (Some(val), trunc)
                    }
                    PayloadRef::Blob { .. } => (None, false),
                }
            } else {
                (None, false)
            };

            hits.push(crate::store::StoredStateSearchHit {
                scope: row.scope,
                scope_id: row.scope_id,
                key: row.key,
                version: row.version,
                summary: row.summary,
                tags: row.tags,
                snippet: row.snippet,
                score,
                byte_len: row.byte_len,
                artifact_ref: row.artifact_ref,
                taint_state: row.taint_state,
                updated_at: row.updated_at,
                hydrated_value,
                hydrated_truncated,
                vector_score,
                match_mode: Some(match_mode),
            });
        }

        let task_taint = if let Some(task) = &auth.task {
            if merged_taint != initial_taint {
                let taint_json = serde_json::to_string(&merged_taint)?;
                sqlx::query("UPDATE tasks SET taint_state_json = ?1 WHERE task_id = ?2")
                    .bind(&taint_json)
                    .bind(task.record.id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: params.now,
                        workflow_id: task.record.workflow_id,
                        task_id: Some(task.record.id),
                        attempt_epoch: Some(task.record.attempt_epoch),
                        execution_mode: task.execution_mode,
                        kind: EventKind::TaskTainted,
                        detail: serde_json::json!({
                            "source": "shared_state_search",
                            "query": params.query,
                            "from_taint": initial_taint,
                            "to_taint": merged_taint,
                        }),
                    },
                )
                .await?;
            }
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(task.record.id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: task.execution_mode,
                    kind: EventKind::StateSearched,
                    detail: serde_json::json!({
                        "query": params.query,
                        "scope_kind": params.scope_kind,
                        "tags": filter_tags,
                        "total_hits": hits.len(),
                    }),
                },
            )
            .await?;
            Some(merged_taint)
        } else {
            None
        };

        tx.commit().await?;
        Ok(crate::store::SearchSharedStateResult {
            query: params.query,
            total_hits: hits.len(),
            task_taint,
            hits,
        })
    }

    pub(super) async fn acquire_lease_impl(
        &self,
        params: AcquireLeaseParams,
    ) -> Result<StoredLease, StateError> {
        if params.resource_key.trim().is_empty() || params.ttl_seconds == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "lease resource_key must be non-empty and ttl_seconds > 0".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may acquire a lease".into(),
            }
            .into());
        }
        if let Some((_, _, write_cap)) = parse_state_lease_capability(&params.resource_key)? {
            authorize_cap_in_tx(&auth, &write_cap, params.now)?;
        }

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        let candidate_token = can_acquire_lease(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let prev_max_opt: Option<i64> = sqlx::query_scalar(
            "SELECT last_fencing_token FROM lease_tokens WHERE resource_key = ?1",
        )
        .bind(&params.resource_key)
        .fetch_optional(&mut *tx)
        .await?;
        let new_token = prev_max_opt.map_or(candidate_token, |prev| {
            candidate_token.max((prev as u64).saturating_add(1))
        });
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        let now_str = fmt_ts(params.now)?;
        let exp_str = fmt_ts(expires_at)?;
        sqlx::query(
            "INSERT INTO lease_tokens (resource_key, last_fencing_token)
             VALUES (?1, ?2)
             ON CONFLICT(resource_key) DO UPDATE SET
                last_fencing_token = excluded.last_fencing_token",
        )
        .bind(&params.resource_key)
        .bind(new_token as i64)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO leases
                (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(resource_key) DO UPDATE SET
                workflow_id = excluded.workflow_id,
                holder_task_id = excluded.holder_task_id,
                attempt_epoch = excluded.attempt_epoch,
                fencing_token = excluded.fencing_token,
                acquired_at = excluded.acquired_at,
                expires_at = excluded.expires_at",
        )
        .bind(&params.resource_key)
        .bind(task.record.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(new_token as i64)
        .bind(&now_str)
        .bind(&exp_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: task.record.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseAcquired,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": new_token,
                    "ttl_seconds": params.ttl_seconds,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredLease {
            resource_key: params.resource_key,
            workflow_id: task.record.workflow_id,
            holder_task_id: params.task_id,
            attempt_epoch: params.attempt_epoch,
            fencing_token: new_token,
            acquired_at: params.now,
            expires_at,
        })
    }

    pub(super) async fn renew_lease_impl(
        &self,
        params: RenewLeaseParams,
    ) -> Result<StoredLease, StateError> {
        if params.ttl_seconds == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "lease ttl_seconds must be > 0".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;
        if task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may renew a lease".into(),
            }
            .into());
        }

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        validate_lease_owner(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let mut lease = existing.expect("validated above");
        lease.expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        sqlx::query("UPDATE leases SET expires_at = ?1 WHERE resource_key = ?2")
            .bind(fmt_ts(lease.expires_at)?)
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: lease.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseRenewed,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": lease.fencing_token,
                    "ttl_seconds": params.ttl_seconds,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(lease)
    }

    pub(super) async fn release_lease_impl(
        &self,
        params: ReleaseLeaseParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.task_id),
            attempt_epoch: Some(params.attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {} not found", params.task_id)))?;

        let existing = fetch_lease_in_tx(&mut tx, &params.resource_key).await?;
        let core_existing = existing.as_ref().map(stored_to_core_lease);
        validate_lease_owner(
            core_existing.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let lease = existing.expect("validated above");

        sqlx::query("DELETE FROM leases WHERE resource_key = ?1")
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: lease.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::LeaseReleased,
                detail: serde_json::json!({
                    "resource_key": params.resource_key,
                    "fencing_token": lease.fencing_token,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_leases_impl(&self) -> Result<Vec<StoredLease>, StateError> {
        let rows = sqlx::query(
            "SELECT resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token,
                    acquired_at, expires_at
             FROM leases
             ORDER BY acquired_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_lease).collect()
    }

    pub(super) async fn reap_expired_and_dead_leases_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<usize, StateError> {
        let mut tx = self.begin_immediate().await?;
        let rows = sqlx::query(
            "SELECT l.resource_key, l.workflow_id, l.holder_task_id, l.attempt_epoch AS lease_epoch,
                    l.fencing_token, l.expires_at, t.status AS task_status, t.attempt_epoch AS task_epoch
             FROM leases l
             JOIN tasks t ON l.holder_task_id = t.task_id",
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut reaped = 0usize;
        for r in rows {
            let resource_key: String = r.try_get("resource_key")?;
            let wf_id = WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?);
            let holder_id = TaskId::from_uuid(parse_uuid(r.try_get("holder_task_id")?)?);
            let lease_epoch = r.try_get::<i64, _>("lease_epoch")? as u64;
            let task_epoch = r.try_get::<i64, _>("task_epoch")? as u64;
            let fencing_token = r.try_get::<i64, _>("fencing_token")? as u64;
            let expires_at = parse_ts(&r.try_get::<String, _>("expires_at")?)?;
            let task_state: TaskState = enum_from_wire(&r.try_get::<String, _>("task_status")?)?;

            let reason = if expires_at <= now {
                Some("ttl_expired")
            } else if task_state.is_terminal()
                || matches!(task_state, TaskState::Recovering | TaskState::Paused)
                || lease_epoch != task_epoch
            {
                Some("holder_inactive_or_epoch_changed")
            } else {
                None
            };

            if let Some(reason_str) = reason {
                sqlx::query("DELETE FROM leases WHERE resource_key = ?1")
                    .bind(&resource_key)
                    .execute(&mut *tx)
                    .await?;
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: wf_id,
                        task_id: Some(holder_id),
                        attempt_epoch: Some(AttemptEpoch::new(lease_epoch)),
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::LeaseExpired,
                        detail: serde_json::json!({
                            "resource_key": resource_key,
                            "fencing_token": fencing_token,
                            "reason": reason_str,
                        }),
                    },
                )
                .await?;
                reaped += 1;
            }
        }

        tx.commit().await?;
        Ok(reaped)
    }

    pub(super) async fn send_mailbox_message_impl(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError> {
        validate_mailbox_or_topic_name(&params.recipient_mailbox, "mailbox")?;
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        if params.message_type.trim().is_empty() || params.max_deliveries == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "message_type must be non-empty and max_deliveries > 0".into(),
            }
            .into());
        }

        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.sender_task_id),
            attempt_epoch: Some(params.sender_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let sender = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.sender_task_id))
        })?;
        if sender.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: sender.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may send mailbox messages".into(),
            }
            .into());
        }

        if let Some(ref idem) = params.idempotency_key {
            let existing = sqlx::query(
                "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                        message_type, schema_version, payload_ref_json, taint_state_json,
                        delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                        expires_at, acked_at
                 FROM mailbox_messages
                 WHERE workflow_id = ?1 AND sender_task_id = ?2 AND idempotency_key = ?3",
            )
            .bind(sender.record.workflow_id.as_uuid().to_string())
            .bind(params.sender_task_id.as_uuid().to_string())
            .bind(idem.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                let msg = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
                if msg.recipient_mailbox != params.recipient_mailbox
                    || msg.message_type != params.message_type
                    || msg.schema_version != params.schema_version
                    || msg.payload != params.payload
                {
                    return Err(CoreError::IdempotencyConflict { key: idem.clone() }.into());
                }
                tx.commit().await?;
                return Ok(msg);
            }
        }

        enforce_mailbox_rate_limit_in_tx(
            &mut tx,
            sender.record.workflow_id,
            &params.recipient_mailbox,
            self.mailbox_rate_limit_max.load(AtomicOrdering::Relaxed),
            self.mailbox_rate_limit_window_secs
                .load(AtomicOrdering::Relaxed),
            params.now,
        )
        .await?;

        let (payload_ref, offloaded) =
            encode_state_payload(&params.payload, &self.default_artifacts)?;
        let payload_ref_json = serde_json::to_string(&payload_ref)?;
        let taint_json = serde_json::to_string(&sender.taint_state)?;
        let message_id = MessageId::from_uuid(Uuid::new_v4());
        let expires_at = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64));
        let created_str = fmt_ts(params.now)?;
        let exp_str = expires_at.map(fmt_ts).transpose()?;

        sqlx::query(
            "INSERT INTO mailbox_messages
                (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type,
                 schema_version, payload_ref_json, taint_state_json, idempotency_key,
                 delivery_attempts, max_deliveries, status, dlq_reason, created_at, expires_at, acked_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, 0, ?10, 'pending', NULL, ?11, ?12, NULL)",
        )
        .bind(message_id.as_uuid().to_string())
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(params.sender_task_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(&params.message_type)
        .bind(params.schema_version as i64)
        .bind(&payload_ref_json)
        .bind(&taint_json)
        .bind(params.idempotency_key.as_ref().map(|k| k.as_str().to_string()))
        .bind(params.max_deliveries as i64)
        .bind(&created_str)
        .bind(&exp_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: sender.record.workflow_id,
                task_id: Some(params.sender_task_id),
                attempt_epoch: Some(params.sender_epoch),
                execution_mode: sender.execution_mode,
                kind: EventKind::MessageSent,
                detail: serde_json::json!({
                    "message_id": message_id,
                    "recipient_mailbox": params.recipient_mailbox,
                    "message_type": params.message_type,
                    "schema_version": params.schema_version,
                    "offloaded": offloaded,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredMailboxMessage {
            message_id,
            workflow_id: sender.record.workflow_id,
            sender_task_id: params.sender_task_id,
            recipient_mailbox: params.recipient_mailbox,
            topic: None,
            message_type: params.message_type,
            schema_version: params.schema_version,
            payload: params.payload,
            taint_state: sender.taint_state.clone(),
            offloaded,
            delivery_attempts: 0,
            max_deliveries: params.max_deliveries,
            status: MessageStatus::Pending,
            dlq_reason: None,
            created_at: params.now,
            expires_at,
            acked_at: None,
        })
    }

    pub(super) async fn subscribe_topic_impl(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;

        let mut tx = self.begin_immediate().await?;
        let workflow_id = if let Some(tid) = params.task_id {
            let caller = StateCallerContext {
                task_id: Some(tid),
                attempt_epoch: params.attempt_epoch,
                principals: Vec::new(),
            };
            let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
                Ok(a) => a,
                Err(e) => {
                    if matches!(
                        e,
                        StateError::Core(
                            CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. }
                        )
                    ) {
                        let _ = tx.commit().await;
                    }
                    return Err(e);
                }
            };
            let t = auth
                .task
                .as_ref()
                .ok_or_else(|| StateError::NotFound(format!("task {tid} not found")))?;
            params.workflow_id.unwrap_or(t.record.workflow_id)
        } else {
            params.workflow_id.ok_or_else(|| {
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "workflow_id or X-Orbit-Task-Id is required to subscribe".into(),
                })
            })?
        };

        let wf_str = workflow_id.as_uuid().to_string();
        let created_str = fmt_ts(params.now)?;
        sqlx::query(
            "INSERT INTO topic_subscriptions (workflow_id, topic, mailbox_id, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(workflow_id, topic, mailbox_id) DO NOTHING",
        )
        .bind(&wf_str)
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id,
                task_id: params.task_id,
                attempt_epoch: params.attempt_epoch,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TopicSubscribed,
                detail: serde_json::json!({
                    "topic": params.topic,
                    "mailbox_id": params.mailbox_id,
                }),
            },
        )
        .await?;

        let actual_created_str: String = sqlx::query_scalar(
            "SELECT created_at FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 AND mailbox_id = ?3",
        )
        .bind(&wf_str)
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(StoredTopicSubscription {
            workflow_id,
            topic: params.topic,
            mailbox_id: params.mailbox_id,
            created_at: parse_ts(&actual_created_str)?,
        })
    }

    pub(super) async fn unsubscribe_topic_impl(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError> {
        validate_mailbox_or_topic_name(&topic, "topic")?;
        validate_mailbox_or_topic_name(&mailbox_id, "mailbox")?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "DELETE FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 AND mailbox_id = ?3",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(&topic)
        .bind(&mailbox_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_topic_subscriptions_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError> {
        let rows = sqlx::query(
            "SELECT workflow_id, topic, mailbox_id, created_at
             FROM topic_subscriptions WHERE workflow_id = ?1 ORDER BY topic ASC, mailbox_id ASC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredTopicSubscription {
                workflow_id: WorkflowId::from_uuid(parse_uuid(r.try_get("workflow_id")?)?),
                topic: r.try_get("topic")?,
                mailbox_id: r.try_get("mailbox_id")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn publish_topic_message_impl(
        &self,
        params: PublishTopicMessageParams,
    ) -> Result<Vec<MessageId>, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        if params.message_type.trim().is_empty() || params.max_deliveries == 0 {
            return Err(CoreError::InvalidIdentifier {
                reason: "message_type must be non-empty and max_deliveries > 0".into(),
            }
            .into());
        }

        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.sender_task_id),
            attempt_epoch: Some(params.sender_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let sender = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.sender_task_id))
        })?;
        if sender.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: sender.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may publish topic messages".into(),
            }
            .into());
        }

        let subs: Vec<String> = sqlx::query_scalar(
            "SELECT mailbox_id FROM topic_subscriptions
             WHERE workflow_id = ?1 AND topic = ?2 ORDER BY mailbox_id ASC",
        )
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(&params.topic)
        .fetch_all(&mut *tx)
        .await?;

        let (payload_ref, offloaded) =
            encode_state_payload(&params.payload, &self.default_artifacts)?;
        let payload_ref_json = serde_json::to_string(&payload_ref)?;
        let taint_json = serde_json::to_string(&sender.taint_state)?;
        let created_str = fmt_ts(params.now)?;
        let exp_str = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64))
            .map(fmt_ts)
            .transpose()?;

        let rl_max = self.mailbox_rate_limit_max.load(AtomicOrdering::Relaxed);
        let rl_win = self
            .mailbox_rate_limit_window_secs
            .load(AtomicOrdering::Relaxed);

        let mut message_ids = Vec::with_capacity(subs.len());
        for mailbox_id in &subs {
            enforce_mailbox_rate_limit_in_tx(
                &mut tx,
                sender.record.workflow_id,
                mailbox_id,
                rl_max,
                rl_win,
                params.now,
            )
            .await?;

            let mid = MessageId::from_uuid(Uuid::new_v4());
            sqlx::query(
                "INSERT INTO mailbox_messages
                    (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type,
                     schema_version, payload_ref_json, taint_state_json, idempotency_key,
                     delivery_attempts, max_deliveries, status, dlq_reason, created_at, expires_at, acked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 0, ?10, 'pending', NULL, ?11, ?12, NULL)",
            )
            .bind(mid.as_uuid().to_string())
            .bind(sender.record.workflow_id.as_uuid().to_string())
            .bind(params.sender_task_id.as_uuid().to_string())
            .bind(mailbox_id)
            .bind(&params.topic)
            .bind(&params.message_type)
            .bind(params.schema_version as i64)
            .bind(&payload_ref_json)
            .bind(&taint_json)
            .bind(params.max_deliveries as i64)
            .bind(&created_str)
            .bind(&exp_str)
            .execute(&mut *tx)
            .await?;
            message_ids.push(mid);
        }

        append_event(
            &mut tx,
            NewEvent {
                ts: params.now,
                workflow_id: sender.record.workflow_id,
                task_id: Some(params.sender_task_id),
                attempt_epoch: Some(params.sender_epoch),
                execution_mode: sender.execution_mode,
                kind: EventKind::MessagePublished,
                detail: serde_json::json!({
                    "topic": params.topic,
                    "message_type": params.message_type,
                    "published_count": message_ids.len(),
                    "message_ids": message_ids,
                    "offloaded": offloaded,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(message_ids)
    }

    pub(super) async fn receive_mailbox_messages_impl(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(params.reader_task_id),
            attempt_epoch: Some(params.reader_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, params.now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let reader = auth.task.as_ref().ok_or_else(|| {
            StateError::NotFound(format!("task {} not found", params.reader_task_id))
        })?;
        if reader.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: reader.record.state,
                to: TaskState::Running,
                reason: "only Running tasks may receive mailbox messages".into(),
            }
            .into());
        }

        let _ = reap_expired_messages_in_tx(&mut tx, params.now).await?;
        let wf_id = params.workflow_id.unwrap_or(reader.record.workflow_id);
        let limit = params.limit.clamp(1, 200) as i64;

        let rows = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages
             WHERE workflow_id = ?1 AND recipient_mailbox = ?2 AND status = 'pending'
             ORDER BY created_at ASC, rowid ASC
             LIMIT ?3",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.mailbox_id)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut delivered = Vec::with_capacity(rows.len());
        let mut next_taint = reader.taint_state.clone();
        for r in &rows {
            let mut stored = row_to_stored_mailbox_message(r, &self.default_artifacts)?;
            let mut env = MessageEnvelope {
                message_id: stored.message_id,
                workflow_id: stored.workflow_id,
                sender_task_id: stored.sender_task_id,
                recipient_mailbox: stored.recipient_mailbox.clone(),
                topic: stored.topic.clone(),
                message_type: stored.message_type.clone(),
                schema_version: stored.schema_version,
                payload_schema_json: None,
                idempotency_key: None,
                taint_state: stored.taint_state.clone(),
                delivery_attempts: stored.delivery_attempts,
                max_deliveries: stored.max_deliveries,
                status: stored.status,
                dlq_reason: stored.dlq_reason.clone(),
                created_at: stored.created_at,
                expires_at: stored.expires_at,
            };
            if env.mark_delivered(params.now).is_err() {
                continue;
            }
            stored.delivery_attempts = env.delivery_attempts;
            stored.status = env.status;

            sqlx::query(
                "UPDATE mailbox_messages
                 SET status = 'delivered', delivery_attempts = ?1
                 WHERE message_id = ?2",
            )
            .bind(env.delivery_attempts as i64)
            .bind(stored.message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;

            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: stored.workflow_id,
                    task_id: Some(params.reader_task_id),
                    attempt_epoch: Some(params.reader_epoch),
                    execution_mode: reader.execution_mode,
                    kind: EventKind::MessageDelivered,
                    detail: serde_json::json!({
                        "message_id": stored.message_id,
                        "mailbox_id": params.mailbox_id,
                        "delivery_attempt": stored.delivery_attempts,
                    }),
                },
            )
            .await?;

            next_taint = next_taint.merge_from(&stored.taint_state);
            delivered.push(stored);
        }

        if next_taint != reader.taint_state {
            let taint_json = serde_json::to_string(&next_taint)?;
            let now_str = fmt_ts(params.now)?;
            sqlx::query(
                "UPDATE tasks SET taint_state_json = ?1, updated_at = ?2 WHERE task_id = ?3",
            )
            .bind(&taint_json)
            .bind(&now_str)
            .bind(params.reader_task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            append_event(
                &mut tx,
                NewEvent {
                    ts: params.now,
                    workflow_id: reader.record.workflow_id,
                    task_id: Some(params.reader_task_id),
                    attempt_epoch: Some(params.reader_epoch),
                    execution_mode: reader.execution_mode,
                    kind: EventKind::TaskTainted,
                    detail: serde_json::json!({
                        "via": "mailbox_receive",
                        "mailbox_id": params.mailbox_id,
                        "taint_state": next_taint,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok(delivered)
    }

    pub(super) async fn ack_mailbox_message_impl(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(task_id),
            attempt_epoch: Some(attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let caller_task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let row = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages WHERE message_id = ?1",
        )
        .bind(message_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CoreError::MessageNotFound { message_id })?;

        let mut stored = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
        let mut env = stored_to_envelope(&stored);
        if let Err(err) = env.ack(now) {
            if env.status == MessageStatus::Expired {
                sqlx::query(
                    "UPDATE mailbox_messages SET status = 'expired', dlq_reason = ?1 WHERE message_id = ?2",
                )
                .bind(&env.dlq_reason)
                .bind(message_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            return Err(err.into());
        }

        let now_str = fmt_ts(now)?;
        sqlx::query(
            "UPDATE mailbox_messages SET status = 'acked', acked_at = ?1 WHERE message_id = ?2",
        )
        .bind(&now_str)
        .bind(message_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: stored.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(attempt_epoch),
                execution_mode: caller_task.execution_mode,
                kind: EventKind::MessageAcked,
                detail: serde_json::json!({
                    "message_id": message_id,
                    "mailbox_id": stored.recipient_mailbox,
                }),
            },
        )
        .await?;

        stored.status = MessageStatus::Acked;
        stored.acked_at = Some(now);
        tx.commit().await?;
        Ok(stored)
    }

    pub(super) async fn nack_mailbox_message_impl(
        &self,
        message_id: MessageId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        reason: String,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_immediate().await?;
        let caller = StateCallerContext {
            task_id: Some(task_id),
            attempt_epoch: Some(attempt_epoch),
            principals: Vec::new(),
        };
        let auth = match resolve_caller_in_tx(&mut tx, &caller, now).await {
            Ok(a) => a,
            Err(e) => {
                if matches!(
                    e,
                    StateError::Core(CoreError::StaleEpoch { .. } | CoreError::InvalidEpoch { .. })
                ) {
                    let _ = tx.commit().await;
                }
                return Err(e);
            }
        };
        let caller_task = auth
            .task
            .as_ref()
            .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;

        let row = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages WHERE message_id = ?1",
        )
        .bind(message_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CoreError::MessageNotFound { message_id })?;

        let mut stored = row_to_stored_mailbox_message(&row, &self.default_artifacts)?;
        let mut env = stored_to_envelope(&stored);
        let new_status = env.nack(&reason, now)?;

        sqlx::query(
            "UPDATE mailbox_messages SET status = ?1, dlq_reason = ?2 WHERE message_id = ?3",
        )
        .bind(new_status.as_str())
        .bind(&env.dlq_reason)
        .bind(message_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        if matches!(
            new_status,
            MessageStatus::DeadLettered | MessageStatus::Expired
        ) {
            append_event(
                &mut tx,
                NewEvent {
                    ts: now,
                    workflow_id: stored.workflow_id,
                    task_id: Some(task_id),
                    attempt_epoch: Some(attempt_epoch),
                    execution_mode: caller_task.execution_mode,
                    kind: EventKind::MessageDeadLettered,
                    detail: serde_json::json!({
                        "message_id": message_id,
                        "mailbox_id": stored.recipient_mailbox,
                        "dlq_reason": env.dlq_reason,
                        "nack_reason": reason,
                        "delivery_attempts": stored.delivery_attempts,
                    }),
                },
            )
            .await?;
        }

        stored.status = new_status;
        stored.dlq_reason = env.dlq_reason;
        tx.commit().await?;
        Ok(stored)
    }

    pub(super) async fn list_dlq_messages_impl(
        &self,
        workflow_id: Option<WorkflowId>,
        mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let wf_str = workflow_id.map(|w| w.as_uuid().to_string());
        let rows = sqlx::query(
            "SELECT message_id, workflow_id, sender_task_id, recipient_mailbox, topic,
                    message_type, schema_version, payload_ref_json, taint_state_json,
                    delivery_attempts, max_deliveries, status, dlq_reason, created_at,
                    expires_at, acked_at
             FROM mailbox_messages
             WHERE status IN ('dead_lettered', 'expired')
               AND (?1 IS NULL OR workflow_id = ?1)
               AND (?2 IS NULL OR recipient_mailbox = ?2)
             ORDER BY created_at ASC
             LIMIT 1000",
        )
        .bind(wf_str)
        .bind(mailbox_id)
        .fetch_all(&self.reader_pool)
        .await?;

        rows.iter()
            .map(|r| row_to_stored_mailbox_message(r, &self.default_artifacts))
            .collect()
    }

    pub(super) async fn reap_expired_messages_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<usize, StateError> {
        let mut tx = self.begin_immediate().await?;
        let reaped = reap_expired_messages_in_tx(&mut tx, now).await?;
        tx.commit().await?;
        Ok(reaped)
    }

    pub(super) async fn set_workflow_supervision_policy_impl(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let wf_str = workflow_id.as_uuid().to_string();
        let policy_json = serde_json::to_string(&policy)?;
        let now_str = fmt_ts(now)?;

        let res = sqlx::query(
            "UPDATE workflows SET supervision_policy_json = ?1, updated_at = ?2 WHERE workflow_id = ?3",
        )
        .bind(&policy_json)
        .bind(&now_str)
        .bind(&wf_str)
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() == 0 {
            let limits_json = serde_json::to_string(&BudgetLimits::default())?;
            let usage_json = serde_json::to_string(&BudgetDelta::ZERO)?;
            sqlx::query(
                "INSERT INTO workflows
                    (workflow_id, budget_limits_json, budget_usage_json, status, created_at, updated_at, supervision_policy_json)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?4, ?5)",
            )
            .bind(&wf_str)
            .bind(&limits_json)
            .bind(&usage_json)
            .bind(&now_str)
            .bind(&policy_json)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn apply_task_failure_supervision_impl(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        let mut tx = self.begin_immediate().await?;

        let failed_row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                    supervision_restarts
             FROM tasks WHERE task_id = ?1",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {failed_task_id} not found")))?;

        let failed_task = row_to_stored_task(&failed_row)?;
        if let Some(epoch) = presented_epoch {
            if let Err(err) = failed_task.record.verify_epoch(epoch) {
                append_event(
                    &mut tx,
                    NewEvent {
                        ts: now,
                        workflow_id: failed_task.record.workflow_id,
                        task_id: Some(failed_task_id),
                        attempt_epoch: Some(failed_task.record.attempt_epoch),
                        execution_mode: failed_task.execution_mode,
                        kind: EventKind::ZombieEpochRejected,
                        detail: serde_json::json!({
                            "expected_epoch": failed_task.record.attempt_epoch,
                            "presented_epoch": epoch,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                return Err(err.into());
            }
        }

        if failed_task.record.state != TaskState::Running {
            return Err(CoreError::InvalidTransition {
                from: failed_task.record.state,
                to: TaskState::Failed,
                reason: "task failure supervision requires task in Running state".into(),
            }
            .into());
        }

        let wf_id = failed_task.record.workflow_id;
        let wf_str = wf_id.as_uuid().to_string();
        let sup_json: String = sqlx::query_scalar(
            "SELECT supervision_policy_json FROM workflows WHERE workflow_id = ?1",
        )
        .bind(&wf_str)
        .fetch_one(&mut *tx)
        .await?;
        let policy: SupervisionPolicy = serde_json::from_str(&sup_json)?;

        // Check for unresolved IN_FLIGHT or OUTCOME_UNKNOWN external effects (INV-05).
        let in_flight_ids: Vec<String> = sqlx::query_scalar(
            "SELECT effect_id FROM effects WHERE task_id = ?1 AND status = 'in_flight'",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let now_str = fmt_ts(now)?;
        for eid_str in &in_flight_ids {
            sqlx::query(
                "UPDATE effects SET status = 'outcome_unknown', updated_at = ?1 WHERE effect_id = ?2",
            )
            .bind(&now_str)
            .bind(eid_str)
            .execute(&mut *tx)
            .await?;
        }

        let unknown_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND status = 'outcome_unknown'",
        )
        .bind(failed_task_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let has_outcome_unknown = unknown_count > 0;

        // Collect workflow task graph (parent_task_id + task_dependencies) for subtree/workflow scope.
        let wf_task_rows =
            sqlx::query("SELECT task_id, status, parent_task_id FROM tasks WHERE workflow_id = ?1")
                .bind(&wf_str)
                .fetch_all(&mut *tx)
                .await?;

        let mut task_states_map: HashMap<TaskId, TaskState> = HashMap::new();
        let mut parent_children: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
        let mut non_terminal_ids = Vec::new();
        for r in wf_task_rows {
            let tid = TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?);
            let st: TaskState = enum_from_wire(&r.try_get::<String, _>("status")?)?;
            task_states_map.insert(tid, st);
            if !st.is_terminal() {
                non_terminal_ids.push(tid);
            }
            let p_opt: Option<String> = r.try_get("parent_task_id")?;
            if let Some(p_str) = p_opt {
                let p = TaskId::from_uuid(parse_uuid(&p_str)?);
                parent_children.entry(p).or_default().push(tid);
            }
        }

        let dep_rows = sqlx::query(
            "SELECT depends_on_task_id, task_id FROM task_dependencies WHERE workflow_id = ?1",
        )
        .bind(&wf_str)
        .fetch_all(&mut *tx)
        .await?;
        let mut all_edges: HashMap<TaskId, Vec<TaskId>> = parent_children.clone();
        for r in dep_rows {
            let up = TaskId::from_uuid(parse_uuid(r.try_get("depends_on_task_id")?)?);
            let down = TaskId::from_uuid(parse_uuid(r.try_get("task_id")?)?);
            all_edges.entry(up).or_default().push(down);
        }

        let subtree_all = bfs_descendants(failed_task_id, &all_edges, &task_states_map);
        let dynamic_children_only =
            bfs_descendants(failed_task_id, &parent_children, &task_states_map);

        let decision = evaluate_supervision(
            policy,
            failed_task_id,
            has_outcome_unknown,
            failed_task.supervision_restarts,
            &subtree_all,
            &non_terminal_ids,
        );

        let task_final_state = match &decision {
            SupervisionDecision::EscalatePaused { reason, .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Paused {
                        reason: format!("{failure_reason}: {reason}"),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::RestartTasks {
                next_restart_count, ..
            } => {
                sqlx::query("UPDATE tasks SET supervision_restarts = ?1 WHERE task_id = ?2")
                    .bind(*next_restart_count as i64)
                    .bind(failed_task_id.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                let _ = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::RecoveryTriggered {
                        reason: format!(
                            "supervision restart #{next_restart_count}: {failure_reason}"
                        ),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::RecoveryReadyToRequeue,
                    None,
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::EscalateFailed { reason, .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: format!("{failure_reason} ({reason})"),
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    &dynamic_children_only,
                    &task_states_map,
                    "parent subtree failed after supervision restarts exhausted",
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::IsolateFailedBranch { .. } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: failure_reason,
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                // Dynamic parent_task_id children (not managed by DAG task_dependencies) get isolated;
                // DAG dependency cancellation continues cleanly inside reconcile_dag_and_barriers.
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    &dynamic_children_only,
                    &task_states_map,
                    "isolated failed parent branch",
                    now,
                )
                .await?;
                rec.state
            }
            SupervisionDecision::FailWorkflow {
                cancel_task_ids, ..
            } => {
                let rec = transition_task_in_tx(
                    &mut tx,
                    failed_task_id,
                    TaskTransitionTrigger::Failed {
                        reason: failure_reason,
                    },
                    presented_epoch,
                    now,
                )
                .await?;
                cancel_non_terminal_list_in_tx(
                    &mut tx,
                    cancel_task_ids,
                    &task_states_map,
                    "workflow supervision policy FailWorkflow triggered",
                    now,
                )
                .await?;
                sqlx::query(
                    "UPDATE workflows SET status = 'failed', updated_at = ?1 WHERE workflow_id = ?2",
                )
                .bind(&now_str)
                .bind(&wf_str)
                .execute(&mut *tx)
                .await?;
                rec.state
            }
        };

        append_event(
            &mut tx,
            NewEvent {
                ts: now,
                workflow_id: wf_id,
                task_id: Some(failed_task_id),
                attempt_epoch: Some(failed_task.record.attempt_epoch),
                execution_mode: failed_task.execution_mode,
                kind: EventKind::SupervisionActionApplied,
                detail: serde_json::to_value(&decision)?,
            },
        )
        .await?;

        tx.commit().await?;
        Ok(SupervisionOutcome {
            decision,
            workflow_id: wf_id,
            task_final_state,
        })
    }
}

impl SqliteStore {
    async fn peek_state_policy(
        &self,
        scope: StateScope,
        scope_id: &str,
        key: &str,
    ) -> Result<Option<ConflictPolicy>, StateError> {
        let row_opt = sqlx::query(
            "SELECT conflict_policy FROM shared_state
             WHERE scope_kind = ?1 AND scope_id = ?2 AND state_key = ?3",
        )
        .bind(scope.as_str())
        .bind(scope_id)
        .bind(key)
        .fetch_optional(&self.reader_pool)
        .await?;
        row_opt
            .map(|r| enum_from_wire(&r.try_get::<String, _>("conflict_policy")?))
            .transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn append_workspace_event_tx(
        tx: &mut Transaction<'_, Sqlite>,
        tenant_id: &orbit_core::TenantId,
        workflow_id: WorkflowId,
        task_id: Option<TaskId>,
        attempt_epoch: Option<AttemptEpoch>,
        execution_mode: ExecutionMode,
        kind: EventKind,
        detail: serde_json::Value,
        ts: OffsetDateTime,
    ) -> Result<(), StateError> {
        let ts_str = fmt_ts(ts)?;
        let wf_str = workflow_id.as_uuid().to_string();
        let task_str = task_id.map(|t| t.as_uuid().to_string());
        let epoch_i64 = attempt_epoch.map(|e| e.as_u64() as i64);
        let mode_str = enum_to_wire(&execution_mode)?;
        let kind_str = enum_to_wire(&kind)?;
        let detail_str = serde_json::to_string(&detail)?;
        sqlx::query(
            "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(ts_str)
        .bind(wf_str)
        .bind(task_str)
        .bind(epoch_i64)
        .bind(mode_str)
        .bind(kind_str)
        .bind(detail_str)
        .bind(tenant_id.as_str())
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    fn row_to_stored_workspace(
        row: &SqliteRow,
    ) -> Result<crate::store::StoredWorkspace, StateError> {
        let ws_id = orbit_core::WorkspaceId::from_uuid(parse_uuid(row.try_get("workspace_id")?)?);
        let tenant_id = orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?;
        let policy_str: String = row.try_get("enforcement_policy")?;
        let created_str: String = row.try_get("created_at")?;
        Ok(crate::store::StoredWorkspace {
            workspace_id: ws_id,
            tenant_id,
            project_id: row.try_get("project_id")?,
            name: row.try_get("name")?,
            root_path: row.try_get("root_path")?,
            enforcement_policy: orbit_core::WorkspaceEnforcementPolicy::parse(&policy_str)?,
            created_at: parse_ts(&created_str)?,
        })
    }

    fn row_to_stored_workspace_file(
        row: &SqliteRow,
    ) -> Result<crate::store::StoredWorkspaceFile, StateError> {
        let ws_id = orbit_core::WorkspaceId::from_uuid(parse_uuid(row.try_get("workspace_id")?)?);
        let tenant_id = orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?;
        let version_i64: i64 = row.try_get("file_version")?;
        let byte_len_i64: i64 = row.try_get("byte_len")?;
        let updated_by_task_id = row
            .try_get::<Option<String>, _>("updated_by_task_id")?
            .map(|s| parse_uuid(&s).map(TaskId::from_uuid))
            .transpose()?;
        let updated_by_epoch = row
            .try_get::<Option<i64>, _>("updated_by_epoch")?
            .map(|e| AttemptEpoch::new(e.max(0) as u64));
        let updated_str: String = row.try_get("updated_at")?;
        Ok(crate::store::StoredWorkspaceFile {
            workspace_id: ws_id,
            tenant_id,
            rel_path: row.try_get("rel_path")?,
            file_version: version_i64.max(0) as u64,
            content_sha256: ContentDigest::new(row.try_get::<String, _>("content_sha256")?)?,
            byte_len: byte_len_i64.max(0) as u64,
            updated_by_task_id,
            updated_by_epoch,
            updated_at: parse_ts(&updated_str)?,
        })
    }

    async fn fetch_task_for_tenant_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<StoredTask, StateError> {
        let row = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                    priority, idempotency_key, request_digest, input_json, output_json,
                    budget_limits_json, budget_usage_json, created_at, updated_at,
                    execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                    deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy
             FROM tasks WHERE task_id = ?1 AND tenant_id = ?2",
        )
        .bind(task_id.as_uuid().to_string())
        .bind(tenant_id.as_str())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("task {task_id} not found")))?;
        row_to_stored_task(&row)
    }

    pub(super) async fn register_workspace_impl(
        &self,
        params: crate::store::RegisterWorkspaceParams,
    ) -> Result<crate::store::StoredWorkspace, StateError> {
        let mut tx = self.begin_immediate().await?;
        let created_str = fmt_ts(params.now)?;
        let policy_str = params.enforcement_policy.as_str();
        sqlx::query(
            "INSERT INTO workspaces (workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(params.workspace_id.as_uuid().to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.project_id.as_deref())
        .bind(&params.name)
        .bind(&params.root_path)
        .bind(policy_str)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            &params.tenant_id,
            WorkflowId::from_uuid(Uuid::nil()),
            None,
            None,
            ExecutionMode::Live,
            EventKind::WorkspaceRegistered,
            serde_json::json!({
                "workspace_id": params.workspace_id.to_string(),
                "project_id": params.project_id,
                "name": params.name,
                "root_path": params.root_path,
                "enforcement_policy": policy_str,
            }),
            params.now,
        )
        .await?;
        tx.commit().await?;

        Ok(crate::store::StoredWorkspace {
            workspace_id: params.workspace_id,
            tenant_id: params.tenant_id,
            project_id: params.project_id,
            name: params.name,
            root_path: params.root_path,
            enforcement_policy: params.enforcement_policy,
            created_at: params.now,
        })
    }

    pub(super) async fn get_workspace_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
    ) -> Result<Option<crate::store::StoredWorkspace>, StateError> {
        let row = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = ?1 AND workspace_id = ?2",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(Self::row_to_stored_workspace).transpose()
    }

    pub(super) async fn list_workspaces_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredWorkspace>, StateError> {
        let rows = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = ?1 ORDER BY created_at DESC LIMIT 1000",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(Self::row_to_stored_workspace).collect()
    }

    pub(super) async fn list_workspace_files_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
    ) -> Result<Vec<crate::store::StoredWorkspaceFile>, StateError> {
        let rows = sqlx::query(
            "SELECT workspace_id, tenant_id, rel_path, file_version, content_sha256, byte_len,
                    updated_by_task_id, updated_by_epoch, updated_at
             FROM workspace_files WHERE tenant_id = ?1 AND workspace_id = ?2
             ORDER BY rel_path ASC LIMIT 10000",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter()
            .map(Self::row_to_stored_workspace_file)
            .collect()
    }

    pub(super) async fn record_workspace_read_impl(
        &self,
        params: crate::store::RecordWorkspaceReadParams,
    ) -> Result<(), StateError> {
        let norm_path = orbit_core::normalize_workspace_rel_path(&params.rel_path)?;
        let mut tx = self.begin_immediate().await?;

        let ws_exists: Option<String> = sqlx::query_scalar(
            "SELECT workspace_id FROM workspaces WHERE tenant_id = ?1 AND workspace_id = ?2",
        )
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
        if ws_exists.is_none() {
            return Err(CoreError::WorkspaceNotFound {
                workspace_id: params.workspace_id.to_string(),
            }
            .into());
        }

        let task =
            Self::fetch_task_for_tenant_in_tx(&mut tx, &params.tenant_id, params.task_id).await?;
        if let Err(err) = task.record.verify_epoch(params.attempt_epoch) {
            Self::append_workspace_event_tx(
                &mut tx,
                &params.tenant_id,
                task.record.workflow_id,
                Some(task.record.id),
                Some(task.record.attempt_epoch),
                task.execution_mode,
                EventKind::ZombieEpochRejected,
                serde_json::json!({
                    "expected_epoch": task.record.attempt_epoch,
                    "presented_epoch": params.attempt_epoch,
                    "op": "record_workspace_read",
                }),
                params.now,
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        let recorded_str = fmt_ts(params.now)?;
        sqlx::query(
            "INSERT INTO workspace_read_sets
                (tenant_id, workspace_id, task_id, attempt_epoch, rel_path, observed_version, observed_sha256, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(task_id, attempt_epoch, rel_path) DO UPDATE SET
                workspace_id = excluded.workspace_id,
                observed_version = excluded.observed_version,
                observed_sha256 = excluded.observed_sha256,
                recorded_at = excluded.recorded_at",
        )
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(&norm_path)
        .bind(params.observed_version as i64)
        .bind(params.observed_sha256.as_ref().map(|d| d.as_str()))
        .bind(&recorded_str)
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            &params.tenant_id,
            task.record.workflow_id,
            Some(params.task_id),
            Some(params.attempt_epoch),
            task.execution_mode,
            EventKind::WorkspaceReadRecorded,
            serde_json::json!({
                "workspace_id": params.workspace_id.to_string(),
                "rel_path": norm_path,
                "observed_version": params.observed_version,
            }),
            params.now,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn commit_workspace_patch_atomic_impl(
        &self,
        params: crate::store::CommitWorkspacePatchParams,
    ) -> Result<crate::store::CommitWorkspacePatchOutcome, StateError> {
        let mut normalized_ops = Vec::with_capacity(params.ops.len());
        for op in params.ops {
            match op {
                orbit_core::WorkspacePatchOp::Upsert {
                    rel_path,
                    content_sha256,
                    byte_len,
                    content_base64,
                } => {
                    normalized_ops.push(orbit_core::WorkspacePatchOp::Upsert {
                        rel_path: orbit_core::normalize_workspace_rel_path(&rel_path)?,
                        content_sha256,
                        byte_len,
                        content_base64,
                    });
                }
                orbit_core::WorkspacePatchOp::Delete { rel_path } => {
                    normalized_ops.push(orbit_core::WorkspacePatchOp::Delete {
                        rel_path: orbit_core::normalize_workspace_rel_path(&rel_path)?,
                    });
                }
            }
        }

        let mut tx = self.begin_immediate().await?;

        let ws_row = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = ?1 AND workspace_id = ?2",
        )
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| CoreError::WorkspaceNotFound {
            workspace_id: params.workspace_id.to_string(),
        })?;
        let ws = Self::row_to_stored_workspace(&ws_row)?;
        orbit_core::check_enforcement_tier(ws.enforcement_policy, params.sandbox_enforcement_tier)?;

        let mut task =
            Self::fetch_task_for_tenant_in_tx(&mut tx, &params.tenant_id, params.task_id).await?;
        if let Err(err) = task.record.verify_epoch(params.attempt_epoch) {
            Self::append_workspace_event_tx(
                &mut tx,
                &params.tenant_id,
                task.record.workflow_id,
                Some(task.record.id),
                Some(task.record.attempt_epoch),
                task.execution_mode,
                EventKind::ZombieEpochRejected,
                serde_json::json!({
                    "expected_epoch": task.record.attempt_epoch,
                    "presented_epoch": params.attempt_epoch,
                    "op": "commit_workspace_patch",
                }),
                params.now,
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }
        if task.record.state == TaskState::Quarantined {
            return Err(CoreError::TaskQuarantined {
                task_id: task.record.id,
                reason: task
                    .record
                    .last_transition_reason
                    .unwrap_or_else(|| "task is quarantined".to_string()),
            }
            .into());
        }

        let read_rows = sqlx::query(
            "SELECT rel_path, observed_version, observed_sha256
             FROM workspace_read_sets
             WHERE tenant_id = ?1 AND workspace_id = ?2 AND task_id = ?3 AND attempt_epoch = ?4",
        )
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .fetch_all(&mut *tx)
        .await?;
        let mut read_set = Vec::with_capacity(read_rows.len());
        for r in read_rows {
            let observed_sha256 = r
                .try_get::<Option<String>, _>("observed_sha256")?
                .map(ContentDigest::new)
                .transpose()?;
            read_set.push(orbit_core::WorkspaceReadEntry {
                rel_path: r.try_get("rel_path")?,
                observed_version: r.try_get::<i64, _>("observed_version")?.max(0) as u64,
                observed_sha256,
            });
        }

        let file_rows = sqlx::query(
            "SELECT workspace_id, tenant_id, rel_path, file_version, content_sha256, byte_len,
                    updated_by_task_id, updated_by_epoch, updated_at
             FROM workspace_files WHERE tenant_id = ?1 AND workspace_id = ?2",
        )
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        let mut stored_files: BTreeMap<String, crate::store::StoredWorkspaceFile> = BTreeMap::new();
        let mut current_versions: BTreeMap<String, orbit_core::WorkspaceFileVersion> =
            BTreeMap::new();
        for r in &file_rows {
            let sf = Self::row_to_stored_workspace_file(r)?;
            current_versions.insert(
                sf.rel_path.clone(),
                orbit_core::WorkspaceFileVersion {
                    rel_path: sf.rel_path.clone(),
                    file_version: sf.file_version,
                    content_sha256: sf.content_sha256.clone(),
                    byte_len: sf.byte_len,
                    updated_by_task_id: sf.updated_by_task_id,
                    updated_by_epoch: sf.updated_by_epoch,
                },
            );
            stored_files.insert(sf.rel_path.clone(), sf);
        }

        let key_prefix = format!("workspace:{}:", params.workspace_id);
        let like_pattern = format!("{key_prefix}%");
        let lease_rows = sqlx::query(
            "SELECT resource_key, holder_task_id, attempt_epoch, expires_at
             FROM leases WHERE resource_key LIKE ?1",
        )
        .bind(&like_pattern)
        .fetch_all(&mut *tx)
        .await?;
        let mut active_reservation_holders: BTreeMap<String, (TaskId, AttemptEpoch)> =
            BTreeMap::new();
        for lr in lease_rows {
            let exp = parse_ts(&lr.try_get::<String, _>("expires_at")?)?;
            if exp <= params.now {
                continue;
            }
            let rkey: String = lr.try_get("resource_key")?;
            if let Some(rel_path) = rkey.strip_prefix(&key_prefix) {
                let holder_task = TaskId::from_uuid(parse_uuid(lr.try_get("holder_task_id")?)?);
                let holder_epoch =
                    AttemptEpoch::new(lr.try_get::<i64, _>("attempt_epoch")?.max(0) as u64);
                active_reservation_holders
                    .insert(rel_path.to_string(), (holder_task, holder_epoch));
            }
        }

        let created_str = fmt_ts(params.now)?;
        match orbit_core::validate_storm_commit(
            &read_set,
            &normalized_ops,
            &current_versions,
            &active_reservation_holders,
            &params.task_id,
            params.attempt_epoch,
        ) {
            Ok(()) => {
                let mut updated_files = Vec::new();
                for op in &normalized_ops {
                    match op {
                        orbit_core::WorkspacePatchOp::Upsert {
                            rel_path,
                            content_sha256,
                            byte_len,
                            ..
                        } => {
                            let next_ver = current_versions
                                .get(rel_path)
                                .map(|v| v.file_version)
                                .unwrap_or(0)
                                .saturating_add(1);
                            sqlx::query(
                                "INSERT INTO workspace_files
                                    (workspace_id, tenant_id, rel_path, file_version, content_sha256,
                                     byte_len, updated_by_task_id, updated_by_epoch, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                                 ON CONFLICT(workspace_id, rel_path) DO UPDATE SET
                                    tenant_id = excluded.tenant_id,
                                    file_version = excluded.file_version,
                                    content_sha256 = excluded.content_sha256,
                                    byte_len = excluded.byte_len,
                                    updated_by_task_id = excluded.updated_by_task_id,
                                    updated_by_epoch = excluded.updated_by_epoch,
                                    updated_at = excluded.updated_at",
                            )
                            .bind(params.workspace_id.as_uuid().to_string())
                            .bind(params.tenant_id.as_str())
                            .bind(rel_path)
                            .bind(next_ver as i64)
                            .bind(content_sha256.as_str())
                            .bind(*byte_len as i64)
                            .bind(params.task_id.as_uuid().to_string())
                            .bind(params.attempt_epoch.as_u64() as i64)
                            .bind(&created_str)
                            .execute(&mut *tx)
                            .await?;

                            current_versions.insert(
                                rel_path.clone(),
                                orbit_core::WorkspaceFileVersion {
                                    rel_path: rel_path.clone(),
                                    file_version: next_ver,
                                    content_sha256: content_sha256.clone(),
                                    byte_len: *byte_len,
                                    updated_by_task_id: Some(params.task_id),
                                    updated_by_epoch: Some(params.attempt_epoch),
                                },
                            );
                            updated_files.push(crate::store::StoredWorkspaceFile {
                                workspace_id: params.workspace_id,
                                tenant_id: params.tenant_id.clone(),
                                rel_path: rel_path.clone(),
                                file_version: next_ver,
                                content_sha256: content_sha256.clone(),
                                byte_len: *byte_len,
                                updated_by_task_id: Some(params.task_id),
                                updated_by_epoch: Some(params.attempt_epoch),
                                updated_at: params.now,
                            });
                        }
                        orbit_core::WorkspacePatchOp::Delete { rel_path } => {
                            sqlx::query(
                                "DELETE FROM workspace_files
                                 WHERE tenant_id = ?1 AND workspace_id = ?2 AND rel_path = ?3",
                            )
                            .bind(params.tenant_id.as_str())
                            .bind(params.workspace_id.as_uuid().to_string())
                            .bind(rel_path)
                            .execute(&mut *tx)
                            .await?;
                            current_versions.remove(rel_path);
                        }
                    }

                    let res_key = orbit_core::workspace_lease_resource_key(
                        &params.workspace_id,
                        op.rel_path(),
                    );
                    sqlx::query(
                        "DELETE FROM leases
                         WHERE resource_key = ?1 AND holder_task_id = ?2 AND attempt_epoch = ?3",
                    )
                    .bind(&res_key)
                    .bind(params.task_id.as_uuid().to_string())
                    .bind(params.attempt_epoch.as_u64() as i64)
                    .execute(&mut *tx)
                    .await?;
                }

                sqlx::query(
                    "INSERT INTO workspace_commits
                        (commit_id, tenant_id, workspace_id, task_id, attempt_epoch,
                         base_tree_sha, post_tree_sha, diff_artifact_ref,
                         sandbox_enforcement_tier, status, conflict_details_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'applied', NULL, ?10)",
                )
                .bind(params.commit_id.to_string())
                .bind(params.tenant_id.as_str())
                .bind(params.workspace_id.as_uuid().to_string())
                .bind(params.task_id.as_uuid().to_string())
                .bind(params.attempt_epoch.as_u64() as i64)
                .bind(params.base_tree_sha.as_deref())
                .bind(params.post_tree_sha.as_deref())
                .bind(params.diff_artifact_ref.as_deref())
                .bind(params.sandbox_enforcement_tier.as_str())
                .bind(&created_str)
                .execute(&mut *tx)
                .await?;

                Self::append_workspace_event_tx(
                    &mut tx,
                    &params.tenant_id,
                    task.record.workflow_id,
                    Some(params.task_id),
                    Some(params.attempt_epoch),
                    task.execution_mode,
                    EventKind::WorkspaceCommitApplied,
                    serde_json::json!({
                        "commit_id": params.commit_id.to_string(),
                        "workspace_id": params.workspace_id.to_string(),
                        "ops_count": normalized_ops.len(),
                        "sandbox_enforcement_tier": params.sandbox_enforcement_tier.as_str(),
                    }),
                    params.now,
                )
                .await?;
                tx.commit().await?;

                Ok(crate::store::CommitWorkspacePatchOutcome::Applied {
                    commit: crate::store::StoredWorkspaceCommit {
                        commit_id: params.commit_id,
                        tenant_id: params.tenant_id,
                        workspace_id: params.workspace_id,
                        task_id: params.task_id,
                        attempt_epoch: params.attempt_epoch,
                        base_tree_sha: params.base_tree_sha,
                        post_tree_sha: params.post_tree_sha,
                        diff_artifact_ref: params.diff_artifact_ref,
                        sandbox_enforcement_tier: params.sandbox_enforcement_tier,
                        status: "applied".to_string(),
                        conflict_details: Vec::new(),
                        created_at: params.now,
                    },
                    updated_files,
                })
            }
            Err(conflicts) => {
                let conflict_json = serde_json::to_string(&conflicts)?;
                sqlx::query(
                    "INSERT INTO workspace_commits
                        (commit_id, tenant_id, workspace_id, task_id, attempt_epoch,
                         base_tree_sha, post_tree_sha, diff_artifact_ref,
                         sandbox_enforcement_tier, status, conflict_details_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'conflicted', ?10, ?11)",
                )
                .bind(params.commit_id.to_string())
                .bind(params.tenant_id.as_str())
                .bind(params.workspace_id.as_uuid().to_string())
                .bind(params.task_id.as_uuid().to_string())
                .bind(params.attempt_epoch.as_u64() as i64)
                .bind(params.base_tree_sha.as_deref())
                .bind(params.post_tree_sha.as_deref())
                .bind(params.diff_artifact_ref.as_deref())
                .bind(params.sandbox_enforcement_tier.as_str())
                .bind(&conflict_json)
                .bind(&created_str)
                .execute(&mut *tx)
                .await?;

                if task.record.state == TaskState::Running {
                    let prev_state = task.record.state;
                    let reason = format!(
                        "workspace {} commit {} conflicted ({} conflicts)",
                        params.workspace_id,
                        params.commit_id,
                        conflicts.len()
                    );
                    task.record.transition(
                        TaskTransitionTrigger::WorkspaceConflicted {
                            reason: reason.clone(),
                        },
                        params.now,
                    )?;
                    sqlx::query(
                        "UPDATE tasks SET status = 'conflicted', updated_at = ?1
                         WHERE task_id = ?2 AND tenant_id = ?3",
                    )
                    .bind(&created_str)
                    .bind(params.task_id.as_uuid().to_string())
                    .bind(params.tenant_id.as_str())
                    .execute(&mut *tx)
                    .await?;
                    Self::append_workspace_event_tx(
                        &mut tx,
                        &params.tenant_id,
                        task.record.workflow_id,
                        Some(params.task_id),
                        Some(params.attempt_epoch),
                        task.execution_mode,
                        EventKind::TaskStateChanged,
                        serde_json::json!({
                            "from": prev_state,
                            "to": TaskState::Conflicted,
                            "reason": reason,
                        }),
                        params.now,
                    )
                    .await?;
                }

                let ttl_secs = params.reservation_ttl_secs.max(1);
                let expires_at = params.now + TimeDuration::seconds(ttl_secs as i64);
                let exp_str = fmt_ts(expires_at)?;
                let mut granted_reservation_keys = Vec::new();
                let mut seen_targets = std::collections::BTreeSet::new();
                for op in &normalized_ops {
                    let path = op.rel_path();
                    if !seen_targets.insert(path.to_string()) {
                        continue;
                    }
                    if let Some((holder_task, holder_epoch)) = active_reservation_holders.get(path)
                    {
                        if (*holder_task, *holder_epoch) != (params.task_id, params.attempt_epoch) {
                            continue;
                        }
                    }
                    let res_key =
                        orbit_core::workspace_lease_resource_key(&params.workspace_id, path);
                    let prev_max_opt: Option<i64> = sqlx::query_scalar(
                        "SELECT last_fencing_token FROM lease_tokens WHERE resource_key = ?1",
                    )
                    .bind(&res_key)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let new_token =
                        prev_max_opt.map_or(1u64, |p| (p.max(0) as u64).saturating_add(1));
                    sqlx::query(
                        "INSERT INTO lease_tokens (resource_key, last_fencing_token)
                         VALUES (?1, ?2)
                         ON CONFLICT(resource_key) DO UPDATE SET
                            last_fencing_token = excluded.last_fencing_token",
                    )
                    .bind(&res_key)
                    .bind(new_token as i64)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query(
                        "INSERT INTO leases
                            (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(resource_key) DO UPDATE SET
                            workflow_id = excluded.workflow_id,
                            holder_task_id = excluded.holder_task_id,
                            attempt_epoch = excluded.attempt_epoch,
                            fencing_token = excluded.fencing_token,
                            acquired_at = excluded.acquired_at,
                            expires_at = excluded.expires_at",
                    )
                    .bind(&res_key)
                    .bind(task.record.workflow_id.as_uuid().to_string())
                    .bind(params.task_id.as_uuid().to_string())
                    .bind(params.attempt_epoch.as_u64() as i64)
                    .bind(new_token as i64)
                    .bind(&created_str)
                    .bind(&exp_str)
                    .execute(&mut *tx)
                    .await?;

                    Self::append_workspace_event_tx(
                        &mut tx,
                        &params.tenant_id,
                        task.record.workflow_id,
                        Some(params.task_id),
                        Some(params.attempt_epoch),
                        task.execution_mode,
                        EventKind::WorkspaceReservationGranted,
                        serde_json::json!({
                            "workspace_id": params.workspace_id.to_string(),
                            "resource_key": res_key,
                            "fencing_token": new_token,
                            "expires_at": exp_str,
                        }),
                        params.now,
                    )
                    .await?;
                    granted_reservation_keys.push(res_key);
                }

                let reservation_expires_at =
                    (!granted_reservation_keys.is_empty()).then_some(expires_at);
                Self::append_workspace_event_tx(
                    &mut tx,
                    &params.tenant_id,
                    task.record.workflow_id,
                    Some(params.task_id),
                    Some(params.attempt_epoch),
                    task.execution_mode,
                    EventKind::WorkspaceCommitConflicted,
                    serde_json::json!({
                        "commit_id": params.commit_id.to_string(),
                        "workspace_id": params.workspace_id.to_string(),
                        "conflicts": conflicts,
                        "granted_reservation_keys": granted_reservation_keys,
                    }),
                    params.now,
                )
                .await?;
                tx.commit().await?;

                let mut relevant_paths = std::collections::BTreeSet::new();
                for c in &conflicts {
                    relevant_paths.insert(c.rel_path.clone());
                }
                for re in &read_set {
                    relevant_paths.insert(re.rel_path.clone());
                }
                let current_files = relevant_paths
                    .into_iter()
                    .filter_map(|p| stored_files.remove(&p))
                    .collect();

                Ok(crate::store::CommitWorkspacePatchOutcome::Conflicted {
                    commit: crate::store::StoredWorkspaceCommit {
                        commit_id: params.commit_id,
                        tenant_id: params.tenant_id,
                        workspace_id: params.workspace_id,
                        task_id: params.task_id,
                        attempt_epoch: params.attempt_epoch,
                        base_tree_sha: params.base_tree_sha,
                        post_tree_sha: params.post_tree_sha,
                        diff_artifact_ref: params.diff_artifact_ref,
                        sandbox_enforcement_tier: params.sandbox_enforcement_tier,
                        status: "conflicted".to_string(),
                        conflict_details: conflicts.clone(),
                        created_at: params.now,
                    },
                    conflicts,
                    current_files,
                    granted_reservation_keys,
                    reservation_expires_at,
                })
            }
        }
    }

    pub(super) async fn quarantine_task_atomic_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;
        let mut task = Self::fetch_task_for_tenant_in_tx(&mut tx, tenant_id, task_id).await?;
        let prev_state = task.record.state;
        task.record.transition(
            TaskTransitionTrigger::Quarantined {
                reason: reason.to_string(),
            },
            now,
        )?;
        let now_str = fmt_ts(now)?;
        sqlx::query(
            "UPDATE tasks SET status = 'quarantined', updated_at = ?1
             WHERE task_id = ?2 AND tenant_id = ?3",
        )
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "DELETE FROM leases WHERE holder_task_id = ?1 AND resource_key LIKE 'workspace:%'",
        )
        .bind(task_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            tenant_id,
            task.record.workflow_id,
            Some(task_id),
            Some(task.record.attempt_epoch),
            task.execution_mode,
            EventKind::TaskQuarantined,
            serde_json::json!({
                "from": prev_state,
                "reason": reason,
            }),
            now,
        )
        .await?;
        Self::append_workspace_event_tx(
            &mut tx,
            tenant_id,
            task.record.workflow_id,
            Some(task_id),
            Some(task.record.attempt_epoch),
            task.execution_mode,
            EventKind::TaskStateChanged,
            serde_json::json!({
                "from": prev_state,
                "to": TaskState::Quarantined,
                "reason": reason,
            }),
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(task)
    }

    pub(super) async fn clear_task_quarantine_atomic_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        now: OffsetDateTime,
    ) -> Result<StoredTask, StateError> {
        let mut tx = self.begin_immediate().await?;
        let mut task = Self::fetch_task_for_tenant_in_tx(&mut tx, tenant_id, task_id).await?;
        if task.record.state != TaskState::Quarantined {
            return Err(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Queued,
                reason: "clear_task_quarantine requires task to be QUARANTINED".to_string(),
            }
            .into());
        }
        let prev_state = task.record.state;
        task.record
            .transition(TaskTransitionTrigger::QuarantineCleared, now)?;
        let now_str = fmt_ts(now)?;
        sqlx::query(
            "UPDATE tasks
             SET status = 'queued', updated_at = ?1, queued_at = COALESCE(queued_at, ?1)
             WHERE task_id = ?2 AND tenant_id = ?3",
        )
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            tenant_id,
            task.record.workflow_id,
            Some(task_id),
            Some(task.record.attempt_epoch),
            task.execution_mode,
            EventKind::TaskQuarantineCleared,
            serde_json::json!({
                "from": prev_state,
                "to": TaskState::Queued,
            }),
            now,
        )
        .await?;
        Self::append_workspace_event_tx(
            &mut tx,
            tenant_id,
            task.record.workflow_id,
            Some(task_id),
            Some(task.record.attempt_epoch),
            task.execution_mode,
            EventKind::TaskStateChanged,
            serde_json::json!({
                "from": prev_state,
                "to": TaskState::Queued,
                "reason": "quarantine_cleared",
            }),
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(task)
    }
}
