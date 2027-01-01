//! PostgreSQL implementations for F2.2 verifier attestations and atomic one-shot Gatekeeper tokens
//! with strict fail-closed RLS (`begin_tenant_tx` — ZERO bare `&self.pool` queries).

use orbit_core::{
    ActionRiskClass, AttemptEpoch, AttestationId, ContentDigest, CoreError, EffectId, EventKind,
    ExecutionMode, ReceiptId, ReleaseTokenId, TaskId, TenantId, VerifierAttestation,
    VerifierDecision, WorkflowId,
};
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

use super::{format_ts, insert_event_tx, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{
    ConsumeGatekeeperTokenParams, IssueGatekeeperTokenParams, RecordEventParams,
    RecordVerifierAttestationParams, StoredGatekeeperToken, StoredVerifierAttestation,
};

fn row_to_attestation(row: &PgRow) -> Result<StoredVerifierAttestation, StateError> {
    let codes_json: String = row.try_get("rationale_codes_json")?;
    let summary_json: String = row.try_get("evidence_summary_json")?;
    Ok(StoredVerifierAttestation {
        attestation: VerifierAttestation {
            attestation_id: AttestationId::from_uuid(parse_uuid_str(
                &row.try_get::<String, _>("attestation_id")?,
            )?),
            tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
            task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
            attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64),
            receipt_id: ReceiptId::from_uuid(parse_uuid_str(
                &row.try_get::<String, _>("receipt_id")?,
            )?),
            card_digest: ContentDigest::new(row.try_get::<String, _>("card_digest")?)?,
            worker_model_pin: row.try_get("worker_model_pin")?,
            verifier_model_family: row.try_get("verifier_model_family")?,
            verdict: VerifierDecision::parse(&row.try_get::<String, _>("verdict")?)?,
            evidence_sha256: ContentDigest::new(row.try_get::<String, _>("evidence_sha256")?)?,
            rationale_codes: serde_json::from_str(&codes_json)?,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        },
        evidence_summary: serde_json::from_str(&summary_json)?,
        created_by: row.try_get("created_by")?,
    })
}

fn row_to_token(row: &PgRow) -> Result<StoredGatekeeperToken, StateError> {
    let receipt_raw: Option<String> = row.try_get("receipt_id")?;
    let att_raw: Option<String> = row.try_get("attestation_id")?;
    let consumed_raw: Option<String> = row.try_get("consumed_at")?;
    let eff_raw: Option<String> = row.try_get("consumed_by_effect_id")?;
    Ok(StoredGatekeeperToken {
        release_token_id: ReleaseTokenId::from_uuid(parse_uuid_str(
            &row.try_get::<String, _>("release_token_id")?,
        )?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        task_id: TaskId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("task_id")?)?),
        attempt_epoch: AttemptEpoch::new(row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64),
        card_digest: ContentDigest::new(row.try_get::<String, _>("card_digest")?)?,
        tool_id: row.try_get("tool_id")?,
        action_class: row.try_get("action_class")?,
        target_digest: ContentDigest::new(row.try_get::<String, _>("target_digest")?)?,
        action_risk_class: ActionRiskClass::parse(&row.try_get::<String, _>("action_risk_class")?)?,
        approved_via: row.try_get("approved_via")?,
        approved_by: row.try_get("approved_by")?,
        receipt_id: receipt_raw
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(ReceiptId::from_uuid),
        attestation_id: att_raw
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(AttestationId::from_uuid),
        issued_at: parse_ts(&row.try_get::<String, _>("issued_at")?)?,
        expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
        consumed_at: consumed_raw.as_deref().map(parse_ts).transpose()?,
        consumed_by_effect_id: eff_raw
            .as_deref()
            .map(parse_uuid_str)
            .transpose()?
            .map(EffectId::from_uuid),
    })
}

impl PostgresStore {
    pub(super) async fn record_verifier_attestation_atomic_impl(
        &self,
        params: RecordVerifierAttestationParams,
    ) -> Result<StoredVerifierAttestation, StateError> {
        let mut tx = self
            .begin_tenant_tx(params.attestation.tenant_id.as_str())
            .await?;
        let att = &params.attestation;
        let created_str = format_ts(att.created_at)?;
        let codes_json = serde_json::to_string(&att.rationale_codes)?;
        let summary_json = serde_json::to_string(&params.evidence_summary)?;

        sqlx::query(
            r#"INSERT INTO verifier_attestations (
                   attestation_id, tenant_id, task_id, attempt_epoch, receipt_id,
                   card_digest, worker_model_pin, verifier_model_family, verdict,
                   evidence_sha256, rationale_codes_json, evidence_summary_json,
                   created_by, created_at
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)"#,
        )
        .bind(att.attestation_id.to_string())
        .bind(att.tenant_id.as_str())
        .bind(att.task_id.to_string())
        .bind(att.attempt_epoch.as_u64() as i64)
        .bind(att.receipt_id.to_string())
        .bind(att.card_digest.as_str())
        .bind(&att.worker_model_pin)
        .bind(&att.verifier_model_family)
        .bind(att.verdict.as_str())
        .bind(att.evidence_sha256.as_str())
        .bind(&codes_json)
        .bind(&summary_json)
        .bind(&params.created_by)
        .bind(&created_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: att.created_at,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: Some(att.task_id),
                attempt_epoch: Some(att.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::VerifierAttestationRecorded,
                detail: serde_json::json!({
                    "attestation_id": att.attestation_id,
                    "receipt_id": att.receipt_id,
                    "card_digest": att.card_digest,
                    "verifier_model_family": att.verifier_model_family,
                    "verdict": att.verdict.as_str(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredVerifierAttestation {
            attestation: params.attestation,
            evidence_summary: params.evidence_summary,
            created_by: params.created_by,
        })
    }

    pub(super) async fn list_verifier_attestations_for_task_impl(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
        limit: u32,
    ) -> Result<Vec<StoredVerifierAttestation>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            r#"SELECT * FROM verifier_attestations
               WHERE tenant_id = $1 AND task_id = $2
               ORDER BY created_at DESC
               LIMIT $3"#,
        )
        .bind(tenant_id.as_str())
        .bind(task_id.to_string())
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let out = rows
            .iter()
            .map(row_to_attestation)
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn get_latest_verifier_attestation_for_task_impl(
        &self,
        tenant_id: &TenantId,
        task_id: TaskId,
    ) -> Result<Option<StoredVerifierAttestation>, StateError> {
        let mut items = self
            .list_verifier_attestations_for_task_impl(tenant_id, task_id, 1)
            .await?;
        Ok(items.pop())
    }

    pub(super) async fn issue_gatekeeper_release_token_atomic_impl(
        &self,
        params: IssueGatekeeperTokenParams,
    ) -> Result<StoredGatekeeperToken, StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let issued_str = format_ts(params.issued_at)?;
        let expires_str = format_ts(params.expires_at)?;

        sqlx::query(
            r#"INSERT INTO gatekeeper_release_tokens (
                   release_token_id, tenant_id, task_id, attempt_epoch, card_digest,
                   tool_id, action_class, target_digest, action_risk_class,
                   token_hmac_sha256, approved_via, approved_by, receipt_id,
                   attestation_id, issued_at, expires_at
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)"#,
        )
        .bind(params.release_token_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.task_id.to_string())
        .bind(params.attempt_epoch.as_u64() as i64)
        .bind(params.card_digest.as_str())
        .bind(&params.tool_id)
        .bind(&params.action_class)
        .bind(params.target_digest.as_str())
        .bind(params.action_risk_class.as_str())
        .bind(&params.token_hmac_sha256)
        .bind(&params.approved_via)
        .bind(&params.approved_by)
        .bind(params.receipt_id.map(|r| r.to_string()))
        .bind(params.attestation_id.map(|a| a.to_string()))
        .bind(&issued_str)
        .bind(&expires_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.issued_at,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::GatekeeperReleaseGranted,
                detail: serde_json::json!({
                    "release_token_id": params.release_token_id,
                    "tool_id": params.tool_id,
                    "action_risk_class": params.action_risk_class.as_str(),
                    "approved_via": params.approved_via,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(StoredGatekeeperToken {
            release_token_id: params.release_token_id,
            tenant_id: params.tenant_id,
            task_id: params.task_id,
            attempt_epoch: params.attempt_epoch,
            card_digest: params.card_digest,
            tool_id: params.tool_id,
            action_class: params.action_class,
            target_digest: params.target_digest,
            action_risk_class: params.action_risk_class,
            approved_via: params.approved_via,
            approved_by: params.approved_by,
            receipt_id: params.receipt_id,
            attestation_id: params.attestation_id,
            issued_at: params.issued_at,
            expires_at: params.expires_at,
            consumed_at: None,
            consumed_by_effect_id: None,
        })
    }

    pub(super) async fn consume_gatekeeper_release_token_atomic_impl(
        &self,
        params: ConsumeGatekeeperTokenParams,
    ) -> Result<StoredGatekeeperToken, StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let row = sqlx::query(
            r#"SELECT * FROM gatekeeper_release_tokens
               WHERE tenant_id = $1 AND token_hmac_sha256 = $2
               FOR UPDATE"#,
        )
        .bind(params.tenant_id.as_str())
        .bind(&params.token_hmac_sha256)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            StateError::Core(CoreError::ReleaseTokenInvalid {
                reason: "release token not found for tenant".to_string(),
            })
        })?;

        let tok = row_to_token(&row)?;
        if tok.task_id != params.task_id
            || tok.attempt_epoch != params.attempt_epoch
            || tok.card_digest != params.card_digest
            || tok.tool_id != params.tool_id
            || tok.target_digest != params.target_digest
        {
            return Err(StateError::Core(CoreError::ReleaseTokenScopeMismatch {
                reason: "token does not match invoking task/epoch/card/tool/target scope"
                    .to_string(),
            }));
        }
        if tok.consumed_at.is_some() {
            return Err(StateError::Core(CoreError::ReleaseTokenAlreadyConsumed));
        }
        if tok.expires_at <= params.now {
            return Err(StateError::Core(CoreError::ReleaseTokenExpired));
        }

        let now_str = format_ts(params.now)?;
        let res = sqlx::query(
            r#"UPDATE gatekeeper_release_tokens
               SET consumed_at = $1, consumed_by_effect_id = $2
               WHERE tenant_id = $3 AND release_token_id = $4 AND consumed_at IS NULL"#,
        )
        .bind(&now_str)
        .bind(params.effect_id.map(|e| e.to_string()))
        .bind(params.tenant_id.as_str())
        .bind(tok.release_token_id.to_string())
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() != 1 {
            return Err(StateError::Core(CoreError::ReleaseTokenAlreadyConsumed));
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: Some(params.task_id),
                attempt_epoch: Some(params.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::GatekeeperReleaseConsumed,
                detail: serde_json::json!({
                    "release_token_id": tok.release_token_id,
                    "tool_id": tok.tool_id,
                    "effect_id": params.effect_id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        let mut updated = tok;
        updated.consumed_at = Some(params.now);
        updated.consumed_by_effect_id = params.effect_id;
        Ok(updated)
    }

    pub(super) async fn list_gatekeeper_release_tokens_impl(
        &self,
        tenant_id: &TenantId,
        task_id: Option<TaskId>,
        limit: u32,
    ) -> Result<Vec<StoredGatekeeperToken>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let tid_str = task_id.map(|t| t.to_string());
        let rows = sqlx::query(
            r#"SELECT * FROM gatekeeper_release_tokens
               WHERE tenant_id = $1
                 AND ($2::text IS NULL OR task_id = $2)
               ORDER BY issued_at DESC
               LIMIT $3"#,
        )
        .bind(tenant_id.as_str())
        .bind(tid_str.as_deref())
        .bind(limit.clamp(1, 500) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let out = rows
            .iter()
            .map(row_to_token)
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(out)
    }
}
