//! PostgreSQL implementations for F2.1 compiled, content-addressed Worker Cards
//! and trust states with strict fail-closed RLS (`begin_tenant_tx` — zero bare pool queries).

use std::collections::BTreeMap;

use orbit_core::{
    ActionRiskClass, CompiledWorkerPolicy, ContentDigest, CoreError, EventKind, ExecutionMode,
    TenantId, TrustTier, WorkerCardId, WorkerCardManifest, WorkerCardStatus, WorkflowId,
};
use sqlx::postgres::PgRow;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{format_ts, insert_event_tx, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{RecordEventParams, RegisterWorkerCardParams, StoredWorkerCard};

fn row_to_worker_card(
    row: &PgRow,
    trust_states: BTreeMap<ActionRiskClass, TrustTier>,
) -> Result<StoredWorkerCard, StateError> {
    let manifest_json: String = row.try_get("manifest_json")?;
    let compiled_json: String = row.try_get("compiled_policy_json")?;
    let manifest: WorkerCardManifest = serde_json::from_str(&manifest_json)?;
    let compiled_policy: CompiledWorkerPolicy = serde_json::from_str(&compiled_json)?;
    let revoked_raw: Option<String> = row.try_get("revoked_at")?;
    Ok(StoredWorkerCard {
        card_id: WorkerCardId::from_uuid(parse_uuid_str(&row.try_get::<String, _>("card_id")?)?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        slug: row.try_get("slug")?,
        version_seq: row.try_get::<i64, _>("version_seq")?.max(0) as u64,
        card_digest: ContentDigest::new(row.try_get::<String, _>("card_digest")?)?,
        schema_version: row.try_get("schema_version")?,
        harness_kind: row.try_get("harness_kind")?,
        model_pin: row.try_get("model_pin")?,
        schedule_eligible: row.try_get::<bool, _>("schedule_eligible")?,
        status: WorkerCardStatus::parse(&row.try_get::<String, _>("status")?)?,
        manifest,
        compiled_policy,
        trust_states,
        created_by: row.try_get("created_by")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        revoked_at: revoked_raw.as_deref().map(parse_ts).transpose()?,
        revocation_reason: row.try_get("revocation_reason")?,
    })
}

async fn load_trust_states_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &TenantId,
    card_digest: &ContentDigest,
) -> Result<BTreeMap<ActionRiskClass, TrustTier>, StateError> {
    let rows = sqlx::query(
        r#"SELECT action_risk_class, trust_tier
           FROM worker_card_trust_states
           WHERE tenant_id = $1 AND card_digest = $2"#,
    )
    .bind(tenant_id.as_str())
    .bind(card_digest.as_str())
    .fetch_all(&mut **tx)
    .await?;

    let mut map = BTreeMap::new();
    for r in rows {
        let risk = ActionRiskClass::parse(&r.try_get::<String, _>("action_risk_class")?)?;
        let tier = TrustTier::parse(&r.try_get::<String, _>("trust_tier")?)?;
        map.insert(risk, tier);
    }
    Ok(map)
}

impl PostgresStore {
    pub(super) async fn register_worker_card_atomic_impl(
        &self,
        params: RegisterWorkerCardParams,
    ) -> Result<(StoredWorkerCard, bool), StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let now_str = format_ts(params.now)?;

        let existing =
            sqlx::query(r#"SELECT * FROM worker_cards WHERE tenant_id = $1 AND card_digest = $2"#)
                .bind(params.tenant_id.as_str())
                .bind(params.compiled_policy.card_digest.as_str())
                .fetch_optional(&mut *tx)
                .await?;

        if let Some(row) = existing {
            let status = WorkerCardStatus::parse(&row.try_get::<String, _>("status")?)?;
            if status == WorkerCardStatus::Revoked {
                return Err(StateError::Core(CoreError::WorkerCardRevoked {
                    card_id: row.try_get::<String, _>("card_id")?,
                    reason: row
                        .try_get::<Option<String>, _>("revocation_reason")?
                        .unwrap_or_else(|| "card digest is revoked".to_string()),
                }));
            }
            let trust = load_trust_states_tx(
                &mut tx,
                &params.tenant_id,
                &params.compiled_policy.card_digest,
            )
            .await?;
            let card = row_to_worker_card(&row, trust)?;
            tx.commit().await?;
            return Ok((card, false));
        }

        let next_ver: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(MAX(version_seq), 0) + 1
               FROM worker_cards
               WHERE tenant_id = $1 AND slug = $2"#,
        )
        .bind(params.tenant_id.as_str())
        .bind(&params.manifest.slug)
        .fetch_one(&mut *tx)
        .await?;

        let manifest_json = serde_json::to_string(&params.manifest)?;
        let compiled_json = serde_json::to_string(&params.compiled_policy)?;

        sqlx::query(
            r#"INSERT INTO worker_cards (
                   card_id, tenant_id, slug, version_seq, card_digest, schema_version,
                   harness_kind, model_pin, schedule_eligible, status, manifest_json,
                   compiled_policy_json, created_by, created_at
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'active', $10, $11, $12, $13)"#,
        )
        .bind(params.card_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(&params.manifest.slug)
        .bind(next_ver)
        .bind(params.compiled_policy.card_digest.as_str())
        .bind(&params.manifest.schema_version)
        .bind(&params.manifest.harness_kind)
        .bind(params.manifest.model_pin.trim())
        .bind(params.manifest.schedule_eligible)
        .bind(&manifest_json)
        .bind(&compiled_json)
        .bind(&params.created_by)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let mut trust_states = BTreeMap::new();
        for risk in ActionRiskClass::ALL {
            sqlx::query(
                r#"INSERT INTO worker_card_trust_states (
                       tenant_id, card_digest, action_risk_class, trust_tier, updated_by, updated_at
                   ) VALUES ($1, $2, $3, 'manual', $4, $5)"#,
            )
            .bind(params.tenant_id.as_str())
            .bind(params.compiled_policy.card_digest.as_str())
            .bind(risk.as_str())
            .bind(&params.created_by)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
            trust_states.insert(risk, TrustTier::Manual);
        }

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkerCardRegistered,
                detail: serde_json::json!({
                    "card_id": params.card_id,
                    "slug": params.manifest.slug,
                    "version_seq": next_ver,
                    "card_digest": params.compiled_policy.card_digest,
                    "model_pin": params.manifest.model_pin.trim(),
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok((
            StoredWorkerCard {
                card_id: params.card_id,
                tenant_id: params.tenant_id,
                slug: params.manifest.slug.clone(),
                version_seq: next_ver as u64,
                card_digest: params.compiled_policy.card_digest.clone(),
                schema_version: params.manifest.schema_version.clone(),
                harness_kind: params.manifest.harness_kind.clone(),
                model_pin: params.manifest.model_pin.trim().to_string(),
                schedule_eligible: params.manifest.schedule_eligible,
                status: WorkerCardStatus::Active,
                manifest: params.manifest,
                compiled_policy: params.compiled_policy,
                trust_states,
                created_by: params.created_by,
                created_at: params.now,
                revoked_at: None,
                revocation_reason: None,
            },
            true,
        ))
    }

    pub(super) async fn get_worker_card_by_id_impl(
        &self,
        tenant_id: &TenantId,
        card_id: WorkerCardId,
    ) -> Result<Option<StoredWorkerCard>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row =
            sqlx::query(r#"SELECT * FROM worker_cards WHERE tenant_id = $1 AND card_id = $2"#)
                .bind(tenant_id.as_str())
                .bind(card_id.to_string())
                .fetch_optional(&mut *tx)
                .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let digest = ContentDigest::new(row.try_get::<String, _>("card_digest")?)?;
        let trust = load_trust_states_tx(&mut tx, tenant_id, &digest).await?;
        let card = row_to_worker_card(&row, trust)?;
        tx.commit().await?;
        Ok(Some(card))
    }

    pub(super) async fn get_worker_card_by_digest_impl(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
    ) -> Result<Option<StoredWorkerCard>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row =
            sqlx::query(r#"SELECT * FROM worker_cards WHERE tenant_id = $1 AND card_digest = $2"#)
                .bind(tenant_id.as_str())
                .bind(card_digest.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let trust = load_trust_states_tx(&mut tx, tenant_id, card_digest).await?;
        let card = row_to_worker_card(&row, trust)?;
        tx.commit().await?;
        Ok(Some(card))
    }

    pub(super) async fn get_latest_worker_card_by_slug_impl(
        &self,
        tenant_id: &TenantId,
        slug: &str,
    ) -> Result<Option<StoredWorkerCard>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            r#"SELECT * FROM worker_cards
               WHERE tenant_id = $1 AND slug = $2
               ORDER BY version_seq DESC
               LIMIT 1"#,
        )
        .bind(tenant_id.as_str())
        .bind(slug)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let digest = ContentDigest::new(row.try_get::<String, _>("card_digest")?)?;
        let trust = load_trust_states_tx(&mut tx, tenant_id, &digest).await?;
        let card = row_to_worker_card(&row, trust)?;
        tx.commit().await?;
        Ok(Some(card))
    }

    pub(super) async fn list_worker_cards_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        slug: Option<&str>,
        status: Option<WorkerCardStatus>,
        limit: u32,
    ) -> Result<Vec<StoredWorkerCard>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let capped = limit.clamp(1, 500) as i64;
        let rows = sqlx::query(
            r#"SELECT * FROM worker_cards
               WHERE tenant_id = $1
                 AND ($2::text IS NULL OR slug = $2)
                 AND ($3::text IS NULL OR status = $3)
               ORDER BY created_at DESC, version_seq DESC
               LIMIT $4"#,
        )
        .bind(tenant_id.as_str())
        .bind(slug)
        .bind(status.map(|s| s.as_str()))
        .bind(capped)
        .fetch_all(&mut *tx)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let digest = ContentDigest::new(row.try_get::<String, _>("card_digest")?)?;
            let trust = load_trust_states_tx(&mut tx, tenant_id, &digest).await?;
            out.push(row_to_worker_card(&row, trust)?);
        }
        tx.commit().await?;
        Ok(out)
    }

    pub(super) async fn list_worker_card_trust_states_impl(
        &self,
        tenant_id: &TenantId,
        card_digest: &ContentDigest,
    ) -> Result<BTreeMap<ActionRiskClass, TrustTier>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let map = load_trust_states_tx(&mut tx, tenant_id, card_digest).await?;
        tx.commit().await?;
        Ok(map)
    }

    pub(super) async fn revoke_worker_card_atomic_impl(
        &self,
        tenant_id: &TenantId,
        card_id: WorkerCardId,
        reason: &str,
        now: OffsetDateTime,
    ) -> Result<StoredWorkerCard, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let now_str = format_ts(now)?;

        let row =
            sqlx::query(r#"SELECT * FROM worker_cards WHERE tenant_id = $1 AND card_id = $2"#)
                .bind(tenant_id.as_str())
                .bind(card_id.to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    StateError::Core(CoreError::WorkerCardNotFound {
                        card_id: card_id.to_string(),
                    })
                })?;

        let digest = ContentDigest::new(row.try_get::<String, _>("card_digest")?)?;

        sqlx::query(
            r#"UPDATE worker_cards
               SET status = 'revoked', revoked_at = $1, revocation_reason = $2
               WHERE tenant_id = $3 AND card_id = $4"#,
        )
        .bind(&now_str)
        .bind(reason)
        .bind(tenant_id.as_str())
        .bind(card_id.to_string())
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"UPDATE worker_card_trust_states
               SET trust_tier = 'quarantined', updated_by = 'revoke', updated_at = $1
               WHERE tenant_id = $2 AND card_digest = $3"#,
        )
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .bind(digest.as_str())
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkerCardRevoked,
                detail: serde_json::json!({
                    "card_id": card_id,
                    "card_digest": digest,
                    "reason": reason,
                }),
            },
        )
        .await?;

        let updated =
            sqlx::query(r#"SELECT * FROM worker_cards WHERE tenant_id = $1 AND card_id = $2"#)
                .bind(tenant_id.as_str())
                .bind(card_id.to_string())
                .fetch_one(&mut *tx)
                .await?;
        let trust = load_trust_states_tx(&mut tx, tenant_id, &digest).await?;
        let card = row_to_worker_card(&updated, trust)?;
        tx.commit().await?;
        Ok(card)
    }
}
