//! PostgreSQL `PostgresStore` planning operations.

use super::*;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

impl PostgresStore {
    pub(super) async fn register_tool_impl(&self, spec: &ToolSpec) -> Result<(), StateError> {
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
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO tools \
             (tool_id, name, kind, description, input_schema_json, pinned_definition_digest, \
              trust_level, side_effect_class, default_replay_policy, endpoint_url, root_dir, \
              quarantined, timeout_ms, sandbox_policy_json, wasm_artifact_ref_json, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        )
        .bind(spec.tool_id.as_uuid().to_string())
        .bind(&spec.name)
        .bind(tool_kind_to_str(spec.kind))
        .bind(&spec.description)
        .bind(serde_json::to_string(&spec.input_schema_json)?)
        .bind(spec.pinned_definition_digest.as_str())
        .bind(trust_to_str(spec.trust_level))
        .bind(side_effect_to_str(spec.side_effect_class))
        .bind(replay_policy_to_str(spec.default_replay_policy))
        .bind(&spec.endpoint_url)
        .bind(&spec.root_dir)
        .bind(i32::from(spec.quarantined))
        .bind(spec.timeout_ms as i64)
        .bind(policy_json)
        .bind(wasm_ref_json)
        .bind(format_ts(spec.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_tool_by_name_impl(
        &self,
        name: &str,
    ) -> Result<Option<ToolSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tools WHERE name = $1")
            .bind(name)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    pub(super) async fn get_tool_by_id_impl(
        &self,
        tool_id: ToolId,
    ) -> Result<Option<ToolSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM tools WHERE tool_id = $1")
            .bind(tool_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_tool).transpose()
    }

    pub(super) async fn list_tools_impl(&self) -> Result<Vec<ToolSpec>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM tools ORDER BY name ASC LIMIT 500")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.iter().map(row_to_tool).collect()
    }

    pub(super) async fn quarantine_tool_impl(
        &self,
        tool_id: ToolId,
        _now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE tools SET quarantined = 1 WHERE tool_id = $1")
            .bind(tool_id.as_uuid().to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn approve_tool_pin_impl(
        &self,
        tool_id: ToolId,
        new_digest: &ContentDigest,
        _now: OffsetDateTime,
    ) -> Result<ToolSpec, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE tools SET pinned_definition_digest = $1, quarantined = 0 WHERE tool_id = $2",
        )
        .bind(new_digest.as_str())
        .bind(tool_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_tool_by_id(tool_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("tool '{tool_id}' not found")))
    }

    pub(super) async fn register_model_impl(
        &self,
        spec: &ModelSpec,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO models \
             (model_id, provider, display_name, capabilities_json, context_window_tokens, \
              cost_tier, input_nano_usd_per_token, output_nano_usd_per_token, expected_latency_ms, \
              health, enabled, upstream_model_id, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
             ON CONFLICT (model_id) DO UPDATE SET \
               provider = EXCLUDED.provider, \
               display_name = EXCLUDED.display_name, \
               capabilities_json = EXCLUDED.capabilities_json, \
               context_window_tokens = EXCLUDED.context_window_tokens, \
               cost_tier = EXCLUDED.cost_tier, \
               input_nano_usd_per_token = EXCLUDED.input_nano_usd_per_token, \
               output_nano_usd_per_token = EXCLUDED.output_nano_usd_per_token, \
               expected_latency_ms = EXCLUDED.expected_latency_ms, \
               health = EXCLUDED.health, \
               enabled = EXCLUDED.enabled, \
               upstream_model_id = EXCLUDED.upstream_model_id, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(&spec.model_id)
        .bind(&spec.provider)
        .bind(&spec.display_name)
        .bind(serde_json::to_string(&spec.capabilities)?)
        .bind(spec.context_window_tokens as i32)
        .bind(model_tier_to_str(spec.cost_tier))
        .bind(spec.input_nano_usd_per_token as i64)
        .bind(spec.output_nano_usd_per_token as i64)
        .bind(spec.expected_latency_ms as i32)
        .bind(model_health_to_str(spec.health))
        .bind(i32::from(spec.enabled))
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
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM models ORDER BY model_id ASC LIMIT 1000")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.iter().map(row_to_model).collect()
    }

    pub(super) async fn get_model_impl(
        &self,
        model_id: &str,
    ) -> Result<Option<StoredModel>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM models WHERE model_id = $1")
            .bind(model_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_model).transpose()
    }

    pub(super) async fn set_model_health_impl(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
        now: OffsetDateTime,
    ) -> Result<StoredModel, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query("UPDATE models SET health = $1, updated_at = $2 WHERE model_id = $3")
            .bind(model_health_to_str(health))
            .bind(format_ts(now)?)
            .bind(model_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.get_model(model_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("model '{model_id}' not found")))
    }

    pub(super) async fn get_cached_llm_response_impl(
        &self,
        cache_key: &ContentDigest,
        now: OffsetDateTime,
    ) -> Result<Option<CachedLlmResponse>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT * FROM llm_response_cache WHERE cache_key = $1 AND expires_at > $2",
        )
        .bind(cache_key.as_str())
        .bind(format_ts(now)?)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        sqlx::query("UPDATE llm_response_cache SET hit_count = hit_count + 1 WHERE cache_key = $1")
            .bind(cache_key.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(CachedLlmResponse {
            cache_key: cache_key.clone(),
            model_id: r.try_get("model_id")?,
            provider: r.try_get("provider")?,
            response_json: serde_json::from_str(&r.try_get::<String, _>("response_json")?)?,
            input_tokens: r.try_get::<i64, _>("input_tokens")? as u64,
            output_tokens: r.try_get::<i64, _>("output_tokens")? as u64,
            saved_cost_nano_usd: r.try_get::<i64, _>("saved_cost_nano_usd")? as u64,
            hit_count: (r.try_get::<i64, _>("hit_count")? + 1) as u64,
            created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            expires_at: parse_ts(&r.try_get::<String, _>("expires_at")?)?,
        }))
    }

    pub(super) async fn put_cached_llm_response_impl(
        &self,
        params: PutCachedLlmParams,
    ) -> Result<(), StateError> {
        let expires_at = params.now + TimeDuration::seconds(params.ttl_seconds as i64);
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO llm_response_cache \
             (cache_key, model_id, provider, response_json, input_tokens, output_tokens, \
              saved_cost_nano_usd, hit_count, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, $9) \
             ON CONFLICT (cache_key) DO UPDATE SET \
               response_json = EXCLUDED.response_json, \
               expires_at = EXCLUDED.expires_at",
        )
        .bind(params.cache_key.as_str())
        .bind(&params.model_id)
        .bind(&params.provider)
        .bind(serde_json::to_string(&params.response_json)?)
        .bind(params.input_tokens as i64)
        .bind(params.output_tokens as i64)
        .bind(params.saved_cost_nano_usd as i64)
        .bind(format_ts(params.now)?)
        .bind(format_ts(expires_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn save_execution_plan_impl(
        &self,
        params: SaveExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let now_str = format_ts(params.now)?;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO execution_plans \
             (plan_id, workflow_id, goal, plan_version, schema_version, planner_model_id, \
              planner_config_json, capability_ceiling_json, plan_json, status, replan_count, \
              rejection_reason, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
        )
        .bind(params.plan.plan_id.as_uuid().to_string())
        .bind(params.plan.workflow_id.as_uuid().to_string())
        .bind(&params.plan.goal)
        .bind(params.plan.plan_version as i32)
        .bind(params.plan.schema_version as i32)
        .bind(&params.plan.planner_model_id)
        .bind(serde_json::to_string(&params.planner_config)?)
        .bind(serde_json::to_string(&params.capability_ceiling)?)
        .bind(serde_json::to_string(&params.plan)?)
        .bind(plan_status_to_str(params.plan.status))
        .bind(params.plan.replan_count as i32)
        .bind(&params.plan.rejection_reason)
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
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO plan_revisions \
             (revision_id, plan_id, plan_version, planner_model_id, status, plan_json, reason, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(params.revision_id.to_string())
        .bind(params.plan_id.as_uuid().to_string())
        .bind(params.plan_version as i32)
        .bind(&params.planner_model_id)
        .bind(plan_status_to_str(params.status))
        .bind(serde_json::to_string(&params.plan)?)
        .bind(&params.reason)
        .bind(format_ts(params.now)?)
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
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM execution_plans WHERE plan_id = $1")
            .bind(plan_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            Ok(StoredExecutionPlan {
                plan: serde_json::from_str::<ExecutionPlan>(&r.try_get::<String, _>("plan_json")?)?,
                planner_config: serde_json::from_str::<PlannerConfig>(
                    &r.try_get::<String, _>("planner_config_json")?,
                )?,
                capability_ceiling: serde_json::from_str(
                    &r.try_get::<String, _>("capability_ceiling_json")?,
                )?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            })
        })
        .transpose()
    }

    pub(super) async fn list_execution_plans_impl(
        &self,
    ) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query("SELECT * FROM execution_plans ORDER BY updated_at DESC LIMIT 500")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredExecutionPlan {
                plan: serde_json::from_str(&r.try_get::<String, _>("plan_json")?)?,
                planner_config: serde_json::from_str(
                    &r.try_get::<String, _>("planner_config_json")?,
                )?,
                capability_ceiling: serde_json::from_str(
                    &r.try_get::<String, _>("capability_ceiling_json")?,
                )?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn list_execution_plans_for_tenant_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<StoredExecutionPlan>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT * FROM execution_plans WHERE tenant_id = $1 ORDER BY updated_at DESC LIMIT 500",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredExecutionPlan {
                plan: serde_json::from_str(&r.try_get::<String, _>("plan_json")?)?,
                planner_config: serde_json::from_str(
                    &r.try_get::<String, _>("planner_config_json")?,
                )?,
                capability_ceiling: serde_json::from_str(
                    &r.try_get::<String, _>("capability_ceiling_json")?,
                )?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn update_execution_plan_impl(
        &self,
        params: UpdateExecutionPlanParams,
    ) -> Result<StoredExecutionPlan, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "UPDATE execution_plans SET plan_version = $1, status = $2, replan_count = $3, \
             rejection_reason = $4, plan_json = $5, updated_at = $6 WHERE plan_id = $7",
        )
        .bind(params.plan.plan_version as i32)
        .bind(plan_status_to_str(params.plan.status))
        .bind(params.plan.replan_count as i32)
        .bind(&params.plan.rejection_reason)
        .bind(serde_json::to_string(&params.plan)?)
        .bind(format_ts(params.now)?)
        .bind(params.plan.plan_id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_execution_plan(params.plan.plan_id)
            .await?
            .ok_or_else(|| StateError::NotFound("execution plan missing".to_string()))
    }

    pub(super) async fn list_plan_revisions_impl(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<StoredPlanRevision>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM plan_revisions WHERE plan_id = $1 ORDER BY plan_version ASC, created_at ASC LIMIT 500",
        )
        .bind(plan_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let plan: ExecutionPlan = serde_json::from_str(&r.try_get::<String, _>("plan_json")?)?;
            out.push(StoredPlanRevision {
                revision_id: parse_uuid_str(&r.try_get::<String, _>("revision_id")?)?,
                plan_id: PlanId::from_uuid(parse_uuid_str(&r.try_get::<String, _>("plan_id")?)?),
                plan_version: r.try_get::<i32, _>("plan_version")? as u32,
                planner_model_id: r.try_get("planner_model_id")?,
                status: plan.status,
                plan,
                reason: r.try_get("reason")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn save_context_bundle_impl(
        &self,
        params: SaveContextBundleParams,
    ) -> Result<ContextBundle, StateError> {
        let b = params.bundle;
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO context_bundles \
             (bundle_id, workflow_id, target_task_id, target_model_id, context_digest, \
              bundle_json, taint_state_json, inline_bytes, omitted_bytes, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(b.bundle_id.as_uuid().to_string())
        .bind(b.workflow_id.as_uuid().to_string())
        .bind(b.target_task_id.as_uuid().to_string())
        .bind(&b.target_model_id)
        .bind(b.context_digest.as_str())
        .bind(serde_json::to_string(&b)?)
        .bind(serde_json::to_string(&b.merged_taint)?)
        .bind(b.total_inline_bytes as i64)
        .bind(b.omitted_raw_history_bytes as i64)
        .bind(format_ts(b.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(b)
    }

    pub(super) async fn get_context_bundle_impl(
        &self,
        bundle_id: ContextBundleId,
    ) -> Result<Option<ContextBundle>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT bundle_json FROM context_bundles WHERE bundle_id = $1")
            .bind(bundle_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            serde_json::from_str(&r.try_get::<String, _>("bundle_json")?)
                .map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn list_context_bundles_for_workflow_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT bundle_json FROM context_bundles WHERE workflow_id = $1 ORDER BY created_at DESC LIMIT 500",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|r| {
                serde_json::from_str(&r.try_get::<String, _>("bundle_json")?)
                    .map_err(StateError::Serialization)
            })
            .collect()
    }

    pub(super) async fn record_verification_impl(
        &self,
        params: RecordVerificationParams,
    ) -> Result<StoredVerification, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let wf_str = params.workflow_id.as_uuid().to_string();
        let plan_str = params.plan_id.map(|p| p.as_uuid().to_string());
        let task_str = params.task_id.map(|t| t.as_uuid().to_string());
        let mut effective_verdict = params.verdict;
        let mut effective_remediation_count = params.remediation_count;
        if matches!(
            effective_verdict,
            orbit_core::VerificationVerdict::RemediateReplan
                | orbit_core::VerificationVerdict::RetryTaskWithFeedback
        ) {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(&wf_str)
                .execute(&mut *tx)
                .await?;
            let used: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM verifications \
                 WHERE workflow_id = $1 \
                   AND verdict IN ('remediate_replan', 'retry_task_with_feedback') \
                   AND (($2::text IS NULL AND plan_id IS NULL) OR plan_id = $2) \
                   AND (verdict = 'remediate_replan' OR ($3::text IS NULL AND task_id IS NULL) OR task_id = $3)",
            )
            .bind(&wf_str)
            .bind(&plan_str)
            .bind(&task_str)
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
        let verdict_str = serde_json::to_value(effective_verdict)?
            .as_str()
            .unwrap_or("failed")
            .to_string();
        sqlx::query(
            "INSERT INTO verifications \
             (verification_id, workflow_id, plan_id, task_id, verdict, policy_json, \
              outcomes_json, remediation_count, verifier_model_id, detail, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(params.verification_id.as_uuid().to_string())
        .bind(&wf_str)
        .bind(&plan_str)
        .bind(&task_str)
        .bind(verdict_str)
        .bind(serde_json::to_string(&params.policy)?)
        .bind(serde_json::to_string(&params.outcomes)?)
        .bind(effective_remediation_count as i32)
        .bind(&params.verifier_model_id)
        .bind(&effective_detail)
        .bind(format_ts(params.created_at)?)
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
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM verifications WHERE verification_id = $1")
            .bind(verification_id.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.map(|r| {
            Ok(StoredVerification {
                verification_id: VerificationId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("verification_id")?,
                )?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                plan_id: r
                    .try_get::<Option<String>, _>("plan_id")?
                    .map(|s| parse_uuid_str(&s).map(PlanId::from_uuid))
                    .transpose()?,
                task_id: r
                    .try_get::<Option<String>, _>("task_id")?
                    .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                    .transpose()?,
                verdict: serde_json::from_value(json!(r.try_get::<String, _>("verdict")?))?,
                policy: serde_json::from_str(&r.try_get::<String, _>("policy_json")?)?,
                outcomes: serde_json::from_str(&r.try_get::<String, _>("outcomes_json")?)?,
                remediation_count: r.try_get::<i32, _>("remediation_count")? as u32,
                verifier_model_id: r.try_get("verifier_model_id")?,
                detail: r.try_get("detail")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            })
        })
        .transpose()
    }

    pub(super) async fn list_verifications_for_workflow_impl(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<StoredVerification>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM verifications WHERE workflow_id = $1 ORDER BY created_at DESC LIMIT 500",
        )
        .bind(workflow_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredVerification {
                verification_id: VerificationId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("verification_id")?,
                )?),
                workflow_id: WorkflowId::from_uuid(parse_uuid_str(
                    &r.try_get::<String, _>("workflow_id")?,
                )?),
                plan_id: r
                    .try_get::<Option<String>, _>("plan_id")?
                    .map(|s| parse_uuid_str(&s).map(PlanId::from_uuid))
                    .transpose()?,
                task_id: r
                    .try_get::<Option<String>, _>("task_id")?
                    .map(|s| parse_uuid_str(&s).map(TaskId::from_uuid))
                    .transpose()?,
                verdict: serde_json::from_value(json!(r.try_get::<String, _>("verdict")?))?,
                policy: serde_json::from_str(&r.try_get::<String, _>("policy_json")?)?,
                outcomes: serde_json::from_str(&r.try_get::<String, _>("outcomes_json")?)?,
                remediation_count: r.try_get::<i32, _>("remediation_count")? as u32,
                verifier_model_id: r.try_get("verifier_model_id")?,
                detail: r.try_get("detail")?,
                created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn upsert_provider_impl(
        &self,
        tenant_id: &orbit_core::TenantId,
        spec: &orbit_core::ProviderSpec,
        now: OffsetDateTime,
    ) -> Result<crate::store::StoredProvider, StateError> {
        orbit_core::validate_provider_spec(spec)?;
        let now_str = format_ts(now)?;
        let auth_json = serde_json::to_string(&spec.auth_scheme)?;
        let headers_json = serde_json::to_string(&spec.default_headers)?;
        let quirks_json = serde_json::to_string(&spec.quirks)?;
        let protocol_str = serde_json::to_value(spec.protocol)?
            .as_str()
            .unwrap_or("open_ai_compatible")
            .to_string();

        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO providers \
             (provider_id, tenant_id, display_name, protocol, base_url, \
              auth_scheme_json, default_headers_json, quirks_json, \
              default_rpm, default_tpm, enabled, builtin, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT (provider_id) DO UPDATE SET \
               tenant_id = EXCLUDED.tenant_id, \
               display_name = EXCLUDED.display_name, \
               protocol = EXCLUDED.protocol, \
               base_url = EXCLUDED.base_url, \
               auth_scheme_json = EXCLUDED.auth_scheme_json, \
               default_headers_json = EXCLUDED.default_headers_json, \
               quirks_json = EXCLUDED.quirks_json, \
               default_rpm = EXCLUDED.default_rpm, \
               default_tpm = EXCLUDED.default_tpm, \
               enabled = EXCLUDED.enabled, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(&spec.provider_id)
        .bind(tenant_id.as_str())
        .bind(&spec.display_name)
        .bind(&protocol_str)
        .bind(&spec.base_url)
        .bind(&auth_json)
        .bind(&headers_json)
        .bind(&quirks_json)
        .bind(spec.default_rpm.map(|v| v as i32))
        .bind(spec.default_tpm.map(|v| v as i32))
        .bind(i32::from(spec.enabled))
        .bind(i32::from(spec.builtin))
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
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM providers WHERE provider_id = $1")
            .bind(provider_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_provider).transpose()
    }

    pub(super) async fn list_providers_impl(
        &self,
        tenant_id: Option<&orbit_core::TenantId>,
    ) -> Result<Vec<crate::store::StoredProvider>, StateError> {
        let rows = match tenant_id {
            Some(tid) => {
                let mut tx = self.begin_tenant_tx(tid.as_str()).await?;
                let r = sqlx::query(
                    "SELECT * FROM providers WHERE tenant_id = $1 ORDER BY provider_id ASC LIMIT 500",
                )
                .bind(tid.as_str())
                .fetch_all(&mut *tx)
                .await?;
                tx.commit().await?;
                r
            }
            None => {
                let mut tx = self.begin_system_tx().await?;
                let r = sqlx::query("SELECT * FROM providers ORDER BY provider_id ASC LIMIT 500")
                    .fetch_all(&mut *tx)
                    .await?;
                tx.commit().await?;
                r
            }
        };
        rows.iter().map(row_to_provider).collect()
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
        let mut tx = self.begin_system_tx().await?;
        let res = sqlx::query("DELETE FROM providers WHERE provider_id = $1 AND builtin = 0")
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
        let created_str = format_ts(params.now)?;
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        sqlx::query(
            "INSERT INTO task_steering_directives
                (directive_id, tenant_id, task_id, source, actor, message, status, persistent, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7, $8)",
        )
        .bind(directive_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.task_id.as_uuid().to_string())
        .bind(&params.source)
        .bind(&params.actor)
        .bind(&params.message)
        .bind(params.persistent)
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
        let mut tx = self.begin_system_tx().await?;
        let task_str = task_id.as_uuid().to_string();
        let now_str = format_ts(now)?;
        let ep_i64 = attempt_epoch.as_u64() as i64;
        let rows = sqlx::query(
            "SELECT directive_id, tenant_id, source, actor, message, persistent, created_at
             FROM task_steering_directives
             WHERE task_id = $1 AND (status = 'pending' OR persistent = TRUE)
             ORDER BY created_at ASC
             FOR UPDATE",
        )
        .bind(&task_str)
        .fetch_all(&mut *tx)
        .await?;
        if !rows.is_empty() {
            sqlx::query(
                "UPDATE task_steering_directives
                 SET status = 'consumed', consumed_at = $1, consumed_attempt_epoch = $2
                 WHERE task_id = $3 AND status = 'pending' AND persistent = FALSE",
            )
            .bind(&now_str)
            .bind(ep_i64)
            .bind(&task_str)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id_str: String = row.try_get("directive_id")?;
            let tid_str: String = row.try_get("tenant_id")?;
            let created_str: String = row.try_get("created_at")?;
            let persistent = row.try_get::<bool, _>("persistent").unwrap_or(false);
            out.push(crate::store::SteeringDirectiveRecord {
                directive_id: parse_uuid_str(&id_str)?,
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
        Ok(out)
    }

    pub(super) async fn list_steering_directives_impl(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<crate::store::SteeringDirectiveRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT directive_id, tenant_id, task_id, source, actor, message, status, persistent, created_at, consumed_at, consumed_attempt_epoch
             FROM task_steering_directives
             WHERE task_id = $1 AND status != 'cleared'
             ORDER BY created_at ASC LIMIT 500",
        )
        .bind(task_id.as_uuid().to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id_str: String = row.try_get("directive_id")?;
            let tid_str: String = row.try_get("tenant_id")?;
            let created_str: String = row.try_get("created_at")?;
            let consumed_str: Option<String> = row.try_get("consumed_at")?;
            let consumed_ep: Option<i64> = row.try_get("consumed_attempt_epoch")?;
            let persistent = row.try_get::<bool, _>("persistent").unwrap_or(false);
            out.push(crate::store::SteeringDirectiveRecord {
                directive_id: parse_uuid_str(&id_str)?,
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
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query(
            "UPDATE task_steering_directives
             SET status = 'cleared', persistent = FALSE, consumed_at = $1
             WHERE tenant_id = $2 AND task_id = $3 AND directive_id = $4 AND status != 'cleared'",
        )
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .bind(task_id.as_uuid().to_string())
        .bind(directive_id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }
}
