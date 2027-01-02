//! PostgreSQL implementations for F1.2 signed Run Receipts, signing keys, and outcome evidence
//! with fail-closed RLS (`begin_tenant_tx`).

use orbit_core::{
    ContentDigest, EffectReversibilityClass, EventKind, ReceiptId, SignerTrustTier,
    SigningKeyRecord, SigningKeyStatus, TenantId, WorkspaceId,
};
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

use super::{format_ts, insert_event_tx, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{
    RecordEventParams, SaveRunReceiptParams, StoredActionOutcomeEvidence, StoredRunReceipt,
};

fn row_to_key(row: &PgRow) -> Result<SigningKeyRecord, StateError> {
    let rotated_at: Option<String> = row.try_get("rotated_at")?;
    let revoked_at: Option<String> = row.try_get("revoked_at")?;
    Ok(SigningKeyRecord {
        kid: row.try_get("kid")?,
        public_key_hex: row.try_get("public_key_hex")?,
        signer_trust_tier: SignerTrustTier::parse(&row.try_get::<String, _>("signer_trust_tier")?)?,
        status: SigningKeyStatus::parse(&row.try_get::<String, _>("status")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        rotated_at: rotated_at.as_deref().map(parse_ts).transpose()?,
        revoked_at: revoked_at.as_deref().map(parse_ts).transpose()?,
        revocation_reason: row.try_get("revocation_reason")?,
    })
}

fn row_to_receipt(row: &PgRow) -> Result<StoredRunReceipt, StateError> {
    let ws_raw: Option<String> = row.try_get("workspace_id")?;
    let workspace_id = ws_raw
        .as_deref()
        .map(|s| parse_uuid_str(s).map(WorkspaceId::from_uuid))
        .transpose()?;
    let env_json: String = row.try_get("envelope_json")?;
    Ok(StoredRunReceipt {
        receipt_id: ReceiptId::from_uuid(parse_uuid_str(row.try_get("receipt_id")?)?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        task_id: orbit_core::TaskId::from_uuid(parse_uuid_str(row.try_get("task_id")?)?),
        attempt_epoch: orbit_core::AttemptEpoch::new(
            row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64,
        ),
        workspace_id,
        commit_id: row.try_get("commit_id")?,
        worker_id: row.try_get("worker_id")?,
        schema_version: row.try_get("schema_version")?,
        signer_kid: row.try_get("signer_kid")?,
        signer_trust_tier: SignerTrustTier::parse(&row.try_get::<String, _>("signer_trust_tier")?)?,
        signer_seq: row.try_get::<i64, _>("signer_seq")?.max(0) as u64,
        pre_redaction_payload_sha256: ContentDigest::new(
            row.try_get::<String, _>("pre_redaction_payload_sha256")?,
        )?,
        redacted: row.try_get("redacted")?,
        envelope: serde_json::from_str(&env_json)?,
        payload_json: row.try_get("payload_json")?,
        signed_at: parse_ts(&row.try_get::<String, _>("signed_at")?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_evidence(row: &PgRow) -> Result<StoredActionOutcomeEvidence, StateError> {
    Ok(StoredActionOutcomeEvidence {
        evidence_id: parse_uuid_str(row.try_get("evidence_id")?)?,
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        receipt_id: ReceiptId::from_uuid(parse_uuid_str(row.try_get("receipt_id")?)?),
        task_id: orbit_core::TaskId::from_uuid(parse_uuid_str(row.try_get("task_id")?)?),
        attempt_epoch: orbit_core::AttemptEpoch::new(
            row.try_get::<i64, _>("attempt_epoch")?.max(0) as u64,
        ),
        action_class: row.try_get("action_class")?,
        reversibility_class: EffectReversibilityClass::parse(
            &row.try_get::<String, _>("reversibility_class")?,
        )?,
        verification_status: row.try_get("verification_status")?,
        conflict_status: row.try_get("conflict_status")?,
        human_override: row.try_get("human_override")?,
        recorded_at: parse_ts(&row.try_get::<String, _>("recorded_at")?)?,
    })
}

impl PostgresStore {
    pub(super) async fn upsert_receipt_signing_key_impl(
        &self,
        tenant_id: &TenantId,
        key: &SigningKeyRecord,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let created = format_ts(key.created_at)?;
        let rotated = key.rotated_at.map(format_ts).transpose()?;
        let revoked = key.revoked_at.map(format_ts).transpose()?;
        sqlx::query(
            "INSERT INTO receipt_signing_keys
                (kid, tenant_id, public_key_hex, signer_trust_tier, status, created_at, rotated_at, revoked_at, revocation_reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT(kid) DO UPDATE SET
                status = excluded.status,
                rotated_at = excluded.rotated_at,
                revoked_at = excluded.revoked_at,
                revocation_reason = excluded.revocation_reason",
        )
        .bind(&key.kid)
        .bind(tenant_id.as_str())
        .bind(&key.public_key_hex)
        .bind(key.signer_trust_tier.as_str())
        .bind(key.status.as_str())
        .bind(&created)
        .bind(rotated)
        .bind(revoked)
        .bind(&key.revocation_reason)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_receipt_signing_key_impl(
        &self,
        tenant_id: &TenantId,
        kid: &str,
    ) -> Result<Option<SigningKeyRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT kid, public_key_hex, signer_trust_tier, status, created_at, rotated_at, revoked_at, revocation_reason
             FROM receipt_signing_keys
             WHERE tenant_id = $1 AND kid = $2",
        )
        .bind(tenant_id.as_str())
        .bind(kid)
        .fetch_optional(&mut *tx)
        .await?;
        row.as_ref().map(row_to_key).transpose()
    }

    pub(super) async fn list_receipt_signing_keys_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<SigningKeyRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT kid, public_key_hex, signer_trust_tier, status, created_at, rotated_at, revoked_at, revocation_reason
             FROM receipt_signing_keys
             WHERE tenant_id = $1
             ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        rows.iter().map(row_to_key).collect()
    }

    pub(super) async fn save_run_receipt_atomic_impl(
        &self,
        params: SaveRunReceiptParams,
    ) -> Result<StoredRunReceipt, StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let now_str = format_ts(params.now)?;
        let signed_str = format_ts(params.payload.signed_at)?;
        let env_json = serde_json::to_string(&params.envelope)?;
        let payload_json = serde_json::to_string(&params.payload)?;
        let ws_id = params
            .payload
            .workspace_proof
            .as_ref()
            .map(|w| w.workspace_id);
        let commit_id = params
            .payload
            .workspace_proof
            .as_ref()
            .and_then(|w| w.commit_id.clone());

        sqlx::query(
            "INSERT INTO run_receipts (
                receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(params.payload.receipt_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.payload.worker.task_id.to_string())
        .bind(params.payload.worker.attempt_epoch.as_u64() as i64)
        .bind(ws_id.map(|w| w.to_string()))
        .bind(&commit_id)
        .bind(&params.payload.worker.worker_id)
        .bind(&params.payload.schema_version)
        .bind(&params.payload.signer_kid)
        .bind(params.payload.signer_trust_tier.as_str())
        .bind(params.payload.signer_seq as i64)
        .bind(params.payload.pre_redaction_payload_sha256.as_str())
        .bind(params.payload.redacted)
        .bind(&env_json)
        .bind(&payload_json)
        .bind(&signed_str)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        // Automatically resolve card_digest for card-bound tasks within the same transaction.
        let card_digest_opt: Option<String> = sqlx::query_scalar(
            "SELECT detail_json FROM events
             WHERE task_id = $1 AND event_kind = 'worker_card_compiled_to_task'
             ORDER BY seq_id DESC LIMIT 1",
        )
        .bind(params.payload.worker.task_id.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .and_then(|raw: String| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.get("card_digest")
                .and_then(|d| d.as_str())
                .map(String::from)
        });

        for outcome in &params.payload.action_outcomes {
            let ev_id = Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO action_outcome_evidence (
                    evidence_id, tenant_id, receipt_id, task_id, attempt_epoch,
                    action_class, reversibility_class, verification_status,
                    conflict_status, human_override, recorded_at, card_digest
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(ev_id)
            .bind(params.tenant_id.as_str())
            .bind(params.payload.receipt_id.to_string())
            .bind(params.payload.worker.task_id.to_string())
            .bind(params.payload.worker.attempt_epoch.as_u64() as i64)
            .bind(&outcome.action_class)
            .bind(outcome.reversibility_class.as_str())
            .bind(&outcome.verification_status)
            .bind(&outcome.conflict_status)
            .bind(&outcome.human_override)
            .bind(&now_str)
            .bind(card_digest_opt.as_deref())
            .execute(&mut *tx)
            .await?;
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.payload.worker.task_id),
                attempt_epoch: Some(params.payload.worker.attempt_epoch),
                execution_mode: params.execution_mode,
                kind: EventKind::ReceiptSigned,
                detail: serde_json::json!({
                    "receipt_id": params.payload.receipt_id,
                    "signer_kid": params.payload.signer_kid,
                    "signer_trust_tier": params.payload.signer_trust_tier.as_str(),
                    "signer_seq": params.payload.signer_seq,
                    "redacted": params.payload.redacted,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredRunReceipt {
            receipt_id: params.payload.receipt_id,
            tenant_id: params.tenant_id,
            task_id: params.payload.worker.task_id,
            attempt_epoch: params.payload.worker.attempt_epoch,
            workspace_id: ws_id,
            commit_id,
            worker_id: params.payload.worker.worker_id,
            schema_version: params.payload.schema_version,
            signer_kid: params.payload.signer_kid,
            signer_trust_tier: params.payload.signer_trust_tier,
            signer_seq: params.payload.signer_seq,
            pre_redaction_payload_sha256: params.payload.pre_redaction_payload_sha256,
            redacted: params.payload.redacted,
            envelope: params.envelope,
            payload_json,
            signed_at: params.payload.signed_at,
            created_at: params.now,
        })
    }

    pub(super) async fn get_run_receipt_impl(
        &self,
        tenant_id: &TenantId,
        receipt_id: ReceiptId,
    ) -> Result<Option<StoredRunReceipt>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                    worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                    pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
             FROM run_receipts
             WHERE tenant_id = $1 AND receipt_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(receipt_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        row.as_ref().map(row_to_receipt).transpose()
    }

    pub(super) async fn list_run_receipts_for_task_impl(
        &self,
        tenant_id: &TenantId,
        task_id: orbit_core::TaskId,
    ) -> Result<Vec<StoredRunReceipt>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                    worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                    pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
             FROM run_receipts
             WHERE tenant_id = $1 AND task_id = $2
             ORDER BY signed_at DESC",
        )
        .bind(tenant_id.as_str())
        .bind(task_id.to_string())
        .fetch_all(&mut *tx)
        .await?;
        rows.iter().map(row_to_receipt).collect()
    }

    pub(super) async fn list_run_receipts_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        task_id: Option<orbit_core::TaskId>,
        workspace_id: Option<WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<StoredRunReceipt>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let lim = i64::from(limit.clamp(1, 500));
        let rows = match (task_id, workspace_id) {
            (Some(tid), Some(wid)) => {
                sqlx::query(
                    "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                            worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                            pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
                     FROM run_receipts
                     WHERE tenant_id = $1 AND task_id = $2 AND workspace_id = $3
                     ORDER BY signed_at DESC LIMIT $4",
                )
                .bind(tenant_id.as_str())
                .bind(tid.to_string())
                .bind(wid.to_string())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
            (Some(tid), None) => {
                sqlx::query(
                    "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                            worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                            pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
                     FROM run_receipts
                     WHERE tenant_id = $1 AND task_id = $2
                     ORDER BY signed_at DESC LIMIT $3",
                )
                .bind(tenant_id.as_str())
                .bind(tid.to_string())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
            (None, Some(wid)) => {
                sqlx::query(
                    "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                            worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                            pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
                     FROM run_receipts
                     WHERE tenant_id = $1 AND workspace_id = $2
                     ORDER BY signed_at DESC LIMIT $3",
                )
                .bind(tenant_id.as_str())
                .bind(wid.to_string())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
            (None, None) => {
                sqlx::query(
                    "SELECT receipt_id, tenant_id, task_id, attempt_epoch, workspace_id, commit_id,
                            worker_id, schema_version, signer_kid, signer_trust_tier, signer_seq,
                            pre_redaction_payload_sha256, redacted, envelope_json, payload_json, signed_at, created_at
                     FROM run_receipts
                     WHERE tenant_id = $1
                     ORDER BY signed_at DESC LIMIT $2",
                )
                .bind(tenant_id.as_str())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
        };
        rows.iter().map(row_to_receipt).collect()
    }

    pub(super) async fn list_action_outcome_evidence_impl(
        &self,
        tenant_id: &TenantId,
        action_class: Option<&str>,
        limit: u32,
    ) -> Result<Vec<StoredActionOutcomeEvidence>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let lim = i64::from(limit.clamp(1, 1000));
        let rows = match action_class {
            Some(cls) => {
                sqlx::query(
                    "SELECT evidence_id, tenant_id, receipt_id, task_id, attempt_epoch,
                            action_class, reversibility_class, verification_status,
                            conflict_status, human_override, recorded_at
                     FROM action_outcome_evidence
                     WHERE tenant_id = $1 AND action_class = $2
                     ORDER BY recorded_at DESC LIMIT $3",
                )
                .bind(tenant_id.as_str())
                .bind(cls)
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT evidence_id, tenant_id, receipt_id, task_id, attempt_epoch,
                            action_class, reversibility_class, verification_status,
                            conflict_status, human_override, recorded_at
                     FROM action_outcome_evidence
                     WHERE tenant_id = $1
                     ORDER BY recorded_at DESC LIMIT $2",
                )
                .bind(tenant_id.as_str())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?
            }
        };
        rows.iter().map(row_to_evidence).collect()
    }
}
