//! PostgreSQL `PostgresStore` coord operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl PostgresStore {
    pub(super) async fn upsert_worker_impl(
        &self,
        worker_id: Uuid,
        runtime: &str,
        pid: u32,
        status: &str,
        capabilities_tags: &[String],
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO workers (worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6) \
             ON CONFLICT (worker_id) DO UPDATE SET \
               runtime = EXCLUDED.runtime, \
               pid = EXCLUDED.pid, \
               status = EXCLUDED.status, \
               capabilities_tags_json = EXCLUDED.capabilities_tags_json, \
               last_heartbeat_at = EXCLUDED.last_heartbeat_at",
        )
        .bind(worker_id.to_string())
        .bind(runtime)
        .bind(pid as i64)
        .bind(status)
        .bind(serde_json::to_string(capabilities_tags)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn heartbeat_worker_impl(
        &self,
        worker_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE workers SET last_heartbeat_at = $1 WHERE worker_id = $2")
            .bind(format_ts(now)?)
            .bind(worker_id.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_workers_impl(&self) -> Result<Vec<StoredWorker>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM workers ORDER BY registered_at ASC LIMIT 1000")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let labels_str: String = r
                .try_get("labels_json")
                .unwrap_or_else(|_| "{}".to_string());
            let cpu_f32: Option<f32> = r
                .try_get::<Option<f32>, _>("cpu_load_pct")
                .ok()
                .flatten()
                .or_else(|| {
                    r.try_get::<Option<f64>, _>("cpu_load_pct")
                        .ok()
                        .flatten()
                        .map(|v| v as f32)
                });
            let mem_i64: Option<i64> = r.try_get("memory_rss_bytes").unwrap_or(None);
            out.push(StoredWorker {
                worker_id: parse_uuid_str(&r.try_get::<String, _>("worker_id")?)?,
                runtime: r.try_get("runtime")?,
                pid: r.try_get::<i64, _>("pid")? as u32,
                status: r.try_get("status")?,
                capabilities_tags: serde_json::from_str(
                    &r.try_get::<String, _>("capabilities_tags_json")?,
                )?,
                last_heartbeat_at: parse_ts(&r.try_get::<String, _>("last_heartbeat_at")?)?,
                registered_at: parse_ts(&r.try_get::<String, _>("registered_at")?)?,
                is_remote: r.try_get::<bool, _>("is_remote").unwrap_or(false),
                hostname: r.try_get("hostname").unwrap_or(None),
                labels: serde_json::from_str(&labels_str).unwrap_or_default(),
                max_concurrency: r.try_get::<i32, _>("max_concurrency").unwrap_or(1).max(1) as u32,
                active_tasks: r.try_get::<i32, _>("active_tasks").unwrap_or(0).max(0) as u32,
                cpu_load_pct: cpu_f32,
                memory_rss_bytes: mem_i64.and_then(|v| u64::try_from(v).ok()),
                draining: r.try_get::<bool, _>("draining").unwrap_or(false),
            });
        }
        Ok(out)
    }

    pub(super) async fn upsert_worker_full_impl(
        &self,
        params: &crate::store::WorkerRegistrationParams,
    ) -> Result<(), StateError> {
        let now_str = format_ts(params.now)?;
        let tags_json = serde_json::to_string(&params.capabilities_tags)?;
        let labels_json = serde_json::to_string(&params.labels)?;
        let mem_i64: Option<i64> = params.memory_rss_bytes.map(|v| v as i64);
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO workers (
                worker_id, runtime, pid, status, capabilities_tags_json, last_heartbeat_at, registered_at,
                is_remote, hostname, labels_json, max_concurrency, active_tasks, cpu_load_pct, memory_rss_bytes, draining
             ) VALUES ($1, $2, $3, $4, $5, $6, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             ON CONFLICT (worker_id) DO UPDATE SET
                runtime = EXCLUDED.runtime,
                pid = EXCLUDED.pid,
                status = EXCLUDED.status,
                capabilities_tags_json = EXCLUDED.capabilities_tags_json,
                last_heartbeat_at = EXCLUDED.last_heartbeat_at,
                is_remote = EXCLUDED.is_remote,
                hostname = EXCLUDED.hostname,
                labels_json = EXCLUDED.labels_json,
                max_concurrency = EXCLUDED.max_concurrency,
                active_tasks = EXCLUDED.active_tasks,
                cpu_load_pct = EXCLUDED.cpu_load_pct,
                memory_rss_bytes = EXCLUDED.memory_rss_bytes,
                draining = EXCLUDED.draining",
        )
        .bind(params.worker_id.to_string())
        .bind(&params.runtime)
        .bind(params.pid as i64)
        .bind(&params.status)
        .bind(tags_json)
        .bind(&now_str)
        .bind(params.is_remote)
        .bind(&params.hostname)
        .bind(labels_json)
        .bind(params.max_concurrency.max(1) as i32)
        .bind(params.active_tasks as i32)
        .bind(params.cpu_load_pct)
        .bind(mem_i64)
        .bind(params.draining)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn update_worker_heartbeat_impl(
        &self,
        worker_id: Uuid,
        telemetry: &crate::store::WorkerTelemetryUpdate,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mem_i64: Option<i64> = telemetry.memory_rss_bytes.map(|v| v as i64);
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE workers
             SET last_heartbeat_at = $1, active_tasks = $2, cpu_load_pct = $3, memory_rss_bytes = $4
             WHERE worker_id = $5",
        )
        .bind(format_ts(now)?)
        .bind(telemetry.active_tasks as i32)
        .bind(telemetry.cpu_load_pct)
        .bind(mem_i64)
        .bind(worker_id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn set_worker_draining_impl(
        &self,
        worker_id: Uuid,
        draining: bool,
        now: OffsetDateTime,
    ) -> Result<StoredWorker, StateError> {
        let wid_str = worker_id.to_string();
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("UPDATE workers SET draining = $1 WHERE worker_id = $2")
            .bind(draining)
            .bind(&wid_str)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "worker {worker_id} not found"
            )));
        }
        let detail = serde_json::json!({ "worker_id": wid_str, "draining": draining });
        insert_event_tx(
            &mut tx,
            RecordEventParams {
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
        let owner = self
            .get_task(params.owner_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("barrier owner task not found".to_string()))?;
        owner.record.attempt_epoch.verify(params.owner_epoch)?;

        let watched_strs: Vec<String> = params
            .watched_task_ids
            .iter()
            .map(|t| t.as_uuid().to_string())
            .collect();
        let spec = BarrierSpec {
            barrier_id: params.barrier_id,
            workflow_id: owner.record.workflow_id,
            owner_task_id: params.owner_task_id,
            watched_task_ids: params.watched_task_ids.clone(),
            quorum_count: params.quorum_count,
            on_timeout: params.on_timeout,
            timeout_at: params.timeout_at,
        };
        spec.validate()?;

        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO barriers \
             (barrier_id, workflow_id, owner_task_id, barrier_key, watched_task_ids_json, \
              quorum_count, on_timeout, timeout_at, status, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'waiting', $9)",
        )
        .bind(params.barrier_id.as_uuid().to_string())
        .bind(owner.record.workflow_id.as_uuid().to_string())
        .bind(params.owner_task_id.as_uuid().to_string())
        .bind(&params.barrier_key)
        .bind(serde_json::to_string(&watched_strs)?)
        .bind(params.quorum_count as i32)
        .bind(barrier_timeout_to_str(params.on_timeout))
        .bind(params.timeout_at.map(format_ts).transpose()?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        self.get_barrier(params.barrier_id)
            .await?
            .ok_or_else(|| StateError::NotFound("created barrier missing".to_string()))
    }

    pub(super) async fn get_barrier_impl(
        &self,
        barrier_id: BarrierId,
    ) -> Result<Option<StoredBarrier>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM barriers WHERE barrier_id = $1")
            .bind(barrier_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_barrier).transpose()
    }

    pub(super) async fn get_barrier_results_for_task_impl(
        &self,
        owner_task_id: TaskId,
    ) -> Result<serde_json::Value, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT barrier_key, barrier_id, result_json FROM barriers WHERE owner_task_id = $1 LIMIT 500",
        )
        .bind(owner_task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut map = serde_json::Map::new();
        for r in rows {
            let key = r
                .try_get::<Option<String>, _>("barrier_key")?
                .unwrap_or(r.try_get::<String, _>("barrier_id")?);
            let val: serde_json::Value = r
                .try_get::<Option<String>, _>("result_json")?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or(serde_json::Value::Null);
            map.insert(key, val);
        }
        Ok(serde_json::Value::Object(map))
    }

    pub(super) async fn read_shared_state_impl(
        &self,
        params: ReadStateParams,
    ) -> Result<Option<StoredStateEntry>, StateError> {
        let scope_str = scope_to_str(params.scope);
        let row = if let Some(ref tid) = params.tenant_id {
            let mut tx = self.begin_tenant_tx(tid.as_str()).await?;
            let r = sqlx::query(
                "SELECT * FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND tenant_id = $4",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .bind(tid.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            r
        } else {
            let mut tx = self.begin_system_tx().await?;
            let r = sqlx::query(
                "SELECT * FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            r
        };
        let Some(r) = row else {
            return Ok(None);
        };
        let expires_at = r
            .try_get::<Option<String>, _>("expires_at")?
            .map(|s| parse_ts(&s))
            .transpose()?;
        if expires_at.is_some_and(|e| e <= params.now) {
            return Ok(None);
        }
        let acl: StateAcl = serde_json::from_str(&r.try_get::<String, _>("acl_json")?)?;
        let principal_refs: Vec<&str> = params
            .caller
            .principals
            .iter()
            .map(String::as_str)
            .collect();
        authorize_state_read_any(&acl, &principal_refs)?;
        let pref: PayloadRef = serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
        let offloaded = matches!(pref, PayloadRef::Blob { .. });
        let value = match &pref {
            PayloadRef::Inline { body, .. } => {
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null)
            }
            PayloadRef::Blob {
                digest, byte_len, ..
            } => json!({
                "_offloaded": true,
                "artifact_uri": format!("orbit://artifact/{}", digest.as_str()),
                "byte_len": byte_len,
            }),
        };
        Ok(Some(StoredStateEntry {
            scope: params.scope,
            scope_id: params.scope_id,
            key: params.key,
            version: r.try_get::<i64, _>("version")? as u64,
            value,
            acl,
            conflict_policy: str_to_conflict_policy(&r.try_get::<String, _>("conflict_policy")?),
            taint_state: serde_json::from_str(&r.try_get::<String, _>("taint_state_json")?)?,
            offloaded,
            payload_ref: Some(pref),
            expires_at,
            updated_by_task_id: r
                .try_get::<Option<String>, _>("updated_by_task_id")?
                .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                .transpose()?,
            updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            summary: {
                let s: String = r.try_get("summary").unwrap_or_default();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            },
            tags: serde_json::from_str(
                &r.try_get::<String, _>("tags_json")
                    .unwrap_or_else(|_| "[]".to_string()),
            )
            .unwrap_or_default(),
        }))
    }

    pub(super) async fn list_shared_state_impl(
        &self,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = match (scope, scope_id) {
            (Some(sc), Some(sid)) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 ORDER BY state_key ASC LIMIT 1000",
                )
                .bind(scope_to_str(sc))
                .bind(sid)
                .fetch_all(&mut *tx)
                .await?
            }
            _ => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state ORDER BY scope_kind ASC, scope_id ASC, state_key ASC LIMIT 1000",
                )
                .fetch_all(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        Self::map_pg_shared_state_summary_rows(rows, now)
    }

    pub(super) async fn list_shared_state_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        scope: Option<StateScope>,
        scope_id: Option<String>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = match (scope, scope_id) {
            (Some(sc), Some(sid)) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state WHERE tenant_id = $1 AND scope_kind = $2 AND scope_id = $3 ORDER BY state_key ASC LIMIT 1000",
                )
                .bind(tenant_id.as_str())
                .bind(scope_to_str(sc))
                .bind(sid)
                .fetch_all(&mut *tx)
                .await?
            }
            (Some(sc), None) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state WHERE tenant_id = $1 AND scope_kind = $2 ORDER BY scope_id ASC, state_key ASC LIMIT 1000",
                )
                .bind(tenant_id.as_str())
                .bind(scope_to_str(sc))
                .fetch_all(&mut *tx)
                .await?
            }
            (None, Some(sid)) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state WHERE tenant_id = $1 AND scope_id = $2 ORDER BY scope_kind ASC, state_key ASC LIMIT 1000",
                )
                .bind(tenant_id.as_str())
                .bind(sid)
                .fetch_all(&mut *tx)
                .await?
            }
            (None, None) => {
                sqlx::query(
                    "SELECT scope_kind, scope_id, state_key, version, conflict_policy, expires_at, updated_at, payload_ref_json, summary, tags_json \
                     FROM shared_state WHERE tenant_id = $1 ORDER BY scope_kind ASC, scope_id ASC, state_key ASC LIMIT 1000",
                )
                .bind(tenant_id.as_str())
                .fetch_all(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        Self::map_pg_shared_state_summary_rows(rows, now)
    }

    fn map_pg_shared_state_summary_rows(
        rows: Vec<sqlx::postgres::PgRow>,
        now: OffsetDateTime,
    ) -> Result<Vec<StoredStateSummary>, StateError> {
        let mut out = Vec::new();
        for r in rows {
            let expires_at = r
                .try_get::<Option<String>, _>("expires_at")?
                .map(|s| parse_ts(&s))
                .transpose()?;
            if expires_at.is_some_and(|e| e <= now) {
                continue;
            }
            let pref: PayloadRef =
                serde_json::from_str(&r.try_get::<String, _>("payload_ref_json")?)?;
            let sum_raw: String = r.try_get("summary").unwrap_or_default();
            let tags: Vec<String> = serde_json::from_str(
                &r.try_get::<String, _>("tags_json")
                    .unwrap_or_else(|_| "[]".to_string()),
            )
            .unwrap_or_default();
            out.push(StoredStateSummary {
                scope: str_to_scope(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                version: r.try_get::<i64, _>("version")? as u64,
                conflict_policy: str_to_conflict_policy(
                    &r.try_get::<String, _>("conflict_policy")?,
                ),
                offloaded: matches!(pref, PayloadRef::Blob { .. }),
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
        let mut tx = match params.tenant_id.as_ref() {
            Some(tid) => self.begin_tenant_tx(tid.as_str()).await?,
            None => self.begin_system_tx().await?,
        };
        let entry = apply_shared_state_write_tx(
            &mut tx,
            params.scope,
            &params.scope_id,
            &params.key,
            params.value,
            params.expected_version,
            params.conflict_policy,
            params.acl,
            params.base_value,
            params.ttl_seconds,
            params.summary.as_deref(),
            &params.tags,
            params.embedding.as_deref(),
            params.embedding_model.as_deref(),
            params.tenant_id.as_ref(),
            &params.caller,
            params.now,
        )
        .await?;
        tx.commit().await?;
        Ok(entry)
    }

    pub(super) async fn delete_shared_state_impl(
        &self,
        params: DeleteStateParams,
    ) -> Result<(), StateError> {
        let scope_str = scope_to_str(params.scope);
        let mut tx = match params.tenant_id.as_ref() {
            Some(tid) => self.begin_tenant_tx(tid.as_str()).await?,
            None => self.begin_system_tx().await?,
        };
        if let Some(exp_ver) = params.expected_version {
            let res = if let Some(ref tid) = params.tenant_id {
                sqlx::query(
                    "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND version = $4 AND tenant_id = $5",
                )
                .bind(scope_str)
                .bind(&params.scope_id)
                .bind(&params.key)
                .bind(exp_ver as i64)
                .bind(tid.as_str())
                .execute(&mut *tx)
                .await?
            } else {
                sqlx::query(
                    "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND version = $4",
                )
                .bind(scope_str)
                .bind(&params.scope_id)
                .bind(&params.key)
                .bind(exp_ver as i64)
                .execute(&mut *tx)
                .await?
            };
            if res.rows_affected() == 0 {
                tx.rollback().await?;
                return Err(StateError::Core(CoreError::ConflictStaleVersion {
                    expected: exp_ver,
                    actual: 0,
                }));
            }
        } else if let Some(ref tid) = params.tenant_id {
            sqlx::query(
                "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND tenant_id = $4",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .bind(tid.as_str())
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
            )
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(&params.key)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn commit_state_transaction_impl(
        &self,
        params: StateTxParams,
    ) -> Result<StateTxResult, StateError> {
        let mut tx = match params.tenant_id.as_ref() {
            Some(tid) => self.begin_tenant_tx(tid.as_str()).await?,
            None => self.begin_system_tx().await?,
        };
        let mut results = Vec::new();
        let mut deleted_keys = Vec::new();
        for op in params.operations {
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
                    let entry = apply_shared_state_write_tx(
                        &mut tx,
                        scope,
                        &scope_id,
                        &key,
                        value,
                        expected_version,
                        conflict_policy,
                        acl,
                        base_value,
                        ttl_seconds,
                        summary.as_deref(),
                        &tags,
                        None,
                        None,
                        params.tenant_id.as_ref(),
                        &params.caller,
                        params.now,
                    )
                    .await?;
                    results.push(entry);
                }
                StateTxOperation::Delete {
                    scope,
                    scope_id,
                    key,
                    expected_version,
                } => {
                    let scope_str = scope_to_str(scope);
                    let res = if let Some(exp) = expected_version {
                        sqlx::query(
                            "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3 AND version = $4",
                        )
                        .bind(scope_str)
                        .bind(&scope_id)
                        .bind(&key)
                        .bind(exp as i64)
                        .execute(&mut *tx)
                        .await?
                    } else {
                        sqlx::query(
                            "DELETE FROM shared_state WHERE scope_kind = $1 AND scope_id = $2 AND state_key = $3",
                        )
                        .bind(scope_str)
                        .bind(&scope_id)
                        .bind(&key)
                        .execute(&mut *tx)
                        .await?
                    };
                    if expected_version.is_some() && res.rows_affected() == 0 {
                        tx.rollback().await?;
                        return Err(StateError::Core(CoreError::ConflictStaleVersion {
                            expected: expected_version.unwrap_or(0),
                            actual: 0,
                        }));
                    }
                    deleted_keys.push(key);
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
        _scope: Option<StateScope>,
        _scope_id: Option<String>,
        _key: Option<String>,
    ) -> Result<Vec<StoredStateConflict>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            match workflow_id {
                Some(wf) => sqlx::query(
                    "SELECT * FROM state_conflicts WHERE workflow_id = $1 ORDER BY created_at DESC LIMIT 1000",
                )
                .bind(wf.as_uuid().to_string())
                .fetch_all(&mut *tx)
                .await?,
                None => {
                    sqlx::query("SELECT * FROM state_conflicts ORDER BY created_at DESC LIMIT 1000")
                        .fetch_all(&mut *tx)
                        .await?
                }
            };
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredStateConflict {
                conflict_id: parse_uuid_str(&r.try_get::<String, _>("conflict_id")?)?,
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("task_id")?)?),
                attempt_epoch: AttemptEpoch::new(r.try_get::<i64, _>("attempt_epoch")? as u64),
                scope: str_to_scope(&r.try_get::<String, _>("scope_kind")?)?,
                scope_id: r.try_get("scope_id")?,
                key: r.try_get("state_key")?,
                policy: str_to_conflict_policy(&r.try_get::<String, _>("policy")?),
                expected_version: r.try_get::<i64, _>("expected_version")? as u64,
                current_version: r.try_get::<i64, _>("current_version")? as u64,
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
        let pg_tsq = orbit_core::sanitize_pg_or_tsquery(&params.query);
        let scope_str = params.scope_kind.map(scope_to_str);

        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;

        // Resolve optional caller task + capabilities + principals for ACL & taint enforcement.
        let mut principals = params.caller.principals.clone();
        let mut reader_task_info: Option<(
            TaskId,
            WorkflowId,
            AttemptEpoch,
            ExecutionMode,
            TaintState,
            orbit_core::CapabilitySet,
        )> = None;
        if let Some(tid) = params.caller.task_id {
            let task_row = sqlx::query(
                "SELECT workflow_id, agent_id, status, attempt_epoch, execution_mode, taint_state_json
                 FROM tasks WHERE task_id = $1 FOR UPDATE",
            )
            .bind(tid.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
            let Some(tr) = task_row else {
                return Err(StateError::NotFound(format!("task {tid}")));
            };
            let current_ep = AttemptEpoch::new(tr.try_get::<i64, _>("attempt_epoch")? as u64);
            if let Some(presented) = params.caller.attempt_epoch {
                current_ep.verify(presented)?;
            }
            let wf_id =
                WorkflowId::from_uuid(parse_uuid_str(&tr.try_get::<String, _>("workflow_id")?)?);
            let agent_id: String = tr.try_get("agent_id")?;
            let mode: ExecutionMode =
                serde_json::from_value(serde_json::Value::String(tr.try_get("execution_mode")?))?;
            let taint: TaintState =
                serde_json::from_str(&tr.try_get::<String, _>("taint_state_json")?)?;
            principals.push(tid.as_uuid().to_string());
            principals.push(agent_id);

            let cap_rows = sqlx::query(
                "SELECT grant_id, capability_json, bound_params_json, expires_at, revoked_at FROM capability_grants WHERE task_id = $1",
            )
            .bind(tid.as_uuid().to_string())
            .fetch_all(&mut *tx)
            .await?;
            let mut caps = orbit_core::CapabilitySet::new();
            for cr in cap_rows {
                let gid = orbit_core::GrantId::from_uuid(parse_uuid_str(
                    &cr.try_get::<String, _>("grant_id")?,
                )?);
                let cap: orbit_core::Capability =
                    serde_json::from_str(&cr.try_get::<String, _>("capability_json")?)?;
                let bound_json = cr
                    .try_get::<Option<String>, _>("bound_params_json")
                    .ok()
                    .flatten();
                let bound_params = match bound_json {
                    Some(ref j) if !j.is_empty() => serde_json::from_str(j)?,
                    _ => std::collections::BTreeMap::new(),
                };
                let exp = parse_ts(&cr.try_get::<String, _>("expires_at")?)?;
                let rev = cr.try_get::<Option<String>, _>("revoked_at")?.is_some();
                let _ = caps.insert(orbit_core::CapabilityGrant {
                    id: gid,
                    capability: cap,
                    expires_at: exp,
                    revoked: rev,
                    bound_params,
                });
            }
            reader_task_info = Some((tid, wf_id, current_ep, mode, taint, caps));
        }

        if let Some(ref qvec) = params.query_embedding {
            if !orbit_core::validate_embedding(qvec) {
                return Err(StateError::InvalidState(format!(
                    "query_embedding must have 1..={} finite f32 values",
                    orbit_core::MAX_EMBEDDING_DIM
                )));
            }
        }
        let qdim = params.query_embedding.as_ref().map(|v| v.len() as i32);

        let lex_rows = if let Some(tsq) = pg_tsq {
            sqlx::query(
                "WITH q AS (
                    SELECT to_tsquery('english', $1) AS tsq
                 )
                 SELECT s.scope_kind, s.scope_id, s.state_key, s.version, s.acl_json,
                        s.payload_ref_json, s.taint_state_json, s.expires_at, s.updated_at,
                        s.summary, s.tags_json, s.embedding_blob,
                        ts_rank_cd(s.search_tsv, q.tsq)::double precision AS rank_score,
                        ts_headline('english', s.searchable_text, q.tsq,
                                    'MaxFragments=1, MaxWords=24, MinWords=6, StartSel=[, StopSel=]') AS match_snippet
                 FROM shared_state s, q
                 WHERE s.search_tsv @@ q.tsq
                   AND s.tenant_id = $2
                   AND ($3::text IS NULL OR s.scope_kind = $3)
                   AND ($4::text IS NULL OR s.scope_id = $4)
                 ORDER BY rank_score DESC, s.updated_at DESC
                 LIMIT $5",
            )
            .bind(tsq)
            .bind(params.tenant_id.as_str())
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(oversample)
            .fetch_all(&mut *tx)
            .await?
        } else if qdim.is_none() {
            sqlx::query(
                "SELECT s.scope_kind, s.scope_id, s.state_key, s.version, s.acl_json,
                        s.payload_ref_json, s.taint_state_json, s.expires_at, s.updated_at,
                        s.summary, s.tags_json, s.embedding_blob,
                        1.0::double precision AS rank_score,
                        NULL::text AS match_snippet
                 FROM shared_state s
                 WHERE s.tenant_id = $1
                   AND ($2::text IS NULL OR s.scope_kind = $2)
                   AND ($3::text IS NULL OR s.scope_id = $3)
                 ORDER BY s.updated_at DESC
                 LIMIT $4",
            )
            .bind(params.tenant_id.as_str())
            .bind(scope_str)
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
                        NULL::double precision AS rank_score,
                        NULL::text AS match_snippet
                 FROM shared_state s
                 WHERE s.tenant_id = $1
                   AND ($2::text IS NULL OR s.scope_kind = $2)
                   AND ($3::text IS NULL OR s.scope_id = $3)
                   AND s.embedding_dim = $4
                   AND s.embedding_blob IS NOT NULL
                 ORDER BY s.updated_at DESC
                 LIMIT 512",
            )
            .bind(params.tenant_id.as_str())
            .bind(scope_str)
            .bind(&params.scope_id)
            .bind(dim)
            .fetch_all(&mut *tx)
            .await?
        } else {
            Vec::new()
        };

        let principal_refs: Vec<&str> = principals.iter().map(String::as_str).collect();
        let hydrate_k = params
            .hydrate_top_k
            .unwrap_or(0)
            .min(orbit_core::MAX_STATE_HYDRATE_TOP_K);
        let max_hydrated_bytes = params
            .max_hydrated_bytes
            .unwrap_or(orbit_core::DEFAULT_STATE_HYDRATE_BYTES)
            .clamp(64, orbit_core::MAX_STATE_HYDRATE_BYTES);
        let initial_taint = reader_task_info
            .as_ref()
            .map(|t| t.4.clone())
            .unwrap_or_default();
        let mut merged_taint = initial_taint.clone();

        let mut authorized_by_id: std::collections::BTreeMap<
            String,
            crate::store::HybridCandidateRow,
        > = std::collections::BTreeMap::new();
        for (is_lex, r) in lex_rows
            .into_iter()
            .map(|r| (true, r))
            .chain(vec_rows.into_iter().map(|r| (false, r)))
        {
            let expires_at = r
                .try_get::<Option<String>, _>("expires_at")?
                .map(|s| parse_ts(&s))
                .transpose()?;
            if !params.include_expired {
                if let Some(exp) = expires_at {
                    if exp <= params.now {
                        continue;
                    }
                }
            }
            let scope = str_to_scope(&r.try_get::<String, _>("scope_kind")?)?;
            let scope_id: String = r.try_get("scope_id")?;
            let key: String = r.try_get("state_key")?;
            let entry_tags: Vec<String> = serde_json::from_str(
                &r.try_get::<String, _>("tags_json")
                    .unwrap_or_else(|_| "[]".to_string()),
            )
            .unwrap_or_default();
            if !filter_tags.iter().all(|ft| entry_tags.contains(ft)) {
                continue;
            }

            let acl: StateAcl = serde_json::from_str(&r.try_get::<String, _>("acl_json")?)?;
            if authorize_state_read_any(&acl, &principal_refs).is_err() {
                continue;
            }
            if let Some((_, _, _, _, _, ref caps)) = reader_task_info {
                let direct_ok = validate_state_key_and_namespace(scope, &scope_id, &key)
                    .ok()
                    .and_then(|(ns, _, _)| {
                        orbit_core::Capability::state_read(&ns, orbit_core::WildcardPolicy::Deny)
                            .ok()
                    })
                    .is_some_and(|cap| {
                        matches!(
                            caps.authorize(&cap, params.now),
                            orbit_core::AuthorizationDecision::Allowed { .. }
                        )
                    });
                let logical_ok = !direct_ok
                    && key
                        .strip_prefix("proj:")
                        .and_then(|r| r.find(':').map(|i| &r[i + 1..]))
                        .filter(|l| !l.is_empty())
                        .and_then(|l| validate_state_key_and_namespace(scope, &scope_id, l).ok())
                        .and_then(|(ns, _, _)| {
                            orbit_core::Capability::state_read(
                                &ns,
                                orbit_core::WildcardPolicy::Deny,
                            )
                            .ok()
                        })
                        .is_some_and(|cap| {
                            matches!(
                                caps.authorize(&cap, params.now),
                                orbit_core::AuthorizationDecision::Allowed { .. }
                            )
                        });
                if !direct_ok && !logical_ok {
                    continue;
                }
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

        let task_taint = if let Some((tid, wf_id, ep, mode, _, _)) = reader_task_info {
            if merged_taint != initial_taint {
                let taint_json = serde_json::to_string(&merged_taint)?;
                sqlx::query("UPDATE tasks SET taint_state_json = $1 WHERE task_id = $2")
                    .bind(&taint_json)
                    .bind(tid.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
                let detail = serde_json::json!({
                    "source": "shared_state_search",
                    "query": params.query,
                    "from_taint": initial_taint,
                    "to_taint": merged_taint,
                });
                sqlx::query(
                    "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(format_ts(params.now)?)
                .bind(wf_id.as_uuid().to_string())
                .bind(tid.as_uuid().to_string())
                .bind(ep.as_u64() as i64)
                .bind(serde_json::to_string(&mode)?.trim_matches('"'))
                .bind("task_tainted")
                .bind(detail.to_string())
                .bind(params.tenant_id.as_str())
                .execute(&mut *tx)
                .await?;
            }
            let search_detail = serde_json::json!({
                "query": params.query,
                "scope_kind": params.scope_kind,
                "tags": filter_tags,
                "total_hits": hits.len(),
            });
            sqlx::query(
                "INSERT INTO events (ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json, tenant_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(format_ts(params.now)?)
            .bind(wf_id.as_uuid().to_string())
            .bind(tid.as_uuid().to_string())
            .bind(ep.as_u64() as i64)
            .bind(serde_json::to_string(&mode)?.trim_matches('"'))
            .bind("state_searched")
            .bind(search_detail.to_string())
            .bind(params.tenant_id.as_str())
            .execute(&mut *tx)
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
        let holder = self
            .get_task(params.task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("lease holder task not found".to_string()))?;
        holder.record.attempt_epoch.verify(params.attempt_epoch)?;

        let mut tx = self.begin_system_tx().await?;
        let existing_row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?;
        let existing_rec = existing_row
            .as_ref()
            .map(row_to_lease)
            .transpose()?
            .map(|l| LeaseRecord {
                resource_key: l.resource_key,
                workflow_id: l.workflow_id,
                holder_task_id: l.holder_task_id,
                attempt_epoch: l.attempt_epoch,
                fencing_token: l.fencing_token,
                acquired_at: l.acquired_at,
                expires_at: l.expires_at,
            });
        let _next_hint = can_acquire_lease(
            existing_rec.as_ref(),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;

        let token_row = sqlx::query(
            "INSERT INTO lease_tokens (resource_key, last_fencing_token) VALUES ($1, 1) \
             ON CONFLICT (resource_key) DO UPDATE SET last_fencing_token = lease_tokens.last_fencing_token + 1 \
             RETURNING last_fencing_token",
        )
        .bind(&params.resource_key)
        .fetch_one(&mut *tx)
        .await?;
        let token = token_row.try_get::<i64, _>("last_fencing_token")? as u64;
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);

        sqlx::query(
            "INSERT INTO leases (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (resource_key) DO UPDATE SET \
               workflow_id = EXCLUDED.workflow_id, \
               holder_task_id = EXCLUDED.holder_task_id, \
               attempt_epoch = EXCLUDED.attempt_epoch, \
               fencing_token = EXCLUDED.fencing_token, \
               acquired_at = EXCLUDED.acquired_at, \
               expires_at = EXCLUDED.expires_at",
        )
        .bind(&params.resource_key)
        .bind(holder.record.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(token as i64)
        .bind(format_ts(params.now)?)
        .bind(format_ts(expires_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(StoredLease {
            resource_key: params.resource_key,
            workflow_id: holder.record.workflow_id,
            holder_task_id: params.task_id,
            attempt_epoch: params.attempt_epoch,
            fencing_token: token,
            acquired_at: params.now,
            expires_at,
        })
    }

    pub(super) async fn renew_lease_impl(
        &self,
        params: RenewLeaseParams,
    ) -> Result<StoredLease, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StateError::Core(CoreError::LeaseNotHeld {
                    resource_key: params.resource_key.clone(),
                    reason: "lease does not exist".to_string(),
                })
            })?;
        let mut lease = row_to_lease(&row)?;
        let rec = LeaseRecord {
            resource_key: lease.resource_key.clone(),
            workflow_id: lease.workflow_id,
            holder_task_id: lease.holder_task_id,
            attempt_epoch: lease.attempt_epoch,
            fencing_token: lease.fencing_token,
            acquired_at: lease.acquired_at,
            expires_at: lease.expires_at,
        };
        validate_lease_owner(
            Some(&rec),
            &params.resource_key,
            params.task_id,
            params.attempt_epoch,
            params.now,
        )?;
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);
        sqlx::query("UPDATE leases SET expires_at = $1 WHERE resource_key = $2")
            .bind(format_ts(expires_at)?)
            .bind(&params.resource_key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        lease.expires_at = expires_at;
        Ok(lease)
    }

    pub(super) async fn release_lease_impl(
        &self,
        params: ReleaseLeaseParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM leases WHERE resource_key = $1 FOR UPDATE")
            .bind(&params.resource_key)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(r) = row {
            let lease = row_to_lease(&r)?;
            let rec = LeaseRecord {
                resource_key: lease.resource_key.clone(),
                workflow_id: lease.workflow_id,
                holder_task_id: lease.holder_task_id,
                attempt_epoch: lease.attempt_epoch,
                fencing_token: lease.fencing_token,
                acquired_at: lease.acquired_at,
                expires_at: lease.expires_at,
            };
            validate_lease_owner(
                Some(&rec),
                &params.resource_key,
                params.task_id,
                params.attempt_epoch,
                params.now,
            )?;
            sqlx::query("DELETE FROM leases WHERE resource_key = $1")
                .bind(&params.resource_key)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_leases_impl(&self) -> Result<Vec<StoredLease>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM leases ORDER BY resource_key ASC LIMIT 1000")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.iter().map(row_to_lease).collect()
    }

    pub(super) async fn reap_expired_and_dead_leases_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<usize, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("DELETE FROM leases WHERE expires_at <= $1")
            .bind(format_ts(now)?)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() as usize)
    }

    pub(super) async fn send_mailbox_message_impl(
        &self,
        params: SendMailboxMessageParams,
    ) -> Result<StoredMailboxMessage, StateError> {
        validate_mailbox_or_topic_name(&params.recipient_mailbox, "mailbox")?;
        validate_payload_against_schema(&params.payload, params.payload_schema.as_ref())?;
        let sender = self
            .get_task(params.sender_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("sender task not found".to_string()))?;
        sender.record.attempt_epoch.verify(params.sender_epoch)?;

        let window_start =
            params.now - TimeDuration::seconds(self.config.mailbox_rate_limit_window_secs);
        let mut tx = self.begin_system_tx().await?;
        let recent_rows = sqlx::query(
            "SELECT created_at FROM mailbox_messages \
             WHERE workflow_id = $1 AND recipient_mailbox = $2 AND created_at >= $3",
        )
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(format_ts(window_start)?)
        .fetch_all(&mut *tx)
        .await?;
        let mut recent_ts = Vec::with_capacity(recent_rows.len());
        for rr in recent_rows {
            recent_ts.push(parse_ts(&rr.try_get::<String, _>("created_at")?)?);
        }
        check_mailbox_rate_limit(
            &params.recipient_mailbox,
            &recent_ts,
            self.config.mailbox_rate_limit_max,
            self.config.mailbox_rate_limit_window_secs,
            params.now,
        )?;

        let msg_id = MessageId::from_uuid(Uuid::new_v4());
        let pref = PayloadRef::Inline {
            media_type: "application/json".to_string(),
            body: serde_json::to_string(&params.payload)?,
        };
        let expires_at = params
            .ttl_seconds
            .map(|s| params.now + TimeDuration::seconds(s as i64));
        sqlx::query(
            "INSERT INTO mailbox_messages \
             (message_id, workflow_id, sender_task_id, recipient_mailbox, topic, message_type, \
              schema_version, payload_ref_json, taint_state_json, idempotency_key, delivery_attempts, \
              max_deliveries, status, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, NULL, $5, $6, $7, $8, $9, 0, $10, 'pending', $11, $12)",
        )
        .bind(msg_id.as_uuid().to_string())
        .bind(sender.record.workflow_id.as_uuid().to_string())
        .bind(params.sender_task_id.as_uuid().to_string())
        .bind(&params.recipient_mailbox)
        .bind(&params.message_type)
        .bind(params.schema_version as i32)
        .bind(serde_json::to_string(&pref)?)
        .bind(serde_json::to_string(&sender.taint_state)?)
        .bind(params.idempotency_key.as_ref().map(IdempotencyKey::as_str))
        .bind(params.max_deliveries as i32)
        .bind(format_ts(params.now)?)
        .bind(expires_at.map(format_ts).transpose()?)
        .execute(&mut *tx)
        .await?;
        Self::notify_wakeup_tx(&mut tx, "mailbox_message", Some(sender.record.workflow_id)).await;

        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1")
            .bind(msg_id.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_mailbox_message(&row)
    }

    pub(super) async fn subscribe_topic_impl(
        &self,
        params: SubscribeTopicParams,
    ) -> Result<StoredTopicSubscription, StateError> {
        validate_mailbox_or_topic_name(&params.topic, "topic")?;
        validate_mailbox_or_topic_name(&params.mailbox_id, "mailbox")?;
        let wf_id = match params.workflow_id {
            Some(w) => w,
            None => {
                let tid = params.task_id.ok_or_else(|| {
                    StateError::InvalidState(
                        "subscribe_topic requires workflow_id or task_id".to_string(),
                    )
                })?;
                self.get_task(tid)
                    .await?
                    .ok_or_else(|| StateError::NotFound("subscriber task not found".to_string()))?
                    .record
                    .workflow_id
            }
        };
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO topic_subscriptions (workflow_id, topic, mailbox_id, created_at) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.topic)
        .bind(&params.mailbox_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredTopicSubscription {
            workflow_id: wf_id,
            topic: params.topic,
            mailbox_id: params.mailbox_id,
            created_at: params.now,
        })
    }

    pub(super) async fn unsubscribe_topic_impl(
        &self,
        workflow_id: WorkflowId,
        topic: String,
        mailbox_id: String,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "DELETE FROM topic_subscriptions WHERE workflow_id = $1 AND topic = $2 AND mailbox_id = $3",
        )
        .bind(workflow_id.as_uuid().to_string())
        .bind(topic)
        .bind(mailbox_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_topic_subscriptions_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredTopicSubscription>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM topic_subscriptions WHERE workflow_id = $1 ORDER BY topic ASC, mailbox_id ASC LIMIT 1000",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredTopicSubscription {
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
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
        let sender = self
            .get_task(params.sender_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("publisher task not found".to_string()))?;
        let subs = self
            .list_topic_subscriptions(sender.record.workflow_id)
            .await?;
        let mut ids = Vec::new();
        for s in subs.into_iter().filter(|s| s.topic == params.topic) {
            let sent = self
                .send_mailbox_message(SendMailboxMessageParams {
                    sender_task_id: params.sender_task_id,
                    sender_epoch: params.sender_epoch,
                    recipient_mailbox: s.mailbox_id,
                    message_type: params.message_type.clone(),
                    schema_version: params.schema_version,
                    payload: params.payload.clone(),
                    payload_schema: params.payload_schema.clone(),
                    idempotency_key: None,
                    max_deliveries: params.max_deliveries,
                    ttl_seconds: params.ttl_seconds,
                    now: params.now,
                })
                .await?;
            ids.push(sent.message_id);
        }
        Ok(ids)
    }

    pub(super) async fn receive_mailbox_messages_impl(
        &self,
        params: ReceiveMailboxParams,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let wf_id = match params.workflow_id {
            Some(w) => w,
            None => {
                self.get_task(params.reader_task_id)
                    .await?
                    .ok_or_else(|| StateError::NotFound("reader task not found".to_string()))?
                    .record
                    .workflow_id
            }
        };
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM mailbox_messages \
             WHERE workflow_id = $1 AND recipient_mailbox = $2 AND status = 'pending' \
             ORDER BY created_at ASC \
             LIMIT $3 \
             FOR UPDATE SKIP LOCKED",
        )
        .bind(wf_id.as_uuid().to_string())
        .bind(&params.mailbox_id)
        .bind(params.limit.max(1) as i64)
        .fetch_all(&mut *tx)
        .await?;

        let mut delivered = Vec::with_capacity(rows.len());
        for r in rows {
            let mut msg = row_to_mailbox_message(&r)?;
            let next_attempts = msg.delivery_attempts + 1;
            sqlx::query(
                "UPDATE mailbox_messages SET status = 'delivered', delivery_attempts = $1 WHERE message_id = $2",
            )
            .bind(next_attempts as i32)
            .bind(msg.message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            msg.status = MessageStatus::Delivered;
            msg.delivery_attempts = next_attempts;
            delivered.push(msg);
        }
        tx.commit().await?;
        Ok(delivered)
    }

    pub(super) async fn ack_mailbox_message_impl(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE mailbox_messages SET status = 'acked', acked_at = $1 WHERE message_id = $2",
        )
        .bind(format_ts(now)?)
        .bind(message_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1")
            .bind(message_id.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_mailbox_message(&row)
    }

    pub(super) async fn nack_mailbox_message_impl(
        &self,
        message_id: MessageId,
        _task_id: TaskId,
        _attempt_epoch: AttemptEpoch,
        reason: String,
        _now: OffsetDateTime,
    ) -> Result<StoredMailboxMessage, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE message_id = $1 FOR UPDATE")
            .bind(message_id.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
        let mut msg = row_to_mailbox_message(&row)?;
        if msg.delivery_attempts >= msg.max_deliveries {
            sqlx::query(
                "UPDATE mailbox_messages SET status = 'dead_lettered', dlq_reason = $1 WHERE message_id = $2",
            )
            .bind(&reason)
            .bind(message_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
            msg.status = MessageStatus::DeadLettered;
            msg.dlq_reason = Some(reason);
        } else {
            sqlx::query("UPDATE mailbox_messages SET status = 'pending' WHERE message_id = $1")
                .bind(message_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
            msg.status = MessageStatus::Pending;
        }
        tx.commit().await?;
        Ok(msg)
    }

    pub(super) async fn list_dlq_messages_impl(
        &self,
        workflow_id: Option<WorkflowId>,
        _mailbox_id: Option<String>,
    ) -> Result<Vec<StoredMailboxMessage>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = match workflow_id {
            Some(wf) => {
                sqlx::query(
                    "SELECT * FROM mailbox_messages WHERE workflow_id = $1 AND status IN ('dead_lettered', 'expired') ORDER BY created_at DESC LIMIT 1000",
                )
                .bind(wf.as_uuid().to_string())
                .fetch_all(&mut *tx)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT * FROM mailbox_messages WHERE status IN ('dead_lettered', 'expired') ORDER BY created_at DESC LIMIT 1000",
                )
                .fetch_all(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        rows.iter().map(row_to_mailbox_message).collect()
    }

    pub(super) async fn reap_expired_messages_impl(
        &self,
        now: OffsetDateTime,
    ) -> Result<usize, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query(
            "UPDATE mailbox_messages SET status = 'expired', dlq_reason = 'ttl_expired' \
             WHERE status IN ('pending', 'delivered') AND expires_at IS NOT NULL AND expires_at <= $1",
        )
        .bind(format_ts(now)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() as usize)
    }

    pub(super) async fn set_workflow_supervision_policy_impl(
        &self,
        workflow_id: WorkflowId,
        policy: SupervisionPolicy,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE workflows SET supervision_policy_json = $1, updated_at = $2 WHERE workflow_id = $3",
        )
        .bind(serde_json::to_string(&policy)?)
        .bind(format_ts(now)?)
        .bind(workflow_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn apply_task_failure_supervision_impl(
        &self,
        failed_task_id: TaskId,
        presented_epoch: Option<AttemptEpoch>,
        _failure_reason: String,
        now: OffsetDateTime,
    ) -> Result<SupervisionOutcome, StateError> {
        let task = self
            .get_task(failed_task_id)
            .await?
            .ok_or_else(|| StateError::NotFound("failed task not found".to_string()))?;
        if let Some(ep) = presented_epoch {
            task.record.attempt_epoch.verify(ep)?;
        }
        let mut tx = self.begin_system_tx().await?;
        let wf_row =
            sqlx::query("SELECT supervision_policy_json FROM workflows WHERE workflow_id = $1")
                .bind(task.record.workflow_id.as_uuid().to_string())
                .fetch_one(&mut *tx)
                .await?;
        let policy: SupervisionPolicy =
            serde_json::from_str(&wf_row.try_get::<String, _>("supervision_policy_json")?)?;
        let decision = evaluate_supervision(
            policy,
            failed_task_id,
            false,
            task.supervision_restarts,
            &[],
            &[],
        );
        let now_str = format_ts(now)?;
        let final_state = match decision {
            SupervisionDecision::RestartTasks { .. } => {
                sqlx::query(
                    "UPDATE tasks SET status = 'queued', supervision_restarts = supervision_restarts + 1, updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                TaskState::Queued
            }
            SupervisionDecision::EscalatePaused { .. } => {
                sqlx::query(
                    "UPDATE tasks SET status = 'paused', updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                TaskState::Paused
            }
            _ => {
                sqlx::query(
                    "UPDATE tasks SET status = 'failed', updated_at = $1 WHERE task_id = $2",
                )
                .bind(&now_str)
                .bind(failed_task_id.as_uuid().to_string())
                .execute(&mut *tx)
                .await?;
                TaskState::Failed
            }
        };
        tx.commit().await?;
        Ok(SupervisionOutcome {
            decision,
            workflow_id: task.record.workflow_id,
            task_final_state: final_state,
        })
    }

    fn row_to_stored_workspace(row: &PgRow) -> Result<crate::store::StoredWorkspace, StateError> {
        let ws_id = orbit_core::WorkspaceId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workspace_id")?,
        )?);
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
        row: &PgRow,
    ) -> Result<crate::store::StoredWorkspaceFile, StateError> {
        let ws_id = orbit_core::WorkspaceId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("workspace_id")?,
        )?);
        let tenant_id = orbit_core::TenantId::new(row.try_get::<String, _>("tenant_id")?)?;
        let version_i64: i64 = row.try_get("file_version")?;
        let byte_len_i64: i64 = row.try_get("byte_len")?;
        let updated_by_task_id = row
            .try_get::<Option<String>, _>("updated_by_task_id")?
            .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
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

    async fn fetch_task_for_tenant_for_update(
        tx: &mut Transaction<'_, Postgres>,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
    ) -> Result<StoredTask, StateError> {
        let row =
            sqlx::query("SELECT * FROM tasks WHERE task_id = $1 AND tenant_id = $2 FOR UPDATE")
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
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let created_str = format_ts(params.now)?;
        let policy_str = params.enforcement_policy.as_str();
        sqlx::query(
            "INSERT INTO workspaces (workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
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

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkspaceRegistered,
                detail: serde_json::json!({
                    "workspace_id": params.workspace_id.to_string(),
                    "project_id": params.project_id,
                    "name": params.name,
                    "root_path": params.root_path,
                    "enforcement_policy": policy_str,
                }),
            },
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
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(Self::row_to_stored_workspace).transpose()
    }

    pub(super) async fn list_workspaces_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredWorkspace>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT 1000",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(Self::row_to_stored_workspace).collect()
    }

    pub(super) async fn list_workspace_files_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        workspace_id: orbit_core::WorkspaceId,
    ) -> Result<Vec<crate::store::StoredWorkspaceFile>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT workspace_id, tenant_id, rel_path, file_version, content_sha256, byte_len,
                    updated_by_task_id, updated_by_epoch, updated_at
             FROM workspace_files WHERE tenant_id = $1 AND workspace_id = $2
             ORDER BY rel_path ASC LIMIT 10000",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter()
            .map(Self::row_to_stored_workspace_file)
            .collect()
    }

    pub(super) async fn record_workspace_read_impl(
        &self,
        params: crate::store::RecordWorkspaceReadParams,
    ) -> Result<(), StateError> {
        let norm_path = orbit_core::normalize_workspace_rel_path(&params.rel_path)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;

        let ws_exists: Option<String> = sqlx::query_scalar(
            "SELECT workspace_id FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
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
            Self::fetch_task_for_tenant_for_update(&mut tx, &params.tenant_id, params.task_id)
                .await?;
        if let Err(err) = task.record.verify_epoch(params.attempt_epoch) {
            insert_event_tx(
                &mut tx,
                RecordEventParams {
                    ts: params.now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(task.record.id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: task.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": task.record.attempt_epoch,
                        "presented_epoch": params.attempt_epoch,
                        "op": "record_workspace_read",
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            return Err(err.into());
        }

        let recorded_str = format_ts(params.now)?;
        sqlx::query(
            "INSERT INTO workspace_read_sets
                (tenant_id, workspace_id, task_id, attempt_epoch, rel_path, observed_version, observed_sha256, recorded_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (task_id, attempt_epoch, rel_path) DO UPDATE SET
                workspace_id = EXCLUDED.workspace_id,
                observed_version = EXCLUDED.observed_version,
                observed_sha256 = EXCLUDED.observed_sha256,
                recorded_at = EXCLUDED.recorded_at",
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

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: task.record.workflow_id,
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::WorkspaceReadRecorded,
                detail: serde_json::json!({
                    "workspace_id": params.workspace_id.to_string(),
                    "rel_path": norm_path,
                    "observed_version": params.observed_version,
                }),
            },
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

        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;

        // Lock the workspace row so concurrent patch commits on the same workspace serialize.
        let ws_row = sqlx::query(
            "SELECT workspace_id, tenant_id, project_id, name, root_path, enforcement_policy, created_at
             FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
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
            Self::fetch_task_for_tenant_for_update(&mut tx, &params.tenant_id, params.task_id)
                .await?;
        if let Err(err) = task.record.verify_epoch(params.attempt_epoch) {
            insert_event_tx(
                &mut tx,
                RecordEventParams {
                    ts: params.now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(task.record.id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: task.execution_mode,
                    kind: EventKind::ZombieEpochRejected,
                    detail: serde_json::json!({
                        "expected_epoch": task.record.attempt_epoch,
                        "presented_epoch": params.attempt_epoch,
                        "op": "commit_workspace_patch",
                    }),
                },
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
             WHERE tenant_id = $1 AND workspace_id = $2 AND task_id = $3 AND attempt_epoch = $4",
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
             FROM workspace_files WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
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
             FROM leases WHERE resource_key LIKE $1 FOR UPDATE",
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
                let holder_task =
                    TaskId::from_uuid(parse_uuid_str(&lr.try_get::<String, _>("holder_task_id")?)?);
                let holder_epoch =
                    AttemptEpoch::new(lr.try_get::<i64, _>("attempt_epoch")?.max(0) as u64);
                active_reservation_holders
                    .insert(rel_path.to_string(), (holder_task, holder_epoch));
            }
        }

        let created_str = format_ts(params.now)?;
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
                                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                                 ON CONFLICT (workspace_id, rel_path) DO UPDATE SET
                                    tenant_id = EXCLUDED.tenant_id,
                                    file_version = EXCLUDED.file_version,
                                    content_sha256 = EXCLUDED.content_sha256,
                                    byte_len = EXCLUDED.byte_len,
                                    updated_by_task_id = EXCLUDED.updated_by_task_id,
                                    updated_by_epoch = EXCLUDED.updated_by_epoch,
                                    updated_at = EXCLUDED.updated_at",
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
                                 WHERE tenant_id = $1 AND workspace_id = $2 AND rel_path = $3",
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
                         WHERE resource_key = $1 AND holder_task_id = $2 AND attempt_epoch = $3",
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
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'applied', NULL, $10)",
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

                insert_event_tx(
                    &mut tx,
                    RecordEventParams {
                        ts: params.now,
                        workflow_id: task.record.workflow_id,
                        task_id: Some(params.task_id),
                        attempt_epoch: Some(params.attempt_epoch),
                        execution_mode: task.execution_mode,
                        kind: EventKind::WorkspaceCommitApplied,
                        detail: serde_json::json!({
                            "commit_id": params.commit_id.to_string(),
                            "workspace_id": params.workspace_id.to_string(),
                            "ops_count": normalized_ops.len(),
                            "sandbox_enforcement_tier": params.sandbox_enforcement_tier.as_str(),
                        }),
                    },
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
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'conflicted', $10, $11)",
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
                        "UPDATE tasks SET status = 'conflicted', updated_at = $1
                         WHERE task_id = $2 AND tenant_id = $3",
                    )
                    .bind(&created_str)
                    .bind(params.task_id.as_uuid().to_string())
                    .bind(params.tenant_id.as_str())
                    .execute(&mut *tx)
                    .await?;
                    insert_event_tx(
                        &mut tx,
                        RecordEventParams {
                            ts: params.now,
                            workflow_id: task.record.workflow_id,
                            task_id: Some(params.task_id),
                            attempt_epoch: Some(params.attempt_epoch),
                            execution_mode: task.execution_mode,
                            kind: EventKind::TaskStateChanged,
                            detail: serde_json::json!({
                                "from": prev_state,
                                "to": TaskState::Conflicted,
                                "reason": reason,
                            }),
                        },
                    )
                    .await?;
                }

                let ttl_secs = params.reservation_ttl_secs.max(1);
                let expires_at = params.now + TimeDuration::seconds(ttl_secs as i64);
                let exp_str = format_ts(expires_at)?;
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
                    let token_row = sqlx::query(
                        "INSERT INTO lease_tokens (resource_key, last_fencing_token) VALUES ($1, 1)
                         ON CONFLICT (resource_key) DO UPDATE SET last_fencing_token = lease_tokens.last_fencing_token + 1
                         RETURNING last_fencing_token",
                    )
                    .bind(&res_key)
                    .fetch_one(&mut *tx)
                    .await?;
                    let new_token =
                        token_row.try_get::<i64, _>("last_fencing_token")?.max(1) as u64;
                    sqlx::query(
                        "INSERT INTO leases
                            (resource_key, workflow_id, holder_task_id, attempt_epoch, fencing_token, acquired_at, expires_at)
                         VALUES ($1, $2, $3, $4, $5, $6, $7)
                         ON CONFLICT (resource_key) DO UPDATE SET
                            workflow_id = EXCLUDED.workflow_id,
                            holder_task_id = EXCLUDED.holder_task_id,
                            attempt_epoch = EXCLUDED.attempt_epoch,
                            fencing_token = EXCLUDED.fencing_token,
                            acquired_at = EXCLUDED.acquired_at,
                            expires_at = EXCLUDED.expires_at",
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

                    insert_event_tx(
                        &mut tx,
                        RecordEventParams {
                            ts: params.now,
                            workflow_id: task.record.workflow_id,
                            task_id: Some(params.task_id),
                            attempt_epoch: Some(params.attempt_epoch),
                            execution_mode: task.execution_mode,
                            kind: EventKind::WorkspaceReservationGranted,
                            detail: serde_json::json!({
                                "workspace_id": params.workspace_id.to_string(),
                                "resource_key": res_key,
                                "fencing_token": new_token,
                                "expires_at": exp_str,
                            }),
                        },
                    )
                    .await?;
                    granted_reservation_keys.push(res_key);
                }

                let reservation_expires_at =
                    (!granted_reservation_keys.is_empty()).then_some(expires_at);
                insert_event_tx(
                    &mut tx,
                    RecordEventParams {
                        ts: params.now,
                        workflow_id: task.record.workflow_id,
                        task_id: Some(params.task_id),
                        attempt_epoch: Some(params.attempt_epoch),
                        execution_mode: task.execution_mode,
                        kind: EventKind::WorkspaceCommitConflicted,
                        detail: serde_json::json!({
                            "commit_id": params.commit_id.to_string(),
                            "workspace_id": params.workspace_id.to_string(),
                            "conflicts": conflicts,
                            "granted_reservation_keys": granted_reservation_keys,
                        }),
                    },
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
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let mut task = Self::fetch_task_for_tenant_for_update(&mut tx, tenant_id, task_id).await?;
        let prev_state = task.record.state;
        task.record.transition(
            TaskTransitionTrigger::Quarantined {
                reason: reason.to_string(),
            },
            now,
        )?;
        let now_str = format_ts(now)?;
        sqlx::query(
            "UPDATE tasks SET status = 'quarantined', updated_at = $1
             WHERE task_id = $2 AND tenant_id = $3",
        )
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "DELETE FROM leases WHERE holder_task_id = $1 AND resource_key LIKE 'workspace:%'",
        )
        .bind(task_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(task.record.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::TaskQuarantined,
                detail: serde_json::json!({
                    "from": prev_state,
                    "reason": reason,
                }),
            },
        )
        .await?;
        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(task.record.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": TaskState::Quarantined,
                    "reason": reason,
                }),
            },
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
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let mut task = Self::fetch_task_for_tenant_for_update(&mut tx, tenant_id, task_id).await?;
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
        let now_str = format_ts(now)?;
        sqlx::query(
            "UPDATE tasks
             SET status = 'queued', updated_at = $1, queued_at = COALESCE(queued_at, $1)
             WHERE task_id = $2 AND tenant_id = $3",
        )
        .bind(&now_str)
        .bind(task_id.as_uuid().to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(task.record.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::TaskQuarantineCleared,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": TaskState::Queued,
                }),
            },
        )
        .await?;
        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: task.record.workflow_id,
                task_id: Some(task_id),
                attempt_epoch: Some(task.record.attempt_epoch),
                execution_mode: task.execution_mode,
                kind: EventKind::TaskStateChanged,
                detail: serde_json::json!({
                    "from": prev_state,
                    "to": TaskState::Queued,
                    "reason": "quarantine_cleared",
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(task)
    }
}
