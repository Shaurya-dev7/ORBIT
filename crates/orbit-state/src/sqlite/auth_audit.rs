//! SQLite `SqliteStore` auth_audit operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl SqliteStore {
    pub(super) async fn record_event_impl(
        &self,
        params: RecordEventParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        append_event(
            &mut tx,
            NewEvent {
                ts: params.ts,
                workflow_id: params.workflow_id,
                task_id: params.task_id,
                attempt_epoch: params.attempt_epoch,
                execution_mode: params.execution_mode,
                kind: params.kind,
                detail: params.detail,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn record_usage_impl(
        &self,
        params: UsageRecordParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO usage_records
                (record_id, workflow_id, task_id, attempt_epoch, operation_kind, provider,
                 target_name, usage_source, input_tokens, output_tokens, cost_nano_usd,
                 replayed, kernel_overhead_us, upstream_latency_ms, cache_hit, fallback_used, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(params.record_id.to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.task_id.as_uuid().to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(&params.operation_kind)
        .bind(&params.provider)
        .bind(&params.target_name)
        .bind(enum_to_wire(&params.usage_source)?)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.cost_nano_usd.as_u64() as i64)
        .bind(if params.replayed { 1_i64 } else { 0_i64 })
        .bind(params.kernel_overhead_us as i64)
        .bind(params.upstream_latency_ms as i64)
        .bind(if params.cache_hit { 1_i64 } else { 0_i64 })
        .bind(if params.fallback_used { 1_i64 } else { 0_i64 })
        .bind(fmt_ts(params.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn record_events_batch_impl(
        &self,
        events: Vec<RecordEventParams>,
    ) -> Result<(), StateError> {
        if events.is_empty() {
            return Ok(());
        }
        let mut tx = self.begin_immediate().await?;
        for ev in events {
            append_event(
                &mut tx,
                NewEvent {
                    ts: ev.ts,
                    workflow_id: ev.workflow_id,
                    task_id: ev.task_id,
                    attempt_epoch: ev.attempt_epoch,
                    execution_mode: ev.execution_mode,
                    kind: ev.kind,
                    detail: ev.detail,
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn compute_metrics_snapshot_impl(
        &self,
    ) -> Result<MetricsSnapshot, StateError> {
        let task_groups = sqlx::query(
            "SELECT status, priority, COUNT(*) AS cnt
             FROM tasks
             GROUP BY status, priority",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut tasks_total = 0u64;
        let mut tasks_completed = 0u64;
        let mut tasks_failed = 0u64;
        let mut tasks_paused = 0u64;
        let mut queue_depth = 0u64;
        let mut per_priority_queued = PriorityCounts::default();

        for row in task_groups {
            let status: String = row.try_get("status")?;
            let priority: String = row.try_get("priority")?;
            let cnt = row.try_get::<i64, _>("cnt")?.max(0) as u64;
            tasks_total = tasks_total.saturating_add(cnt);
            match status.as_str() {
                "completed" => tasks_completed = tasks_completed.saturating_add(cnt),
                "failed" => tasks_failed = tasks_failed.saturating_add(cnt),
                "paused" => tasks_paused = tasks_paused.saturating_add(cnt),
                "queued" => {
                    queue_depth = queue_depth.saturating_add(cnt);
                    match priority.as_str() {
                        "low" => {
                            per_priority_queued.low = per_priority_queued.low.saturating_add(cnt)
                        }
                        "high" => {
                            per_priority_queued.high = per_priority_queued.high.saturating_add(cnt)
                        }
                        "critical" => {
                            per_priority_queued.critical =
                                per_priority_queued.critical.saturating_add(cnt)
                        }
                        _ => {
                            per_priority_queued.normal =
                                per_priority_queued.normal.saturating_add(cnt)
                        }
                    }
                }
                _ => {}
            }
        }

        let active_workflows_running = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(DISTINCT workflow_id) FROM tasks WHERE status = 'running'",
        )
        .fetch_one(&self.reader_pool)
        .await?
        .max(0) as u64;

        let rec_row = sqlx::query(
            "SELECT COUNT(*) AS total,
                    COALESCE(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END), 0) AS succeeded
             FROM tasks
             WHERE last_recovery_started_at IS NOT NULL",
        )
        .fetch_one(&self.reader_pool)
        .await?;
        let recoveries_total = rec_row.try_get::<i64, _>("total")?.max(0) as u64;
        let recoveries_succeeded = rec_row.try_get::<i64, _>("succeeded")?.max(0) as u64;

        // Bounded sample queries for latency means (O(1) memory).
        let wait_rows = sqlx::query(
            "SELECT queued_at, started_at FROM tasks
             WHERE queued_at IS NOT NULL AND started_at IS NOT NULL
             ORDER BY created_at DESC LIMIT 1000",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        let mut queue_waits_ms = Vec::with_capacity(wait_rows.len());
        for row in wait_rows {
            let queued_at: String = row.try_get("queued_at")?;
            let started_at: String = row.try_get("started_at")?;
            if let (Ok(qt), Ok(st)) = (parse_ts(&queued_at), parse_ts(&started_at)) {
                queue_waits_ms.push((st - qt).whole_milliseconds().max(0) as f64);
            }
        }

        let rec_lat_rows = sqlx::query(
            "SELECT last_recovery_started_at, completed_at FROM tasks
             WHERE last_recovery_started_at IS NOT NULL
               AND status = 'completed'
               AND completed_at IS NOT NULL
             ORDER BY created_at DESC LIMIT 1000",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        let mut recovery_durations_ms = Vec::with_capacity(rec_lat_rows.len());
        for row in rec_lat_rows {
            let rs: String = row.try_get("last_recovery_started_at")?;
            let ca: String = row.try_get("completed_at")?;
            if let (Ok(rt), Ok(ct)) = (parse_ts(&rs), parse_ts(&ca)) {
                recovery_durations_ms.push((ct - rt).whole_milliseconds().max(0) as f64);
            }
        }

        let usage_groups = sqlx::query(
            "SELECT operation_kind, target_name, usage_source, replayed, cache_hit, fallback_used,
                    COUNT(*) AS cnt,
                    COALESCE(SUM(input_tokens), 0) AS sum_in,
                    COALESCE(SUM(output_tokens), 0) AS sum_out,
                    COALESCE(SUM(cost_nano_usd), 0) AS sum_cost,
                    COALESCE(SUM(upstream_latency_ms), 0) AS sum_lat
             FROM usage_records
             GROUP BY operation_kind, target_name, usage_source, replayed, cache_hit, fallback_used",
        )
        .fetch_all(&self.reader_pool)
        .await?;

        let mut measured_input_tokens = 0u64;
        let mut measured_output_tokens = 0u64;
        let mut measured_cost_nano_usd = 0u64;
        let mut estimated_input_tokens = 0u64;
        let mut estimated_output_tokens = 0u64;
        let mut estimated_cost_nano_usd = 0u64;
        let mut llm_calls_total = 0u64;
        let mut llm_calls_replayed = 0u64;
        let mut tool_calls_total = 0u64;
        let mut tool_calls_replayed = 0u64;
        let mut replay_avoided_cost_nano_usd = 0u64;
        let mut llm_cache_hits_total = 0u64;
        let mut cache_avoided_cost_nano_usd = 0u64;
        let mut model_fallbacks_total = 0u64;

        let mut model_map: std::collections::BTreeMap<String, ModelMetrics> =
            std::collections::BTreeMap::new();
        let mut tool_acc: std::collections::BTreeMap<String, (u64, u64, u64)> =
            std::collections::BTreeMap::new();

        for row in usage_groups {
            let op_kind: String = row.try_get("operation_kind")?;
            let target_name: String = row.try_get("target_name")?;
            let usage_source: String = row.try_get("usage_source")?;
            let replayed = row.try_get::<i64, _>("replayed")? != 0;
            let cache_hit = row.try_get::<i64, _>("cache_hit")? != 0;
            let fallback_used = row.try_get::<i64, _>("fallback_used")? != 0;
            let cnt = row.try_get::<i64, _>("cnt")?.max(0) as u64;
            let in_tok = row.try_get::<i64, _>("sum_in")?.max(0) as u64;
            let out_tok = row.try_get::<i64, _>("sum_out")?.max(0) as u64;
            let cost = row.try_get::<i64, _>("sum_cost")?.max(0) as u64;
            let latency_ms = row.try_get::<i64, _>("sum_lat")?.max(0) as u64;

            if op_kind == "llm" {
                llm_calls_total = llm_calls_total.saturating_add(cnt);
                if fallback_used {
                    model_fallbacks_total = model_fallbacks_total.saturating_add(cnt);
                }
                if cache_hit {
                    llm_cache_hits_total = llm_cache_hits_total.saturating_add(cnt);
                    cache_avoided_cost_nano_usd = cache_avoided_cost_nano_usd.saturating_add(cost);
                } else if replayed {
                    llm_calls_replayed = llm_calls_replayed.saturating_add(cnt);
                    replay_avoided_cost_nano_usd =
                        replay_avoided_cost_nano_usd.saturating_add(cost);
                } else if usage_source == "measured" {
                    measured_input_tokens = measured_input_tokens.saturating_add(in_tok);
                    measured_output_tokens = measured_output_tokens.saturating_add(out_tok);
                    measured_cost_nano_usd = measured_cost_nano_usd.saturating_add(cost);
                } else {
                    estimated_input_tokens = estimated_input_tokens.saturating_add(in_tok);
                    estimated_output_tokens = estimated_output_tokens.saturating_add(out_tok);
                    estimated_cost_nano_usd = estimated_cost_nano_usd.saturating_add(cost);
                }

                let m = model_map
                    .entry(target_name.clone())
                    .or_insert(ModelMetrics {
                        model: target_name,
                        calls_total: 0,
                        calls_replayed: 0,
                        measured_input_tokens: 0,
                        measured_output_tokens: 0,
                        measured_cost_nano_usd: 0,
                        estimated_input_tokens: 0,
                        estimated_output_tokens: 0,
                        estimated_cost_nano_usd: 0,
                    });
                m.calls_total = m.calls_total.saturating_add(cnt);
                if replayed {
                    m.calls_replayed = m.calls_replayed.saturating_add(cnt);
                } else if !cache_hit && usage_source == "measured" {
                    m.measured_input_tokens = m.measured_input_tokens.saturating_add(in_tok);
                    m.measured_output_tokens = m.measured_output_tokens.saturating_add(out_tok);
                    m.measured_cost_nano_usd = m.measured_cost_nano_usd.saturating_add(cost);
                } else if !cache_hit {
                    m.estimated_input_tokens = m.estimated_input_tokens.saturating_add(in_tok);
                    m.estimated_output_tokens = m.estimated_output_tokens.saturating_add(out_tok);
                    m.estimated_cost_nano_usd = m.estimated_cost_nano_usd.saturating_add(cost);
                }
            } else if op_kind == "tool" {
                tool_calls_total = tool_calls_total.saturating_add(cnt);
                if replayed {
                    tool_calls_replayed = tool_calls_replayed.saturating_add(cnt);
                }
                let entry = tool_acc.entry(target_name).or_insert((0, 0, 0));
                entry.0 = entry.0.saturating_add(cnt);
                if replayed {
                    entry.1 = entry.1.saturating_add(cnt);
                }
                entry.2 = entry.2.saturating_add(latency_ms);
            }
        }

        let mut overheads_us: Vec<u64> = sqlx::query_scalar::<_, i64>(
            "SELECT kernel_overhead_us FROM usage_records ORDER BY created_at DESC LIMIT 2000",
        )
        .fetch_all(&self.reader_pool)
        .await?
        .into_iter()
        .map(|v| v.max(0) as u64)
        .collect();

        overheads_us.sort_unstable();
        let (gateway_overhead_median_ms, gateway_overhead_p95_ms) = if overheads_us.is_empty() {
            (0.0, 0.0)
        } else {
            let med = overheads_us[overheads_us.len() / 2] as f64 / 1000.0;
            let p95_idx = ((overheads_us.len() as f64) * 0.95).ceil() as usize;
            let p95 =
                overheads_us[p95_idx.saturating_sub(1).min(overheads_us.len() - 1)] as f64 / 1000.0;
            (med, p95)
        };

        let task_success_rate = if tasks_total > 0 {
            tasks_completed as f64 / tasks_total as f64
        } else {
            0.0
        };
        let recovery_success_rate = if recoveries_total > 0 {
            recoveries_succeeded as f64 / recoveries_total as f64
        } else {
            0.0
        };
        let mean_recovery_time_ms = if recovery_durations_ms.is_empty() {
            0.0
        } else {
            recovery_durations_ms.iter().sum::<f64>() / recovery_durations_ms.len() as f64
        };
        let mean_queue_wait_ms = if queue_waits_ms.is_empty() {
            0.0
        } else {
            queue_waits_ms.iter().sum::<f64>() / queue_waits_ms.len() as f64
        };
        let total_tokens = measured_input_tokens
            + measured_output_tokens
            + estimated_input_tokens
            + estimated_output_tokens;
        let total_cost = measured_cost_nano_usd + estimated_cost_nano_usd;
        let tokens_per_successful_task = if tasks_completed > 0 {
            total_tokens as f64 / tasks_completed as f64
        } else {
            0.0
        };
        let cost_per_successful_task_nano_usd = if tasks_completed > 0 {
            total_cost as f64 / tasks_completed as f64
        } else {
            0.0
        };
        let llm_calls_per_task = if tasks_total > 0 {
            llm_calls_total as f64 / tasks_total as f64
        } else {
            0.0
        };
        let tool_calls_per_task = if tasks_total > 0 {
            tool_calls_total as f64 / tasks_total as f64
        } else {
            0.0
        };

        let by_tool = tool_acc
            .into_iter()
            .map(|(tool_name, (total, replayed, sum_lat))| ToolMetrics {
                tool_name,
                calls_total: total,
                calls_replayed: replayed,
                mean_latency_ms: if total > 0 {
                    sum_lat as f64 / total as f64
                } else {
                    0.0
                },
            })
            .collect();

        let budget_tier_restrictions_total = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM events WHERE event_kind = 'budget_tier_restricted'",
        )
        .fetch_one(&self.reader_pool)
        .await?
        .max(0) as u64;

        Ok(MetricsSnapshot {
            tasks_total,
            tasks_completed,
            tasks_failed,
            tasks_paused,
            task_success_rate,
            recoveries_total,
            recovery_success_rate,
            mean_recovery_time_ms,
            mean_queue_wait_ms,
            measured_input_tokens,
            measured_output_tokens,
            measured_cost_nano_usd,
            estimated_input_tokens,
            estimated_output_tokens,
            estimated_cost_nano_usd,
            tokens_per_successful_task,
            cost_per_successful_task_nano_usd,
            llm_calls_total,
            llm_calls_replayed,
            tool_calls_total,
            tool_calls_replayed,
            llm_calls_per_task,
            tool_calls_per_task,
            replay_avoided_cost_nano_usd,
            gateway_overhead_median_ms,
            gateway_overhead_p95_ms,
            by_model: model_map.into_values().collect(),
            by_tool,
            queue_depth,
            active_workflows_running,
            per_priority_queued,
            llm_cache_hits_total,
            cache_avoided_cost_nano_usd,
            model_fallbacks_total,
            budget_tier_restrictions_total,
        })
    }

    pub(super) async fn create_tenant_impl(
        &self,
        tenant: &orbit_core::TenantRecord,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.begin_immediate().await?;
        let status_str = enum_to_wire(&tenant.status)?;
        let quota_json = serde_json::to_string(&tenant.quota)?;
        let created_str = fmt_ts(tenant.created_at)?;
        sqlx::query(
            "INSERT INTO tenants (tenant_id, display_name, status, quota_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(tenant.tenant_id.as_str())
        .bind(&tenant.display_name)
        .bind(&status_str)
        .bind(&quota_json)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(tenant.clone())
    }

    pub(super) async fn get_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Option<orbit_core::TenantRecord>, StateError> {
        let row = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at
             FROM tenants WHERE tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tenant).transpose()
    }

    pub(super) async fn list_tenants_impl(
        &self,
    ) -> Result<Vec<orbit_core::TenantRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT tenant_id, display_name, status, quota_json, created_at
             FROM tenants ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tenant).collect()
    }

    pub(super) async fn update_tenant_status_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: orbit_core::TenantStatus,
    ) -> Result<orbit_core::TenantRecord, StateError> {
        let mut tx = self.begin_immediate().await?;
        let status_str = enum_to_wire(&status)?;
        let res = sqlx::query("UPDATE tenants SET status = ?1 WHERE tenant_id = ?2")
            .bind(&status_str)
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::Core(orbit_core::CoreError::TenantNotFound {
                tenant_id: tenant_id.to_string(),
            }));
        }
        tx.commit().await?;
        self.get_tenant(tenant_id).await?.ok_or_else(|| {
            StateError::Core(orbit_core::CoreError::TenantNotFound {
                tenant_id: tenant_id.to_string(),
            })
        })
    }

    pub(super) async fn create_api_key_impl(
        &self,
        params: crate::store::CreateApiKeyParams,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.begin_immediate().await?;
        let roles_json = serde_json::to_string(&params.roles)?;
        let expires_str = params.expires_at.map(fmt_ts).transpose()?;
        let created_str = fmt_ts(params.created_at)?;
        sqlx::query(
            "INSERT INTO api_keys (
                key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                encrypted_secret_blob, roles_json, expires_at, revoked_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11)",
        )
        .bind(params.key_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(&params.name)
        .bind(&params.project_id)
        .bind(&params.key_prefix)
        .bind(&params.key_suffix)
        .bind(&params.key_hash_sha256)
        .bind(&params.encrypted_secret_blob)
        .bind(&roles_json)
        .bind(expires_str)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(crate::store::StoredApiKey {
            key_id: params.key_id,
            tenant_id: params.tenant_id,
            name: params.name,
            project_id: params.project_id,
            key_prefix: params.key_prefix,
            key_suffix: params.key_suffix,
            key_hash_sha256: params.key_hash_sha256,
            encrypted_secret_blob: params.encrypted_secret_blob,
            roles: params.roles,
            expires_at: params.expires_at,
            revoked_at: None,
            last_used_at: None,
            total_requests: 0,
            created_at: params.created_at,
        })
    }

    pub(super) async fn get_api_key_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
    ) -> Result<Option<crate::store::StoredApiKey>, StateError> {
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                    encrypted_secret_blob, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys WHERE tenant_id = ?1 AND key_id = ?2",
        )
        .bind(tenant_id.as_str())
        .bind(key_id.to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_api_key).transpose()
    }

    pub(super) async fn lookup_api_key_by_hash_impl(
        &self,
        key_hash_sha256: &str,
    ) -> Result<Option<crate::store::StoredApiKey>, StateError> {
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                    encrypted_secret_blob, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys WHERE key_hash_sha256 = ?1",
        )
        .bind(key_hash_sha256)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_api_key).transpose()
    }

    pub(super) async fn list_api_keys_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<crate::store::StoredApiKey>, StateError> {
        let rows = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                    encrypted_secret_blob, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys WHERE tenant_id = ?1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_api_key).collect()
    }

    pub(super) async fn revoke_api_key_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        revoked_at: OffsetDateTime,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.begin_immediate().await?;
        let revoked_str = fmt_ts(revoked_at)?;
        let res = sqlx::query(
            "UPDATE api_keys SET revoked_at = COALESCE(revoked_at, ?1)
             WHERE key_id = ?2 AND tenant_id = ?3",
        )
        .bind(&revoked_str)
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("api_key {key_id}")));
        }
        tx.commit().await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                    encrypted_secret_blob, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys WHERE key_id = ?1 AND tenant_id = ?2",
        )
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .fetch_one(&self.reader_pool)
        .await?;
        row_to_api_key(&row)
    }

    pub(super) async fn rename_api_key_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        key_id: Uuid,
        name: &str,
    ) -> Result<crate::store::StoredApiKey, StateError> {
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query("UPDATE api_keys SET name = ?1 WHERE key_id = ?2 AND tenant_id = ?3")
            .bind(name)
            .bind(key_id.to_string())
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("api_key {key_id}")));
        }
        tx.commit().await?;
        let row = sqlx::query(
            "SELECT key_id, tenant_id, name, project_id, key_prefix, key_suffix, key_hash_sha256,
                    encrypted_secret_blob, roles_json, expires_at, revoked_at, last_used_at, total_requests, created_at
             FROM api_keys WHERE key_id = ?1 AND tenant_id = ?2",
        )
        .bind(key_id.to_string())
        .bind(tenant_id.as_str())
        .fetch_one(&self.reader_pool)
        .await?;
        row_to_api_key(&row)
    }

    pub(super) async fn touch_api_key_usage_impl(
        &self,
        key_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = fmt_ts(now)?;
        sqlx::query(
            "UPDATE api_keys SET last_used_at = ?1, total_requests = total_requests + 1 WHERE key_id = ?2",
        )
        .bind(&now_str)
        .bind(key_id.to_string())
        .execute(&self.writer_pool)
        .await?;
        Ok(())
    }

    pub(super) async fn set_agent_tenant_impl(
        &self,
        agent_id: AgentId,
        version: &str,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE agents SET tenant_id = ?1 WHERE agent_id = ?2 AND version = ?3")
            .bind(tenant_id.as_str())
            .bind(agent_id.as_uuid().to_string())
            .bind(version)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_agent_tenant_impl(
        &self,
        agent_id: AgentId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT tenant_id FROM agents WHERE agent_id = ?1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(agent_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.map(orbit_core::TenantId::new)
            .transpose()
            .map_err(StateError::Core)
    }

    pub(super) async fn list_agents_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<AgentSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT agent_id, version, name, runtime, entrypoint, capability_ceiling_json,
                    default_budget_json, checkpoint_schema_version, status, created_at
             FROM agents WHERE tenant_id = ?1 ORDER BY created_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_agent).collect()
    }

    pub(super) async fn set_workflow_tenant_impl(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE workflows SET tenant_id = ?1 WHERE workflow_id = ?2")
            .bind(tenant_id.as_str())
            .bind(workflow_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_workflow_tenant_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row = sqlx::query("SELECT tenant_id FROM workflows WHERE workflow_id = ?1")
            .bind(workflow_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;
        row.map(|r| {
            let tid: String = r.try_get("tenant_id")?;
            orbit_core::TenantId::new(tid).map_err(StateError::Core)
        })
        .transpose()
    }

    pub(super) async fn set_task_tenant_impl(
        &self,
        task_id: TaskId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tasks SET tenant_id = ?1 WHERE task_id = ?2")
            .bind(tenant_id.as_str())
            .bind(task_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_task_tenant_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM tasks WHERE task_id = ?1")
                .bind(task_id.as_uuid().to_string())
                .fetch_optional(&self.reader_pool)
                .await?;
        row.map(orbit_core::TenantId::new)
            .transpose()
            .map_err(StateError::Core)
    }

    pub(super) async fn list_tasks_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        status: Option<TaskState>,
        limit: u32,
    ) -> Result<Vec<StoredTask>, StateError> {
        let rows = if let Some(st) = status {
            let status_str = enum_to_wire(&st)?;
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = ?1 AND status = ?2
                 ORDER BY created_at DESC LIMIT ?3",
            )
            .bind(tenant_id.as_str())
            .bind(status_str)
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        } else {
            sqlx::query(
                "SELECT task_id, workflow_id, agent_id, agent_version, status, attempt_epoch,
                        priority, idempotency_key, request_digest, input_json, output_json,
                        budget_limits_json, budget_usage_json, created_at, updated_at,
                        execution_mode, source_task_id, fork_after_step, taint_state_json, traceparent,
                        deadline_at, required_tags_json, parent_task_id, dag_node_key, dag_failure_policy,
                        supervision_restarts
                 FROM tasks WHERE tenant_id = ?1
                 ORDER BY created_at DESC LIMIT ?2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        };
        rows.iter().map(row_to_stored_task).collect()
    }

    pub(super) async fn set_plan_tenant_impl(
        &self,
        plan_id: PlanId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE execution_plans SET tenant_id = ?1 WHERE plan_id = ?2")
            .bind(tenant_id.as_str())
            .bind(plan_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_plan_tenant_impl(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row = sqlx::query("SELECT tenant_id FROM execution_plans WHERE plan_id = ?1")
            .bind(plan_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;
        row.map(|r| {
            let tid: String = r.try_get("tenant_id")?;
            orbit_core::TenantId::new(tid).map_err(StateError::Core)
        })
        .transpose()
    }

    pub(super) async fn set_tool_tenant_impl(
        &self,
        tool_id: ToolId,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("UPDATE tools SET tenant_id = ?1 WHERE tool_id = ?2")
            .bind(tenant_id.as_str())
            .bind(tool_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_tool_tenant_impl(
        &self,
        tool_id: ToolId,
    ) -> Result<Option<orbit_core::TenantId>, StateError> {
        let row = sqlx::query("SELECT tenant_id FROM tools WHERE tool_id = ?1")
            .bind(tool_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;
        row.map(|r| {
            let tid: String = r.try_get("tenant_id")?;
            orbit_core::TenantId::new(tid).map_err(StateError::Core)
        })
        .transpose()
    }

    pub(super) async fn list_tools_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<ToolSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE tenant_id = ?1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tool).collect()
    }

    pub(super) async fn record_tenant_event_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        params: RecordEventParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let ts_str = fmt_ts(params.ts)?;
        let wf_str = params.workflow_id.as_uuid().to_string();
        let task_str = params.task_id.map(|t| t.as_uuid().to_string());
        let epoch_i64 = params.attempt_epoch.map(|e| e.as_u64() as i64);
        let mode_str = enum_to_wire(&params.execution_mode)?;
        let kind_str = enum_to_wire(&params.kind)?;
        let detail_str = serde_json::to_string(&params.detail)?;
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
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn export_audit_events_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = if let Some(since_ts) = since {
            let since_str = fmt_ts(since_ts)?;
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = ?1 AND ts >= ?2
                 ORDER BY seq_id ASC LIMIT ?3",
            )
            .bind(tenant_id.as_str())
            .bind(since_str)
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        } else {
            sqlx::query(
                "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
                 FROM events WHERE tenant_id = ?1
                 ORDER BY seq_id ASC LIMIT ?2",
            )
            .bind(tenant_id.as_str())
            .bind(i64::from(limit))
            .fetch_all(&self.reader_pool)
            .await?
        };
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

    pub(super) async fn list_recent_audit_events_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
             FROM events WHERE tenant_id = ?1
             ORDER BY seq_id DESC LIMIT ?2",
        )
        .bind(tenant_id.as_str())
        .bind(i64::from(limit))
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

    pub(super) async fn list_events_after_seq_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        after_seq_id: i64,
        workflow_id: Option<WorkflowId>,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<EventRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT seq_id, ts, workflow_id, task_id, attempt_epoch, execution_mode, event_kind, detail_json
             FROM events
             WHERE tenant_id = ?1
               AND seq_id > ?2
               AND (?3 IS NULL OR workflow_id = ?3)
               AND (?4 IS NULL OR task_id = ?4)
             ORDER BY seq_id ASC
             LIMIT ?5",
        )
        .bind(tenant_id.as_str())
        .bind(after_seq_id)
        .bind(workflow_id.map(|w| w.as_uuid().to_string()))
        .bind(task_id.map(|t| t.as_uuid().to_string()))
        .bind(i64::from(limit))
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

    pub(super) async fn list_pending_outcome_unknown_effects_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<EffectRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT e.effect_id, e.task_id, e.attempt_epoch, e.capability_json, e.idempotency_key,
                    e.request_digest, e.status, e.receipt_ref_json, e.resolution_json, e.updated_at
             FROM effects e
             INNER JOIN tasks t ON t.task_id = e.task_id
             WHERE t.tenant_id = ?1 AND e.status = 'outcome_unknown'
             ORDER BY e.updated_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_effect).collect()
    }

    pub(super) async fn get_analytics_timeseries_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        range: &str,
    ) -> Result<crate::store::AnalyticsTimeseriesData, StateError> {
        let task_rows = sqlx::query(
            "SELECT task_id, workflow_id, agent_id, status, attempt_epoch,
                    created_at, updated_at
             FROM tasks WHERE tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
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
                latest_step: None,
            });
        }

        let usage_rows = sqlx::query(
            "SELECT u.workflow_id, u.task_id, u.operation_kind, u.provider, u.target_name,
                    u.usage_source, u.input_tokens, u.output_tokens, u.cost_nano_usd,
                    u.replayed, u.cache_hit, u.fallback_used, u.upstream_latency_ms, u.created_at
             FROM usage_records u
             INNER JOIN tasks t ON t.task_id = u.task_id
             WHERE t.tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;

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

        let event_rows = sqlx::query(
            "SELECT event_kind, ts, detail_json FROM events WHERE tenant_id = ?1 ORDER BY seq_id DESC LIMIT 10000",
        )
                .bind(tenant_id.as_str())
                .fetch_all(&self.reader_pool)
                .await?;
        let mut events = Vec::with_capacity(event_rows.len());
        for row in &event_rows {
            events.push(crate::analytics::RawEventRow {
                kind: enum_from_wire(&row.try_get::<String, _>("event_kind")?)?,
                ts: parse_ts(&row.try_get::<String, _>("ts")?)?,
                detail_json: row.try_get("detail_json")?,
            });
        }

        let cache_row = sqlx::query(
            "SELECT COALESCE(SUM(saved_cost_nano_usd * hit_count), 0) AS saved_cost,
                    COALESCE(SUM((input_tokens + output_tokens) * hit_count), 0) AS saved_tokens
             FROM llm_response_cache",
        )
        .fetch_one(&self.reader_pool)
        .await?;
        let cache_saved_nano_usd = cache_row.try_get::<i64, _>("saved_cost")?.max(0) as u64;
        let cache_saved_tokens = cache_row.try_get::<i64, _>("saved_tokens")?.max(0) as u64;

        let ctx_row = sqlx::query(
            "SELECT COALESCE(SUM(cb.omitted_bytes), 0) AS omitted
             FROM context_bundles cb
             INNER JOIN tasks t ON t.task_id = cb.target_task_id
             WHERE t.tenant_id = ?1",
        )
        .bind(tenant_id.as_str())
        .fetch_one(&self.reader_pool)
        .await?;
        let context_offloaded_bytes = ctx_row.try_get::<i64, _>("omitted")?.max(0) as u64;

        Ok(crate::analytics::build_analytics_timeseries(
            range,
            &tasks,
            &usage,
            &events,
            cache_saved_nano_usd,
            cache_saved_tokens,
            context_offloaded_bytes,
            OffsetDateTime::now_utc(),
        ))
    }
}
