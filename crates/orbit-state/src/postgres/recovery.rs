//! PostgreSQL implementations for F1.3 scoped CoW recovery, commit file lineage,
//! and Saga compensators with fail-closed RLS (`begin_tenant_tx`).

use orbit_core::{
    ContentDigest, EffectReversibilityClass, EventKind, ExecutionMode, FileRevertAction,
    RecoveryId, RecoveryScope, RegisteredCompensatorContract, TaskId, TenantId,
    WorkspaceCommitFileDelta, WorkspaceId,
};
use sqlx::postgres::PgRow;
use sqlx::Row;
use time::OffsetDateTime;

use super::{format_ts, insert_event_tx, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{ApplyWorkspaceRevertParams, RecordEventParams, StoredRecoveryExecution};

fn row_to_delta(row: &PgRow) -> Result<WorkspaceCommitFileDelta, StateError> {
    let pre_sha: Option<String> = row.try_get("pre_sha256")?;
    let post_sha: Option<String> = row.try_get("post_sha256")?;
    Ok(WorkspaceCommitFileDelta {
        commit_id: row.try_get("commit_id")?,
        task_id: TaskId::from_uuid(parse_uuid_str(row.try_get("task_id")?)?),
        rel_path: row.try_get("rel_path")?,
        pre_version: row.try_get::<i64, _>("pre_version")?.max(0) as u64,
        pre_sha256: pre_sha.map(ContentDigest::new).transpose()?,
        pre_artifact_ref: row.try_get("pre_artifact_ref")?,
        post_version: row.try_get::<i64, _>("post_version")?.max(0) as u64,
        post_sha256: post_sha.map(ContentDigest::new).transpose()?,
        op_kind: row.try_get("op_kind")?,
    })
}

fn row_to_compensator(row: &PgRow) -> Result<RegisteredCompensatorContract, StateError> {
    let arg_json: String = row.try_get("arg_mapping_json")?;
    Ok(RegisteredCompensatorContract {
        tool_id: row.try_get("tool_id")?,
        compensator_tool_id: row.try_get("compensator_tool_id")?,
        arg_mapping_json: serde_json::from_str(&arg_json)?,
        reversibility_class: EffectReversibilityClass::parse(
            &row.try_get::<String, _>("reversibility_class")?,
        )?,
    })
}

fn row_to_recovery(row: &PgRow) -> Result<StoredRecoveryExecution, StateError> {
    let reverted_json: String = row.try_get("reverted_files_json")?;
    let skipped_json: String = row.try_get("skipped_conflicts_json")?;
    let sagas_json: String = row.try_get("compensated_sagas_json")?;
    let irrev_json: String = row.try_get("untouched_irreversible_json")?;
    Ok(StoredRecoveryExecution {
        recovery_id: RecoveryId::from_uuid(parse_uuid_str(row.try_get("recovery_id")?)?),
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        workspace_id: WorkspaceId::from_uuid(parse_uuid_str(row.try_get("workspace_id")?)?),
        target_task_id: TaskId::from_uuid(parse_uuid_str(row.try_get("target_task_id")?)?),
        recovery_scope: RecoveryScope::parse(&row.try_get::<String, _>("recovery_scope")?)?,
        status: row.try_get("status")?,
        reverted_files: serde_json::from_str(&reverted_json)?,
        skipped_conflicts: serde_json::from_str(&skipped_json)?,
        compensated_sagas: serde_json::from_str(&sagas_json)?,
        untouched_irreversible: serde_json::from_str(&irrev_json)?,
        actor: row.try_get("actor")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

impl PostgresStore {
    pub(super) async fn record_workspace_commit_files_impl(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        deltas: &[WorkspaceCommitFileDelta],
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let now_str = format_ts(now)?;
        for d in deltas {
            sqlx::query(
                "INSERT INTO workspace_commit_files (
                    commit_id, tenant_id, workspace_id, task_id, rel_path, op_kind,
                    pre_version, pre_sha256, pre_artifact_ref,
                    post_version, post_sha256, post_artifact_ref, created_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                 ON CONFLICT(commit_id, rel_path) DO NOTHING",
            )
            .bind(&d.commit_id)
            .bind(tenant_id.as_str())
            .bind(workspace_id.to_string())
            .bind(d.task_id.to_string())
            .bind(&d.rel_path)
            .bind(&d.op_kind)
            .bind(d.pre_version as i64)
            .bind(d.pre_sha256.as_ref().map(|c| c.as_str()))
            .bind(&d.pre_artifact_ref)
            .bind(d.post_version as i64)
            .bind(d.post_sha256.as_ref().map(|c| c.as_str()))
            .bind(d.post_sha256.as_ref().map(|c| c.as_str()))
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn list_workspace_commit_files_for_task_impl(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        task_id: TaskId,
    ) -> Result<Vec<WorkspaceCommitFileDelta>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT commit_id, task_id, rel_path, op_kind, pre_version, pre_sha256,
                    pre_artifact_ref, post_version, post_sha256
             FROM workspace_commit_files
             WHERE tenant_id = $1 AND workspace_id = $2 AND task_id = $3
             ORDER BY created_at ASC, post_version ASC",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.to_string())
        .bind(task_id.to_string())
        .fetch_all(&mut *tx)
        .await?;
        rows.iter().map(row_to_delta).collect()
    }

    pub(super) async fn list_subsequent_workspace_commit_files_impl(
        &self,
        tenant_id: &TenantId,
        workspace_id: WorkspaceId,
        exclude_task_id: TaskId,
    ) -> Result<Vec<WorkspaceCommitFileDelta>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT commit_id, task_id, rel_path, op_kind, pre_version, pre_sha256,
                    pre_artifact_ref, post_version, post_sha256
             FROM workspace_commit_files
             WHERE tenant_id = $1 AND workspace_id = $2 AND task_id != $3
             ORDER BY created_at ASC, post_version ASC",
        )
        .bind(tenant_id.as_str())
        .bind(workspace_id.to_string())
        .bind(exclude_task_id.to_string())
        .fetch_all(&mut *tx)
        .await?;
        rows.iter().map(row_to_delta).collect()
    }

    pub(super) async fn apply_workspace_revert_atomic_impl(
        &self,
        params: ApplyWorkspaceRevertParams,
    ) -> Result<StoredRecoveryExecution, StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;
        let now_str = format_ts(params.now)?;

        for action in &params.file_actions {
            match action {
                FileRevertAction::RestoreContent {
                    rel_path,
                    from_version,
                    restore_to_sha256,
                    ..
                } => {
                    let row = sqlx::query(
                        "SELECT file_version FROM workspace_files WHERE workspace_id = $1 AND rel_path = $2 FOR UPDATE",
                    )
                    .bind(params.workspace_id.to_string())
                    .bind(rel_path)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let cur = row
                        .map(|r| r.try_get::<i64, _>("file_version").unwrap_or(0).max(0) as u64)
                        .unwrap_or(0);
                    if cur != *from_version {
                        return Err(orbit_core::CoreError::RecoveryDependencyConflict {
                            reason: format!(
                                "file '{rel_path}' changed concurrently (expected v{from_version}, current v{cur})"
                            ),
                        }
                        .into());
                    }
                    let new_ver = cur.saturating_add(1);
                    sqlx::query(
                        "INSERT INTO workspace_files
                            (workspace_id, tenant_id, rel_path, file_version, content_sha256, byte_len, updated_by_task_id, updated_by_epoch, updated_at)
                         VALUES ($1, $2, $3, $4, $5, 0, $6, NULL, $7)
                         ON CONFLICT(workspace_id, rel_path) DO UPDATE SET
                            file_version = excluded.file_version,
                            content_sha256 = excluded.content_sha256,
                            updated_by_task_id = excluded.updated_by_task_id,
                            updated_at = excluded.updated_at",
                    )
                    .bind(params.workspace_id.to_string())
                    .bind(params.tenant_id.as_str())
                    .bind(rel_path)
                    .bind(new_ver as i64)
                    .bind(restore_to_sha256.as_str())
                    .bind(params.target_task_id.to_string())
                    .bind(&now_str)
                    .execute(&mut *tx)
                    .await?;
                }
                FileRevertAction::DeleteCreatedFile {
                    rel_path,
                    from_version,
                    ..
                } => {
                    let row = sqlx::query(
                        "SELECT file_version FROM workspace_files WHERE workspace_id = $1 AND rel_path = $2 FOR UPDATE",
                    )
                    .bind(params.workspace_id.to_string())
                    .bind(rel_path)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let cur = row
                        .map(|r| r.try_get::<i64, _>("file_version").unwrap_or(0).max(0) as u64)
                        .unwrap_or(0);
                    if cur != *from_version {
                        return Err(orbit_core::CoreError::RecoveryDependencyConflict {
                            reason: format!(
                                "file '{rel_path}' changed concurrently (expected v{from_version}, current v{cur})"
                            ),
                        }
                        .into());
                    }
                    sqlx::query(
                        "DELETE FROM workspace_files WHERE workspace_id = $1 AND rel_path = $2",
                    )
                    .bind(params.workspace_id.to_string())
                    .bind(rel_path)
                    .execute(&mut *tx)
                    .await?;
                }
                FileRevertAction::DependencyConflict { .. } => {}
            }
        }

        let reverted_json = serde_json::to_string(&params.file_actions)?;
        let skipped_json = serde_json::to_string(&params.skipped_conflicts)?;
        let sagas_json = serde_json::to_string(&params.compensated_sagas)?;
        let irrev_json = serde_json::to_string(&params.untouched_irreversible)?;
        let status_str = params.status.as_str().to_string();

        sqlx::query(
            "INSERT INTO recovery_executions (
                recovery_id, tenant_id, workspace_id, target_task_id, recovery_scope,
                status, reverted_files_json, skipped_conflicts_json,
                compensated_sagas_json, untouched_irreversible_json, actor, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(params.recovery_id.to_string())
        .bind(params.tenant_id.as_str())
        .bind(params.workspace_id.to_string())
        .bind(params.target_task_id.to_string())
        .bind(params.recovery_scope.as_str())
        .bind(&status_str)
        .bind(&reverted_json)
        .bind(&skipped_json)
        .bind(&sagas_json)
        .bind(&irrev_json)
        .bind(&params.actor)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        insert_event_tx(
            &mut tx,
            RecordEventParams {
                ts: params.now,
                workflow_id: params.workflow_id,
                task_id: Some(params.target_task_id),
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkspaceRevertApplied,
                detail: serde_json::json!({
                    "recovery_id": params.recovery_id,
                    "workspace_id": params.workspace_id,
                    "status": status_str,
                    "reverted_count": params.file_actions.len(),
                    "skipped_conflicts": params.skipped_conflicts.len(),
                    "compensated_sagas": params.compensated_sagas.len(),
                    "untouched_irreversible": params.untouched_irreversible.len(),
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(StoredRecoveryExecution {
            recovery_id: params.recovery_id,
            tenant_id: params.tenant_id,
            workspace_id: params.workspace_id,
            target_task_id: params.target_task_id,
            recovery_scope: params.recovery_scope,
            status: status_str,
            reverted_files: params.file_actions,
            skipped_conflicts: params.skipped_conflicts,
            compensated_sagas: params.compensated_sagas,
            untouched_irreversible: params.untouched_irreversible,
            actor: params.actor,
            created_at: params.now,
        })
    }

    pub(super) async fn upsert_saga_compensator_impl(
        &self,
        tenant_id: &TenantId,
        contract: &RegisteredCompensatorContract,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let now_str = format_ts(now)?;
        let arg_json = serde_json::to_string(&contract.arg_mapping_json)?;
        sqlx::query(
            "INSERT INTO saga_compensators
                (tenant_id, tool_id, compensator_tool_id, arg_mapping_json, reversibility_class, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $6)
             ON CONFLICT(tenant_id, tool_id) DO UPDATE SET
                compensator_tool_id = excluded.compensator_tool_id,
                arg_mapping_json = excluded.arg_mapping_json,
                reversibility_class = excluded.reversibility_class,
                updated_at = excluded.updated_at",
        )
        .bind(tenant_id.as_str())
        .bind(&contract.tool_id)
        .bind(&contract.compensator_tool_id)
        .bind(&arg_json)
        .bind(contract.reversibility_class.as_str())
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn get_saga_compensator_impl(
        &self,
        tenant_id: &TenantId,
        tool_id: &str,
    ) -> Result<Option<RegisteredCompensatorContract>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            "SELECT tool_id, compensator_tool_id, arg_mapping_json, reversibility_class
             FROM saga_compensators WHERE tenant_id = $1 AND tool_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(tool_id)
        .fetch_optional(&mut *tx)
        .await?;
        row.as_ref().map(row_to_compensator).transpose()
    }

    pub(super) async fn list_saga_compensators_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<RegisteredCompensatorContract>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT tool_id, compensator_tool_id, arg_mapping_json, reversibility_class
             FROM saga_compensators WHERE tenant_id = $1 ORDER BY tool_id ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        rows.iter().map(row_to_compensator).collect()
    }

    pub(super) async fn list_recovery_executions_impl(
        &self,
        tenant_id: &TenantId,
        workspace_id: Option<WorkspaceId>,
        limit: u32,
    ) -> Result<Vec<StoredRecoveryExecution>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let lim = i64::from(limit.clamp(1, 500));
        let rows =
            match workspace_id {
                Some(wid) => sqlx::query(
                    "SELECT recovery_id, tenant_id, workspace_id, target_task_id, recovery_scope,
                            status, reverted_files_json, skipped_conflicts_json,
                            compensated_sagas_json, untouched_irreversible_json, actor, created_at
                     FROM recovery_executions
                     WHERE tenant_id = $1 AND workspace_id = $2
                     ORDER BY created_at DESC LIMIT $3",
                )
                .bind(tenant_id.as_str())
                .bind(wid.to_string())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?,
                None => sqlx::query(
                    "SELECT recovery_id, tenant_id, workspace_id, target_task_id, recovery_scope,
                            status, reverted_files_json, skipped_conflicts_json,
                            compensated_sagas_json, untouched_irreversible_json, actor, created_at
                     FROM recovery_executions
                     WHERE tenant_id = $1
                     ORDER BY created_at DESC LIMIT $2",
                )
                .bind(tenant_id.as_str())
                .bind(lim)
                .fetch_all(&mut *tx)
                .await?,
            };
        rows.iter().map(row_to_recovery).collect()
    }
}
