//! SQLite implementations for F2.3 earned autonomy, evidence windows, promotion requests,
//! append-only trust-tier audit log, and policy-guarded Worker Card schedules.

use orbit_core::{
    ActionRiskClass, AttemptEpoch, ContentDigest, CoreError, EffectReversibilityClass, EventKind,
    ExecutionMode, PromotionRequestId, ReceiptId, ScheduleId, TaskId, TenantId, TrustTier,
    WorkerCardId, WorkflowId,
};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{fmt_ts, parse_ts, parse_uuid, SqliteStore};
use crate::error::StateError;
use crate::store::{
    ApplyTrustDemotionParams, CreateCardScheduleParams, CreateTrustPromotionParams,
    StoredActionOutcomeEvidence, StoredTrustPromotionRequest, StoredTrustTierAudit,
    StoredWorkerCardSchedule,
};

fn row_to_promotion(row: &SqliteRow) -> Result<StoredTrustPromotionRequest, StateError> {
    let snap_json: String = row.try_get("eligibility_snapshot_json")?;
    let reviewed_raw: Option<String> = row.try_get("reviewed_at")?;
    Ok(StoredTrustPromotionRequest {
        request_id: PromotionRequestId::from_uuid(parse_uuid(
            &row.try_get::<String, _>("request_id")?,
        )?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        card_id: WorkerCardId::from_uuid(parse_uuid(&row.try_get::<String, _>("card_id")?)?),
        card_digest: ContentDigest::new(row.try_get::<String, _>("card_digest")?)?,
        action_risk_class: ActionRiskClass::parse(&row.try_get::<String, _>("action_risk_class")?)?,
        from_tier: TrustTier::parse(&row.try_get::<String, _>("from_tier")?)?,
        to_tier: TrustTier::parse(&row.try_get::<String, _>("to_tier")?)?,
        stage: row.try_get("stage")?,
        eligibility_snapshot: serde_json::from_str(&snap_json)?,
        status: row.try_get("status")?,
        requested_by: row.try_get("requested_by")?,
        reviewed_by: row.try_get("reviewed_by")?,
        review_note: row.try_get("review_note")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        reviewed_at: reviewed_raw.as_deref().map(parse_ts).transpose()?,
    })
}

fn row_to_audit(row: &SqliteRow) -> Result<StoredTrustTierAudit, StateError> {
    let reset_raw: Option<String> = row.try_get("evidence_window_reset_at")?;
    Ok(StoredTrustTierAudit {
        audit_id: parse_uuid(&row.try_get::<String, _>("audit_id")?)?,
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        card_digest: ContentDigest::new(row.try_get::<String, _>("card_digest")?)?,
        action_risk_class: ActionRiskClass::parse(&row.try_get::<String, _>("action_risk_class")?)?,
        from_tier: TrustTier::parse(&row.try_get::<String, _>("from_tier")?)?,
        to_tier: TrustTier::parse(&row.try_get::<String, _>("to_tier")?)?,
        trigger_kind: row.try_get("trigger_kind")?,
        actor: row.try_get("actor")?,
        reason: row.try_get("reason")?,
        evidence_window_reset_at: reset_raw.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_schedule(row: &SqliteRow) -> Result<StoredWorkerCardSchedule, StateError> {
    let input_raw: String = row.try_get("input_json")?;
    let last_raw: Option<String> = row.try_get("last_run_at")?;
    Ok(StoredWorkerCardSchedule {
        schedule_id: ScheduleId::from_uuid(parse_uuid(&row.try_get::<String, _>("schedule_id")?)?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        card_id: WorkerCardId::from_uuid(parse_uuid(&row.try_get::<String, _>("card_id")?)?),
        pinned_card_digest: ContentDigest::new(row.try_get::<String, _>("pinned_card_digest")?)?,
        action_risk_class: ActionRiskClass::parse(&row.try_get::<String, _>("action_risk_class")?)?,
        interval_seconds: row.try_get::<i64, _>("interval_seconds")?.max(1) as u64,
        input_json: serde_json::from_str(&input_raw)?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        audit_probe_bps: row.try_get::<i64, _>("audit_probe_bps")?.clamp(500, 1_000) as u32,
        run_seq: row.try_get::<i64, _>("run_seq")?.max(0) as u64,
        last_run_at: last_raw.as_deref().map(parse_ts).transpose()?,
        next_run_at: parse_ts(&row.try_get::<String, _>("next_run_at")?)?,
        created_by: row.try_get("created_by")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

impl SqliteStore {
    pub(super) async fn list_card_action_outcomes_since_impl(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        since: Option<OffsetDateTime>,
        limit: u32,
    ) -> Result<Vec<StoredActionOutcomeEvidence>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let since_str = since.map(fmt_ts).transpose()?;
        let rows = sqlx::query(
            r#"SELECT * FROM action_outcome_evidence
               WHERE tenant_id = ?
                 AND card_digest = ?
                 AND (? IS NULL OR recorded_at > ?)
               ORDER BY recorded_at DESC
               LIMIT ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(card_digest.as_str())
        .bind(since_str.as_deref())
        .bind(since_str.as_deref())
        .bind(limit.clamp(1, 1_000) as i64)
        .fetch_all(&mut *tx)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(StoredActionOutcomeEvidence {
                evidence_id: parse_uuid(&r.try_get::<String, _>("evidence_id")?)?,
                tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
                receipt_id: ReceiptId::from_uuid(parse_uuid(
                    &r.try_get::<String, _>("receipt_id")?,
                )?),
                task_id: TaskId::from_uuid(parse_uuid(&r.try_get::<String, _>("task_id")?)?),
                attempt_epoch: AttemptEpoch::new(
                    r.try_get::<i64, _>("attempt_epoch")?.max(0) as u64
                ),
                action_class: r.try_get("action_class")?,
                reversibility_class: EffectReversibilityClass::parse(
                    &r.try_get::<String, _>("reversibility_class")?,
                )?,
                verification_status: r.try_get("verification_status")?,
                conflict_status: r.try_get("conflict_status")?,
                human_override: r.try_get("human_override")?,
                recorded_at: parse_ts(&r.try_get::<String, _>("recorded_at")?)?,
            });
        }
        tx.commit().await?;
        // Reverse newest-N rows back into chronological order for CUSUM / dual-window drift.
        out.reverse();
        Ok(out)
    }

    pub(super) async fn get_worker_card_trust_window_reset_impl(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        action_risk_class: ActionRiskClass,
    ) -> Result<Option<OffsetDateTime>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let raw: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT evidence_window_reset_at
               FROM worker_card_trust_states
               WHERE tenant_id = ? AND card_digest = ? AND action_risk_class = ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(card_digest.as_str())
        .bind(action_risk_class.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        raw.flatten().as_deref().map(parse_ts).transpose()
    }

    pub(super) async fn create_trust_promotion_request_atomic_impl(
        &self,
        params: CreateTrustPromotionParams,
    ) -> Result<StoredTrustPromotionRequest, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let now_str = fmt_ts(params.now)?;
        let snap_json = serde_json::to_string(&params.eligibility_snapshot)?;

        sqlx::query(
            r#"INSERT INTO trust_promotion_requests (
                   request_id, tenant_id, card_id, card_digest, action_risk_class,
                   from_tier, to_tier, stage, eligibility_snapshot_json, status,
                   requested_by, created_at
               ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?)"#,
        )
        .bind(params.request_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.card_id.to_string())
        .bind(params.card_digest.as_str())
        .bind(params.action_risk_class.as_str())
        .bind(params.from_tier.as_str())
        .bind(params.to_tier.as_str())
        .bind(&params.stage)
        .bind(&snap_json)
        .bind(&params.requested_by)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            &params.tenant_id,
            WorkflowId::from_uuid(Uuid::nil()),
            None,
            None,
            ExecutionMode::Live,
            EventKind::TrustTierPromotionRequested,
            serde_json::json!({
                "request_id": params.request_id,
                "card_id": params.card_id,
                "card_digest": params.card_digest,
                "action_risk_class": params.action_risk_class.as_str(),
                "from_tier": params.from_tier.as_str(),
                "to_tier": params.to_tier.as_str(),
            }),
            params.now,
        )
        .await?;

        tx.commit().await?;
        Ok(StoredTrustPromotionRequest {
            request_id: params.request_id,
            tenant_id: params.tenant_id,
            card_id: params.card_id,
            card_digest: params.card_digest,
            action_risk_class: params.action_risk_class,
            from_tier: params.from_tier,
            to_tier: params.to_tier,
            stage: params.stage,
            eligibility_snapshot: params.eligibility_snapshot,
            status: "pending".to_string(),
            requested_by: params.requested_by,
            reviewed_by: None,
            review_note: None,
            created_at: params.now,
            reviewed_at: None,
        })
    }

    pub(super) async fn list_trust_promotion_requests_impl(
        &self,
        tenant_id: &TenantId,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<StoredTrustPromotionRequest>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let rows = sqlx::query(
            r#"SELECT * FROM trust_promotion_requests
               WHERE tenant_id = ?
                 AND (? IS NULL OR status = ?)
               ORDER BY created_at DESC
               LIMIT ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(status)
        .bind(status)
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let out = rows
            .iter()
            .map(row_to_promotion)
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn decide_trust_promotion_atomic_impl(
        &self,
        tenant_id: &TenantId,
        request_id: PromotionRequestId,
        approve: bool,
        reviewed_by: &str,
        review_note: &str,
        now: OffsetDateTime,
    ) -> Result<StoredTrustPromotionRequest, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT * FROM trust_promotion_requests WHERE tenant_id = ? AND request_id = ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(request_id.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound(format!("promotion request {request_id} not found")))?;

        let mut req = row_to_promotion(&row)?;
        if req.status != "pending" {
            return Err(StateError::Core(CoreError::AutonomyPromotionIneligible {
                reason: format!("promotion request {request_id} is already '{}'", req.status),
            }));
        }

        let now_str = fmt_ts(now)?;
        let new_status = if approve { "approved" } else { "rejected" };
        sqlx::query(
            r#"UPDATE trust_promotion_requests
               SET status = ?, reviewed_by = ?, review_note = ?, reviewed_at = ?
               WHERE tenant_id = ? AND request_id = ? AND status = 'pending'"#,
        )
        .bind(new_status)
        .bind(reviewed_by)
        .bind(review_note)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .bind(request_id.to_string())
        .execute(&mut *tx)
        .await?;

        if approve {
            // CodeRabbit #15: Revalidate card status + current trust tier inside the transaction
            // so a stale pending request cannot bypass a subsequent quarantine or revocation.
            let card_status: Option<String> = sqlx::query_scalar(
                r#"SELECT status FROM worker_cards WHERE tenant_id = ? AND card_id = ?"#,
            )
            .bind(tenant_id.as_str())
            .bind(req.card_id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
            if card_status.as_deref() != Some("active") {
                return Err(StateError::Core(CoreError::WorkerCardRevoked {
                    card_id: req.card_id.to_string(),
                    reason: format!(
                        "worker card status is '{}', cannot approve promotion",
                        card_status.as_deref().unwrap_or("missing")
                    ),
                }));
            }
            let current_tier_raw: Option<String> = sqlx::query_scalar(
                r#"SELECT trust_tier FROM worker_card_trust_states
                   WHERE tenant_id = ? AND card_digest = ? AND action_risk_class = ?"#,
            )
            .bind(tenant_id.as_str())
            .bind(req.card_digest.as_str())
            .bind(req.action_risk_class.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            let current_tier_str = current_tier_raw.as_deref().unwrap_or("manual");
            if current_tier_str != req.from_tier.as_str() {
                return Err(StateError::Core(CoreError::AutonomyPromotionIneligible {
                    reason: format!(
                        "stale promotion request: current tier is '{current_tier_str}', expected '{}'",
                        req.from_tier.as_str()
                    ),
                }));
            }

            sqlx::query(
                r#"UPDATE worker_card_trust_states
                   SET trust_tier = ?, updated_by = ?, updated_at = ?
                   WHERE tenant_id = ? AND card_digest = ? AND action_risk_class = ?"#,
            )
            .bind(req.to_tier.as_str())
            .bind(reviewed_by)
            .bind(&now_str)
            .bind(tenant_id.as_str())
            .bind(req.card_digest.as_str())
            .bind(req.action_risk_class.as_str())
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"INSERT INTO trust_tier_audit_log (
                       audit_id, tenant_id, card_digest, action_risk_class,
                       from_tier, to_tier, trigger_kind, actor, reason, created_at
                   ) VALUES (?, ?, ?, ?, ?, ?, 'human_promotion', ?, ?, ?)"#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(tenant_id.as_str())
            .bind(req.card_digest.as_str())
            .bind(req.action_risk_class.as_str())
            .bind(req.from_tier.as_str())
            .bind(req.to_tier.as_str())
            .bind(reviewed_by)
            .bind(review_note)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;

            Self::append_workspace_event_tx(
                &mut tx,
                tenant_id,
                WorkflowId::from_uuid(Uuid::nil()),
                None,
                None,
                ExecutionMode::Live,
                EventKind::TrustTierPromoted,
                serde_json::json!({
                    "request_id": request_id,
                    "card_digest": req.card_digest,
                    "action_risk_class": req.action_risk_class.as_str(),
                    "from_tier": req.from_tier.as_str(),
                    "to_tier": req.to_tier.as_str(),
                    "reviewed_by": reviewed_by,
                }),
                now,
            )
            .await?;
        }

        tx.commit().await?;
        req.status = new_status.to_string();
        req.reviewed_by = Some(reviewed_by.to_string());
        req.review_note = Some(review_note.to_string());
        req.reviewed_at = Some(now);
        Ok(req)
    }

    pub(super) async fn apply_trust_demotion_atomic_impl(
        &self,
        params: ApplyTrustDemotionParams,
    ) -> Result<StoredTrustTierAudit, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let now_str = fmt_ts(params.now)?;
        let audit_id = Uuid::new_v4();

        sqlx::query(
            r#"UPDATE worker_card_trust_states
               SET trust_tier = ?, evidence_window_reset_at = ?, updated_by = ?, updated_at = ?
               WHERE tenant_id = ? AND card_digest = ? AND action_risk_class = ?"#,
        )
        .bind(params.to_tier.as_str())
        .bind(&now_str)
        .bind(&params.actor)
        .bind(&now_str)
        .bind(params.tenant_id.as_str())
        .bind(params.card_digest.as_str())
        .bind(params.action_risk_class.as_str())
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO trust_tier_audit_log (
                   audit_id, tenant_id, card_digest, action_risk_class,
                   from_tier, to_tier, trigger_kind, actor, reason,
                   evidence_window_reset_at, created_at
               ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        )
        .bind(audit_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.card_digest.as_str())
        .bind(params.action_risk_class.as_str())
        .bind(params.from_tier.as_str())
        .bind(params.to_tier.as_str())
        .bind(&params.trigger_kind)
        .bind(&params.actor)
        .bind(&params.reason)
        .bind(&now_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            &params.tenant_id,
            WorkflowId::from_uuid(Uuid::nil()),
            None,
            None,
            ExecutionMode::Live,
            EventKind::TrustTierAutoDemoted,
            serde_json::json!({
                "audit_id": audit_id,
                "card_digest": params.card_digest,
                "action_risk_class": params.action_risk_class.as_str(),
                "from_tier": params.from_tier.as_str(),
                "to_tier": params.to_tier.as_str(),
                "trigger_kind": params.trigger_kind,
                "reason": params.reason,
            }),
            params.now,
        )
        .await?;

        tx.commit().await?;
        Ok(StoredTrustTierAudit {
            audit_id,
            tenant_id: params.tenant_id,
            card_digest: params.card_digest,
            action_risk_class: params.action_risk_class,
            from_tier: params.from_tier,
            to_tier: params.to_tier,
            trigger_kind: params.trigger_kind,
            actor: params.actor,
            reason: params.reason,
            evidence_window_reset_at: Some(params.now),
            created_at: params.now,
        })
    }

    pub(super) async fn list_trust_tier_audit_log_impl(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
        limit: u32,
    ) -> Result<Vec<StoredTrustTierAudit>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let rows = sqlx::query(
            r#"SELECT * FROM trust_tier_audit_log
               WHERE tenant_id = ? AND card_digest = ?
               ORDER BY created_at DESC
               LIMIT ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(card_digest.as_str())
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let out = rows
            .iter()
            .map(row_to_audit)
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn create_worker_card_schedule_atomic_impl(
        &self,
        params: CreateCardScheduleParams,
    ) -> Result<StoredWorkerCardSchedule, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let now_str = fmt_ts(params.now)?;
        let next_run = params.now + Duration::seconds(params.interval_seconds.max(1) as i64);
        let next_str = fmt_ts(next_run)?;
        let input_str = serde_json::to_string(&params.input_json)?;
        let bps = params.audit_probe_bps.clamp(500, 1_000);

        sqlx::query(
            r#"INSERT INTO worker_card_schedules (
                   schedule_id, tenant_id, card_id, pinned_card_digest, action_risk_class,
                   interval_seconds, input_json, enabled, audit_probe_bps, run_seq,
                   next_run_at, created_by, created_at
               ) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, 0, ?, ?, ?)"#,
        )
        .bind(params.schedule_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.card_id.to_string())
        .bind(params.pinned_card_digest.as_str())
        .bind(params.action_risk_class.as_str())
        .bind(params.interval_seconds.max(1) as i64)
        .bind(&input_str)
        .bind(bps as i64)
        .bind(&next_str)
        .bind(&params.created_by)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        Self::append_workspace_event_tx(
            &mut tx,
            &params.tenant_id,
            WorkflowId::from_uuid(Uuid::nil()),
            None,
            None,
            ExecutionMode::Live,
            EventKind::CardScheduleCreated,
            serde_json::json!({
                "schedule_id": params.schedule_id,
                "card_id": params.card_id,
                "pinned_card_digest": params.pinned_card_digest,
                "audit_probe_bps": bps,
            }),
            params.now,
        )
        .await?;

        tx.commit().await?;
        Ok(StoredWorkerCardSchedule {
            schedule_id: params.schedule_id,
            tenant_id: params.tenant_id,
            card_id: params.card_id,
            pinned_card_digest: params.pinned_card_digest,
            action_risk_class: params.action_risk_class,
            interval_seconds: params.interval_seconds.max(1),
            input_json: params.input_json,
            enabled: true,
            audit_probe_bps: bps,
            run_seq: 0,
            last_run_at: None,
            next_run_at: next_run,
            created_by: params.created_by,
            created_at: params.now,
        })
    }

    pub(super) async fn get_worker_card_schedule_impl(
        &self,
        tenant_id: &TenantId,
        schedule_id: ScheduleId,
    ) -> Result<Option<StoredWorkerCardSchedule>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT * FROM worker_card_schedules WHERE tenant_id = ? AND schedule_id = ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(schedule_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        let out = row.as_ref().map(row_to_schedule).transpose()?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn list_worker_card_schedules_impl(
        &self,
        tenant_id: &TenantId,
        limit: u32,
    ) -> Result<Vec<StoredWorkerCardSchedule>, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let rows = sqlx::query(
            r#"SELECT * FROM worker_card_schedules
               WHERE tenant_id = ?
               ORDER BY created_at DESC
               LIMIT ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let out = rows
            .iter()
            .map(row_to_schedule)
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn set_worker_card_schedule_enabled_impl(
        &self,
        tenant_id: &TenantId,
        schedule_id: ScheduleId,
        enabled: bool,
    ) -> Result<StoredWorkerCardSchedule, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        sqlx::query(
            r#"UPDATE worker_card_schedules
               SET enabled = ?
               WHERE tenant_id = ? AND schedule_id = ?"#,
        )
        .bind(i64::from(enabled))
        .bind(tenant_id.as_str())
        .bind(schedule_id.to_string())
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query(
            r#"SELECT * FROM worker_card_schedules WHERE tenant_id = ? AND schedule_id = ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(schedule_id.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ScheduleNotFound {
                schedule_id: schedule_id.to_string(),
            })
        })?;
        let out = row_to_schedule(&row)?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn advance_worker_card_schedule_atomic_impl(
        &self,
        tenant_id: &TenantId,
        schedule_id: ScheduleId,
        now: OffsetDateTime,
    ) -> Result<StoredWorkerCardSchedule, StateError> {
        let mut tx = self.writer_pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT * FROM worker_card_schedules WHERE tenant_id = ? AND schedule_id = ?"#,
        )
        .bind(tenant_id.as_str())
        .bind(schedule_id.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ScheduleNotFound {
                schedule_id: schedule_id.to_string(),
            })
        })?;
        let mut sched = row_to_schedule(&row)?;
        let new_seq = sched.run_seq.saturating_add(1);
        let next_run = now + Duration::seconds(sched.interval_seconds.max(1) as i64);
        let now_str = fmt_ts(now)?;
        let next_str = fmt_ts(next_run)?;
        sqlx::query(
            r#"UPDATE worker_card_schedules
               SET run_seq = ?, last_run_at = ?, next_run_at = ?
               WHERE tenant_id = ? AND schedule_id = ?"#,
        )
        .bind(new_seq as i64)
        .bind(&now_str)
        .bind(&next_str)
        .bind(tenant_id.as_str())
        .bind(schedule_id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        sched.run_seq = new_seq;
        sched.last_run_at = Some(now);
        sched.next_run_at = next_run;
        Ok(sched)
    }
}
