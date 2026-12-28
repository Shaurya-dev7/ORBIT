//! SQLite `SqliteStore` planning operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl SqliteStore {
    pub(super) async fn register_tool_impl(&self, spec: &ToolSpec) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let existing = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE name = ?1",
        )
        .bind(&spec.name)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(row) = existing {
            let ex = row_to_tool(&row)?;
            if ex.pinned_definition_digest == spec.pinned_definition_digest && ex.kind == spec.kind
            {
                tx.commit().await?;
                return Ok(());
            }
            return Err(CoreError::ToolDefinitionDrift {
                tool_name: spec.name.clone(),
                expected: ex.pinned_definition_digest.to_string(),
                observed: spec.pinned_definition_digest.to_string(),
            }
            .into());
        }

        let policy_json = spec
            .sandbox_policy
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let wasm_ref_json = spec
            .wasm_artifact_ref
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        sqlx::query(
            "INSERT INTO tools (tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                                trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                                quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .bind(spec.tool_id.as_uuid().to_string())
        .bind(&spec.name)
        .bind(enum_to_wire(&spec.kind)?)
        .bind(&spec.description)
        .bind(&spec.input_schema_json)
        .bind(spec.pinned_definition_digest.as_str())
        .bind(enum_to_wire(&spec.trust_level)?)
        .bind(enum_to_wire(&spec.side_effect_class)?)
        .bind(enum_to_wire(&spec.default_replay_policy)?)
        .bind(spec.endpoint_url.as_deref())
        .bind(spec.root_dir.as_deref())
        .bind(if spec.quarantined { 1_i64 } else { 0_i64 })
        .bind(spec.timeout_ms as i64)
        .bind(policy_json)
        .bind(wasm_ref_json)
        .bind(fmt_ts(spec.created_at)?)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_tool_by_name_impl(
        &self,
        name: &str,
    ) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE name = ?1",
        )
        .bind(name)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    pub(super) async fn get_tool_by_id_impl(
        &self,
        tool_id: ToolId,
    ) -> Result<Option<ToolSpec>, StateError> {
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools WHERE tool_id = ?1",
        )
        .bind(tool_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    pub(super) async fn list_tools_impl(&self) -> Result<Vec<ToolSpec>, StateError> {
        let rows = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at
             FROM tools ORDER BY created_at DESC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_tool).collect()
    }

    pub(super) async fn quarantine_tool_impl(
        &self,
        tool_id: ToolId,
        _now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query("UPDATE tools SET quarantined = 1 WHERE tool_id = ?1")
            .bind(tool_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("tool {tool_id} not found")));
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn approve_tool_pin_impl(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        _now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError> {
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query(
            "UPDATE tools SET pinned_definition_digest = ?1, quarantined = 0 WHERE tool_id = ?2",
        )
        .bind(new_digest.as_str())
        .bind(tool_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!("tool {tool_id} not found")));
        }
        let row = sqlx::query(
            "SELECT tool_id, name, kind, description, input_schema_json, pinned_definition_digest,
                    trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir,
                    quarantined, timeout_ms, created_at
             FROM tools WHERE tool_id = ?1",
        )
        .bind(tool_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        let spec = row_to_tool(&row)?;
        tx.commit().await?;
        Ok(spec)
    }

    pub(super) async fn register_model_impl(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        if spec.model_id.trim().is_empty() || spec.provider.trim().is_empty() {
            return Err(CoreError::InvalidIdentifier {
                reason: "model_id and provider must be non-empty".into(),
            }
            .into());
        }
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(now)?;
        let caps_json = serde_json::to_string(&spec.capabilities)?;
        let cost_tier_str = enum_to_wire(&spec.cost_tier)?;
        let health_str = enum_to_wire(&spec.health)?;
        sqlx::query(
            "INSERT INTO models
                (model_id, provider, display_name, capabilities_json, context_window_tokens,
                 cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                 expected_latency_ms, health, enabled, upstream_model_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(model_id) DO UPDATE SET
                provider = excluded.provider,
                display_name = excluded.display_name,
                capabilities_json = excluded.capabilities_json,
                context_window_tokens = excluded.context_window_tokens,
                cost_tier = excluded.cost_tier,
                input_nano_usd_per_token = excluded.input_nano_usd_per_token,
                output_nano_usd_per_token = excluded.output_nano_usd_per_token,
                expected_latency_ms = excluded.expected_latency_ms,
                health = excluded.health,
                enabled = excluded.enabled,
                upstream_model_id = excluded.upstream_model_id,
                updated_at = excluded.updated_at",
        )
        .bind(&spec.model_id)
        .bind(&spec.provider)
        .bind(&spec.display_name)
        .bind(&caps_json)
        .bind(i64::from(spec.context_window_tokens))
        .bind(&cost_tier_str)
        .bind(spec.input_nano_usd_per_token as i64)
        .bind(spec.output_nano_usd_per_token as i64)
        .bind(i64::from(spec.expected_latency_ms))
        .bind(&health_str)
        .bind(if spec.enabled { 1_i64 } else { 0_i64 })
        .bind(&spec.upstream_model_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredModel {
            spec: spec.clone(),
            updated_at: now,
        })
    }

    pub(super) async fn list_models_impl(&self) -> Result<Vec<StoredModel>, StateError> {
        let rows = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, upstream_model_id, updated_at
             FROM models
             ORDER BY model_id ASC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_model).collect()
    }

    pub(super) async fn get_model_impl(
        &self,
        model_id: &str,
    ) -> Result<Option<StoredModel>, StateError> {
        let row = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, upstream_model_id, updated_at
             FROM models
             WHERE model_id = ?1",
        )
        .bind(model_id)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_model).transpose()
    }

    pub(super) async fn set_model_health_impl(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(now)?;
        let health_str = enum_to_wire(&health)?;
        let res = sqlx::query("UPDATE models SET health = ?1, updated_at = ?2 WHERE model_id = ?3")
            .bind(&health_str)
            .bind(&now_str)
            .bind(model_id)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(CoreError::ModelNotFound {
                model_id: model_id.to_string(),
            }
            .into());
        }
        let row = sqlx::query(
            "SELECT model_id, provider, display_name, capabilities_json, context_window_tokens,
                    cost_tier, input_nano_usd_per_token, output_nano_usd_per_token,
                    expected_latency_ms, health, enabled, updated_at
             FROM models
             WHERE model_id = ?1",
        )
        .bind(model_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_stored_model(&row)
    }

    pub(super) async fn get_cached_llm_response_impl(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "SELECT cache_key, model_id, provider, response_json, input_tokens, output_tokens,
                    saved_cost_nano_usd, hit_count, created_at, expires_at
             FROM llm_response_cache
             WHERE cache_key = ?1",
        )
        .bind(cache_key.as_str())
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let expires_at = parse_ts(&row.try_get::<String, _>("expires_at")?)?;
        if expires_at <= now {
            sqlx::query("DELETE FROM llm_response_cache WHERE cache_key = ?1")
                .bind(cache_key.as_str())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(None);
        }

        let next_hits = row.try_get::<i64, _>("hit_count")?.max(0) + 1;
        sqlx::query("UPDATE llm_response_cache SET hit_count = ?1 WHERE cache_key = ?2")
            .bind(next_hits)
            .bind(cache_key.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        Ok(Some(CachedLlmResponse {
            cache_key: ContentDigest::new(row.try_get::<String, _>("cache_key")?)?,
            model_id: row.try_get("model_id")?,
            provider: row.try_get("provider")?,
            response_json: serde_json::from_str(&row.try_get::<String, _>("response_json")?)?,
            input_tokens: row.try_get::<i64, _>("input_tokens")?.max(0) as u64,
            output_tokens: row.try_get::<i64, _>("output_tokens")?.max(0) as u64,
            saved_cost_nano_usd: row.try_get::<i64, _>("saved_cost_nano_usd")?.max(0) as u64,
            hit_count: next_hits as u64,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            expires_at,
        }))
    }

    pub(super) async fn put_cached_llm_response_impl(
        &self,
        params: PutCachedLlmParams,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_immediate().await?;
        let created_str = fmt_ts(params.now)?;
        let expires_str =
            fmt_ts(params.now + TimeDuration::seconds(params.ttl_seconds.max(1) as i64))?;
        let resp_str = serde_json::to_string(&params.response_json)?;
        sqlx::query(
            "INSERT INTO llm_response_cache
                (cache_key, model_id, provider, response_json, input_tokens, output_tokens,
                 saved_cost_nano_usd, hit_count, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                response_json = excluded.response_json,
                input_tokens = excluded.input_tokens,
                output_tokens = excluded.output_tokens,
                saved_cost_nano_usd = excluded.saved_cost_nano_usd,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at",
        )
        .bind(params.cache_key.as_str())
        .bind(&params.model_id)
        .bind(&params.provider)
        .bind(&resp_str)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.saved_cost_nano_usd as i64)
        .bind(&created_str)
        .bind(&expires_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn save_execution_plan_impl(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let cfg_json = serde_json::to_string(&params.planner_config)?;
        let ceil_json = serde_json::to_string(&params.capability_ceiling)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.plan.status)?;
        sqlx::query(
            "INSERT INTO execution_plans
                (plan_id, workflow_id, goal, plan_version, schema_version, planner_model_id,
                 planner_config_json, capability_ceiling_json, plan_json, status, replan_count,
                 rejection_reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .bind(params.plan.workflow_id.as_uuid().to_string())
        .bind(&params.plan.goal)
        .bind(i64::from(params.plan.plan_version))
        .bind(i64::from(params.plan.schema_version))
        .bind(&params.plan.planner_model_id)
        .bind(&cfg_json)
        .bind(&ceil_json)
        .bind(&plan_json)
        .bind(&status_str)
        .bind(i64::from(params.plan.replan_count))
        .bind(&params.plan.rejection_reason)
        .bind(fmt_ts(params.plan.created_at)?)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredExecutionPlan {
            plan: params.plan,
            planner_config: params.planner_config,
            capability_ceiling: params.capability_ceiling,
            updated_at: params.now,
        })
    }

    pub(super) async fn record_plan_revision_impl(
        &self,
        params: RecordPlanRevisionParams,
    ) -> Result<StoredPlanRevision, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.status)?;
        sqlx::query(
            "INSERT INTO plan_revisions
                (revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(params.revision_id.to_string())
        .bind(params.plan_id.as_uuid().to_string())
        .bind(i64::from(params.plan_version))
        .bind(&params.planner_model_id)
        .bind(&status_str)
        .bind(&plan_json)
        .bind(&params.reason)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredPlanRevision {
            revision_id: params.revision_id,
            plan_id: params.plan_id,
            plan_version: params.plan_version,
            planner_model_id: params.planner_model_id,
            status: params.status,
            plan: params.plan,
            reason: params.reason,
            created_at: params.now,
        })
    }

    pub(super) async fn get_execution_plan_impl(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<StoredExecutionPlan>, StateError> {
        let row = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans WHERE plan_id = ?1",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_plan).transpose()
    }

    pub(super) async fn list_execution_plans_impl(
        &self,
    ) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let rows = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans ORDER BY created_at DESC",
        )
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_plan).collect()
    }

    pub(super) async fn list_execution_plans_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let rows = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans WHERE tenant_id = ?1 ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_plan).collect()
    }

    pub(super) async fn update_execution_plan_impl(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let mut tx = self.begin_immediate().await?;
        let now_str = fmt_ts(params.now)?;
        let plan_json = serde_json::to_string(&params.plan)?;
        let status_str = enum_to_wire(&params.plan.status)?;
        let res = sqlx::query(
            "UPDATE execution_plans
             SET plan_version = ?1, planner_model_id = ?2, plan_json = ?3, status = ?4,
                 replan_count = ?5, rejection_reason = ?6, updated_at = ?7
             WHERE plan_id = ?8",
        )
        .bind(i64::from(params.plan.plan_version))
        .bind(&params.plan.planner_model_id)
        .bind(&plan_json)
        .bind(&status_str)
        .bind(i64::from(params.plan.replan_count))
        .bind(&params.plan.rejection_reason)
        .bind(&now_str)
        .bind(params.plan.plan_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(CoreError::PlanNotFound {
                plan_id: params.plan.plan_id,
            }
            .into());
        }
        let row = sqlx::query(
            "SELECT plan_json, planner_config_json, capability_ceiling_json, updated_at
             FROM execution_plans WHERE plan_id = ?1",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_stored_plan(&row)
    }

    pub(super) async fn list_plan_revisions_impl(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError> {
        let rows = sqlx::query(
            "SELECT revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at
             FROM plan_revisions WHERE plan_id = ?1 ORDER BY plan_version ASC, created_at ASC",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(StoredPlanRevision {
                revision_id: parse_uuid(row.try_get("revision_id")?)?,
                plan_id: PlanId::from_uuid(parse_uuid(row.try_get("plan_id")?)?),
                plan_version: row.try_get::<i64, _>("plan_version")?.max(0) as u32,
                planner_model_id: row.try_get("planner_model_id")?,
                status: enum_from_wire(&row.try_get::<String, _>("status")?)?,
                plan: serde_json::from_str(&row.try_get::<String, _>("plan_json")?)?,
                reason: row.try_get("reason")?,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn save_context_bundle_impl(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError> {
        let mut tx = self.begin_immediate().await?;
        let b = &params.bundle;
        let bundle_json = serde_json::to_string(b)?;
        let taint_json = serde_json::to_string(&b.merged_taint)?;
        let created_str = fmt_ts(b.created_at)?;
        sqlx::query(
            "INSERT INTO context_bundles (
                bundle_id, workflow_id, target_task_id, target_model_id,
                context_digest, bundle_json, taint_state_json, inline_bytes, omitted_bytes, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(b.bundle_id.as_uuid().to_string())
        .bind(b.workflow_id.as_uuid().to_string())
        .bind(b.target_task_id.as_uuid().to_string())
        .bind(&b.target_model_id)
        .bind(b.context_digest.as_str())
        .bind(&bundle_json)
        .bind(&taint_json)
        .bind(b.total_inline_bytes as i64)
        .bind(b.omitted_raw_history_bytes as i64)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(params.bundle)
    }

    pub(super) async fn get_context_bundle_impl(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError> {
        let row = sqlx::query("SELECT bundle_json FROM context_bundles WHERE bundle_id = ?1")
            .bind(bundle_id.as_uuid().to_string())
            .fetch_optional(&self.reader_pool)
            .await?;
        match row {
            Some(r) => Ok(Some(serde_json::from_str(
                &r.try_get::<String, _>("bundle_json")?,
            )?)),
            None => Ok(None),
        }
    }

    pub(super) async fn list_context_bundles_for_workflow_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        let rows = sqlx::query(
            "SELECT bundle_json FROM context_bundles WHERE workflow_id = ?1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(serde_json::from_str(
                &r.try_get::<String, _>("bundle_json")?,
            )?);
        }
        Ok(out)
    }

    pub(super) async fn record_verification_impl(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError> {
        let mut tx = self.begin_immediate().await?;
        let mut effective_verdict = params.verdict;
        let mut effective_remediation_count = params.remediation_count;
        if matches!(
            effective_verdict,
            orbit_core::VerificationVerdict::RemediateReplan
                | orbit_core::VerificationVerdict::RetryTaskWithFeedback
        ) {
            let used: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM verifications
                 WHERE workflow_id = ?1
                   AND verdict IN ('remediate_replan', 'retry_task_with_feedback')
                   AND ((?2 IS NULL AND plan_id IS NULL) OR plan_id = ?2)
                   AND (verdict = 'remediate_replan' OR (?3 IS NULL AND task_id IS NULL) OR task_id = ?3)",
            )
            .bind(params.workflow_id.as_uuid().to_string())
            .bind(params.plan_id.map(|p| p.as_uuid().to_string()))
            .bind(params.task_id.map(|t| t.as_uuid().to_string()))
            .fetch_one(&mut *tx)
            .await?;
            let used_u32 = used.max(0) as u32;
            if used_u32 >= params.policy.max_remediations {
                effective_verdict = orbit_core::VerificationVerdict::Failed;
                effective_remediation_count = used_u32;
            } else {
                effective_remediation_count = used_u32 + 1;
            }
        }
        let effective_detail = if effective_verdict != params.verdict {
            let old_prefix = format!("verdict={:?}", params.verdict);
            let new_prefix = format!("verdict={effective_verdict:?}");
            if params.detail.starts_with(&old_prefix) {
                format!(
                    "{new_prefix}{} (max_remediations={} reached)",
                    &params.detail[old_prefix.len()..],
                    params.policy.max_remediations
                )
            } else {
                format!(
                    "{new_prefix}: {} (max_remediations={} reached)",
                    params.detail, params.policy.max_remediations
                )
            }
        } else {
            params.detail
        };
        let verdict_str = enum_to_wire(&effective_verdict)?;
        let policy_json = serde_json::to_string(&params.policy)?;
        let outcomes_json = serde_json::to_string(&params.outcomes)?;
        let created_str = fmt_ts(params.created_at)?;
        sqlx::query(
            "INSERT INTO verifications (
                verification_id, workflow_id, plan_id, task_id, verdict,
                policy_json, outcomes_json, remediation_count, verifier_model_id, detail, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(params.verification_id.as_uuid().to_string())
        .bind(params.workflow_id.as_uuid().to_string())
        .bind(params.plan_id.map(|p| p.as_uuid().to_string()))
        .bind(params.task_id.map(|t| t.as_uuid().to_string()))
        .bind(&verdict_str)
        .bind(&policy_json)
        .bind(&outcomes_json)
        .bind(i64::from(effective_remediation_count))
        .bind(&params.verifier_model_id)
        .bind(&effective_detail)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(StoredVerification {
            verification_id: params.verification_id,
            workflow_id: params.workflow_id,
            plan_id: params.plan_id,
            task_id: params.task_id,
            verdict: effective_verdict,
            policy: params.policy,
            outcomes: params.outcomes,
            remediation_count: effective_remediation_count,
            verifier_model_id: params.verifier_model_id,
            detail: effective_detail,
            created_at: params.created_at,
        })
    }

    pub(super) async fn get_verification_impl(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<StoredVerification>, StateError> {
        let row = sqlx::query(
            "SELECT verification_id, workflow_id, plan_id, task_id, verdict, policy_json,
                    outcomes_json, remediation_count, verifier_model_id, detail, created_at
             FROM verifications WHERE verification_id = ?1",
        )
        .bind(verification_id.as_uuid().to_string())
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_verification).transpose()
    }

    pub(super) async fn list_verifications_for_workflow_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError> {
        let rows = sqlx::query(
            "SELECT verification_id, workflow_id, plan_id, task_id, verdict, policy_json,
                    outcomes_json, remediation_count, verifier_model_id, detail, created_at
             FROM verifications WHERE workflow_id = ?1 ORDER BY created_at DESC",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        rows.iter().map(row_to_stored_verification).collect()
    }

    pub(super) async fn upsert_provider_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        spec: &orbit_core::ProviderSpec,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredProvider, StateError> {
        orbit_core::validate_provider_spec(spec)?;
        let now_str = fmt_ts(now)?;
        let auth_json = serde_json::to_string(&spec.auth_scheme)?;
        let headers_json = serde_json::to_string(&spec.default_headers)?;
        let quirks_json = serde_json::to_string(&spec.quirks)?;
        let protocol_str = enum_to_wire(&spec.protocol)?;

        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO providers
                (provider_id, tenant_id, display_name, protocol, base_url,
                 auth_scheme_json, default_headers_json, quirks_json,
                 default_rpm, default_tpm, enabled, builtin, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(provider_id) DO UPDATE SET
                tenant_id = excluded.tenant_id,
                display_name = excluded.display_name,
                protocol = excluded.protocol,
                base_url = excluded.base_url,
                auth_scheme_json = excluded.auth_scheme_json,
                default_headers_json = excluded.default_headers_json,
                quirks_json = excluded.quirks_json,
                default_rpm = excluded.default_rpm,
                default_tpm = excluded.default_tpm,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
        )
        .bind(&spec.provider_id)
        .bind(tenant_id.as_str())
        .bind(&spec.display_name)
        .bind(&protocol_str)
        .bind(&spec.base_url)
        .bind(&auth_json)
        .bind(&headers_json)
        .bind(&quirks_json)
        .bind(spec.default_rpm.map(i64::from))
        .bind(spec.default_tpm.map(i64::from))
        .bind(if spec.enabled { 1_i64 } else { 0_i64 })
        .bind(if spec.builtin { 1_i64 } else { 0_i64 })
        .bind(&now_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_provider(&spec.provider_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("provider '{}' missing", spec.provider_id)))
    }

    pub(super) async fn get_provider_impl(
        &self,
        provider_id: &str,
    ) -> Result<Option<crate::store::StoredProvider>, StateError> {
        let row = sqlx::query(
            "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                    auth_scheme_json, default_headers_json, quirks_json,
                    default_rpm, default_tpm, enabled, builtin, created_at, updated_at
             FROM providers WHERE provider_id = ?1",
        )
        .bind(provider_id)
        .fetch_optional(&self.reader_pool)
        .await?;
        row.as_ref().map(row_to_stored_provider).transpose()
    }

    pub(super) async fn list_providers_impl(
        &self,
        tenant_id: Option<&orbit_core::TenantId>,
    ) -> Result<Vec<crate::store::StoredProvider>, StateError> {
        let rows = match tenant_id {
            Some(tid) => {
                sqlx::query(
                    "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                            auth_scheme_json, default_headers_json, quirks_json,
                            default_rpm, default_tpm, enabled, builtin, created_at, updated_at
                     FROM providers WHERE tenant_id = ?1 ORDER BY provider_id ASC",
                )
                .bind(tid.as_str())
                .fetch_all(&self.reader_pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT provider_id, tenant_id, display_name, protocol, base_url,
                            auth_scheme_json, default_headers_json, quirks_json,
                            default_rpm, default_tpm, enabled, builtin, created_at, updated_at
                     FROM providers ORDER BY provider_id ASC",
                )
                .fetch_all(&self.reader_pool)
                .await?
            }
        };
        rows.iter().map(row_to_stored_provider).collect()
    }

    pub(super) async fn delete_provider_impl(&self, provider_id: &str) -> Result<bool, StateError> {
        let existing = self.get_provider(provider_id).await?;
        let Some(p) = existing else {
            return Ok(false);
        };
        if p.spec.builtin {
            return Err(StateError::InvalidState(format!(
                "cannot delete built-in provider '{provider_id}'; disable it instead"
            )));
        }
        let mut tx = self.begin_immediate().await?;
        let res = sqlx::query("DELETE FROM providers WHERE provider_id = ?1 AND builtin = 0")
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn enqueue_steering_directive_impl(
        &self,
        params: crate::store::CreateSteeringDirectiveParams,
    ) -> Result<crate::store::SteeringDirectiveRecord, StateError> {
        let directive_id = Uuid::new_v4();
        let created_str = fmt_ts(params.now)?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "INSERT INTO task_steering_directives
                (directive_id, tenant_id, task_id, source, actor, message, status, persistent, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
        )
        .bind(directive_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.task_id.as_uuid().to_string())
        .bind(&params.source)
        .bind(&params.actor)
        .bind(&params.message)
        .bind(i64::from(params.persistent))
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(crate::store::SteeringDirectiveRecord {
            directive_id,
            tenant_id: params.tenant_id,
            task_id: params.task_id,
            source: params.source,
            actor: params.actor,
            message: params.message,
            status: "pending".to_string(),
            persistent: params.persistent,
            created_at: params.now,
            consumed_at: None,
            consumed_attempt_epoch: None,
        })
    }

    pub(super) async fn consume_pending_steering_directives_impl(
        &self,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<Vec<crate::store::SteeringDirectiveRecord>, StateError> {
        let mut tx = self.begin_immediate().await?;
        let task_str = task_id.as_uuid().to_string();
        let rows = sqlx::query(
            "SELECT directive_id, tenant_id, task_id, source, actor, message, status, persistent, created_at, consumed_at, consumed_attempt_epoch
             FROM task_steering_directives
             WHERE task_id = ?1 AND (status = 'pending' OR persistent = 1)
             ORDER BY created_at ASC",
        )
        .bind(&task_str)
        .fetch_all(&mut *tx)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        if !rows.is_empty() {
            let now_str = fmt_ts(now)?;
            let ep_i64 = attempt_epoch.as_u64() as i64;
            sqlx::query(
                "UPDATE task_steering_directives
                 SET status = 'consumed', consumed_at = ?1, consumed_attempt_epoch = ?2
                 WHERE task_id = ?3 AND status = 'pending' AND persistent = 0",
            )
            .bind(&now_str)
            .bind(ep_i64)
            .bind(&task_str)
            .execute(&mut *tx)
            .await?;
            for row in rows {
                let id_str: String = row.try_get("directive_id")?;
                let tid_str: String = row.try_get("tenant_id")?;
                let created_str: String = row.try_get("created_at")?;
                let persistent = row.try_get::<i64, _>("persistent").unwrap_or(0) != 0;
                out.push(crate::store::SteeringDirectiveRecord {
                    directive_id: parse_uuid(&id_str)?,
                    tenant_id: orbit_core::TenantId::new(tid_str).map_err(StateError::Core)?,
                    task_id,
                    source: row.try_get("source")?,
                    actor: row.try_get("actor")?,
                    message: row.try_get("message")?,
                    status: if persistent {
                        "pending".to_string()
                    } else {
                        "consumed".to_string()
                    },
                    persistent,
                    created_at: parse_ts(&created_str)?,
                    consumed_at: if persistent { None } else { Some(now) },
                    consumed_attempt_epoch: if persistent {
                        None
                    } else {
                        Some(attempt_epoch.as_u64())
                    },
                });
            }
        }
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn list_steering_directives_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<crate::store::SteeringDirectiveRecord>, StateError> {
        let rows = sqlx::query(
            "SELECT directive_id, tenant_id, task_id, source, actor, message, status, persistent, created_at, consumed_at, consumed_attempt_epoch
             FROM task_steering_directives
             WHERE task_id = ?1 AND status != 'cleared'
             ORDER BY created_at ASC",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&self.reader_pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id_str: String = row.try_get("directive_id")?;
            let tid_str: String = row.try_get("tenant_id")?;
            let created_str: String = row.try_get("created_at")?;
            let consumed_str: Option<String> = row.try_get("consumed_at")?;
            let consumed_ep: Option<i64> = row.try_get("consumed_attempt_epoch")?;
            let persistent = row.try_get::<i64, _>("persistent").unwrap_or(0) != 0;
            out.push(crate::store::SteeringDirectiveRecord {
                directive_id: parse_uuid(&id_str)?,
                tenant_id: orbit_core::TenantId::new(tid_str).map_err(StateError::Core)?,
                task_id,
                source: row.try_get("source")?,
                actor: row.try_get("actor")?,
                message: row.try_get("message")?,
                status: row.try_get("status")?,
                persistent,
                created_at: parse_ts(&created_str)?,
                consumed_at: consumed_str.as_deref().map(parse_ts).transpose()?,
                consumed_attempt_epoch: consumed_ep.and_then(|v| u64::try_from(v).ok()),
            });
        }
        Ok(out)
    }

    pub(super) async fn clear_persistent_steering_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        task_id: TaskId,
        directive_id: Uuid,
        now: OffsetDateTime,
    ) -> Result<bool, StateError> {
        let now_str = fmt_ts(now)?;
        let res = sqlx::query(
            "UPDATE task_steering_directives
             SET status = 'cleared', persistent = 0, consumed_at = ?1
             WHERE tenant_id = ?2 AND task_id = ?3 AND directive_id = ?4 AND status != 'cleared'",
        )
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(directive_id.to_string())
        .execute(&self.writer_pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }
}
