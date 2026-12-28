//! Kernel-governed Cross-Model Context Builder (`CAP-012` Step 4.3).
//!
//! Assembles bounded, taint-propagating context bundles from upstream task outputs,
//! scoped blackboard keys, and content-addressed artifacts while stripping raw
//! multi-turn conversation histories and offloading oversized payloads.

use std::sync::Arc;

use orbit_core::{
    assemble_context_bundle, merge_taint_states, strip_raw_history, ArtifactCandidate,
    BlackboardCandidate, CheckpointKind, ContextBudgetConfig, ContextBundle, ContextBundleId,
    CoreError, EventKind, ExecutionMode, PayloadRef, TaintState, TaskId, UpstreamCandidate,
    WorkflowId,
};
use orbit_protocol::BuildContextRequest;
use orbit_state::{
    ArtifactStore, ReadStateParams, RecordEventParams, SaveContextBundleParams, StateCallerContext,
    StateError, StateStore,
};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::proxy::GatewayError;

/// Service assembling bounded cross-model context bundles backed by any [`ArtifactStore`].
pub struct ContextBuilderService<S: StateStore + ?Sized> {
    store: Arc<S>,
    artifacts: Arc<dyn ArtifactStore>,
}

impl<S: StateStore + ?Sized> ContextBuilderService<S> {
    #[must_use]
    pub fn new(store: Arc<S>, artifacts: Arc<dyn ArtifactStore>) -> Self {
        Self { store, artifacts }
    }

    /// Builds, persists, and taint-propagates a [`ContextBundle`] for `req.target_task_id`.
    pub async fn build_context(
        &self,
        req: BuildContextRequest,
        now: OffsetDateTime,
    ) -> Result<ContextBundle, GatewayError> {
        let budget_cfg: ContextBudgetConfig = req.budget_config.unwrap_or_default();
        let target_task = self
            .store
            .get_task(req.target_task_id)
            .await?
            .ok_or_else(|| {
                StateError::NotFound(format!("target task '{}' not found", req.target_task_id))
            })?;

        let mut upstream_candidates = Vec::with_capacity(req.upstream_task_ids.len());
        for (idx, uid) in req.upstream_task_ids.iter().copied().enumerate() {
            let utask =
                self.store.get_task(uid).await?.ok_or_else(|| {
                    StateError::NotFound(format!("upstream task '{uid}' not found"))
                })?;
            let output_json = self.extract_task_output(uid, &utask.output_json).await?;
            let (stripped, _) = strip_raw_history(&output_json);
            let serialized = serde_json::to_vec(&stripped).map_err(StateError::Serialization)?;
            let offloaded_artifact = if serialized.len() > budget_cfg.max_upstream_summary_bytes {
                match self.artifacts.put_bytes(&serialized).await? {
                    PayloadRef::Blob {
                        digest, byte_len, ..
                    } => Some((digest, byte_len)),
                    PayloadRef::Inline { .. } => None,
                }
            } else {
                None
            };
            upstream_candidates.push(UpstreamCandidate {
                node_key: format!("task_{idx}_{}", uid.as_uuid()),
                task_id: uid,
                source_model_id: None,
                output_json,
                taint: utask.taint_state,
                offloaded_artifact,
            });
        }

        let principals = vec![
            req.target_task_id.as_uuid().to_string(),
            req.workflow_id.as_uuid().to_string(),
            "*".to_string(),
        ];
        let mut bb_candidates = Vec::with_capacity(req.blackboard_keys.len());
        for bb_ref in &req.blackboard_keys {
            let entry = self
                .store
                .read_shared_state(ReadStateParams {
                    scope: bb_ref.scope,
                    scope_id: bb_ref.scope_id.clone(),
                    key: bb_ref.key.clone(),
                    tenant_id: None,
                    caller: StateCallerContext {
                        task_id: Some(req.target_task_id),
                        attempt_epoch: None,
                        principals: principals.clone(),
                    },
                    now,
                })
                .await?
                .ok_or_else(|| {
                    StateError::Core(CoreError::StateNotFound {
                        scope: format!("{:?}", bb_ref.scope),
                        key: bb_ref.key.clone(),
                    })
                })?;
            let (stripped, _) = strip_raw_history(&entry.value);
            let serialized = serde_json::to_vec(&stripped).map_err(StateError::Serialization)?;
            let offloaded_artifact =
                if entry.offloaded || serialized.len() > budget_cfg.max_upstream_summary_bytes {
                    match self.artifacts.put_bytes(&serialized).await? {
                        PayloadRef::Blob {
                            digest, byte_len, ..
                        } => Some((digest, byte_len)),
                        PayloadRef::Inline { .. } => None,
                    }
                } else {
                    None
                };
            bb_candidates.push(BlackboardCandidate {
                scope_kind: entry.scope,
                scope_id: entry.scope_id,
                key: entry.key,
                version: entry.version,
                value_json: entry.value,
                taint: entry.taint_state,
                offloaded_artifact,
            });
        }

        let artifact_candidates: Vec<ArtifactCandidate> = req
            .artifact_refs
            .into_iter()
            .map(|a| ArtifactCandidate {
                label: a.label,
                digest: a.digest,
                byte_len: a.byte_len,
                content_hint: a.content_hint,
                taint: TaintState::Clean,
            })
            .collect();

        let bundle_id = ContextBundleId::from_uuid(Uuid::new_v4());
        let bundle = assemble_context_bundle(
            bundle_id,
            req.workflow_id,
            req.target_task_id,
            req.target_model_id,
            upstream_candidates,
            bb_candidates,
            artifact_candidates,
            &budget_cfg,
            now,
        )?;

        let saved = self
            .store
            .save_context_bundle(SaveContextBundleParams {
                bundle: bundle.clone(),
            })
            .await?;

        // Anti-laundering: monotonically propagate merged taint onto the consuming task.
        let updated_taint = merge_taint_states(&target_task.taint_state, &saved.merged_taint);
        if updated_taint != target_task.taint_state {
            self.store
                .update_task_taint(req.target_task_id, &updated_taint, now)
                .await?;
            if updated_taint.is_tainted() && !target_task.taint_state.is_tainted() {
                self.store
                    .record_event(RecordEventParams {
                        workflow_id: req.workflow_id,
                        task_id: Some(req.target_task_id),
                        attempt_epoch: Some(target_task.record.attempt_epoch),
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::TaskTainted,
                        detail: json!({
                            "bundle_id": saved.bundle_id,
                            "taint": updated_taint,
                        }),
                        ts: now,
                    })
                    .await?;
            }
        }

        self.store
            .record_event(RecordEventParams {
                workflow_id: req.workflow_id,
                task_id: Some(req.target_task_id),
                attempt_epoch: Some(target_task.record.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::ContextBundleBuilt,
                detail: json!({
                    "bundle_id": saved.bundle_id,
                    "context_digest": saved.context_digest.as_str(),
                    "total_inline_bytes": saved.total_inline_bytes,
                    "omitted_raw_history_bytes": saved.omitted_raw_history_bytes,
                    "tainted": saved.merged_taint.is_tainted(),
                }),
                ts: now,
            })
            .await?;

        Ok(saved)
    }

    /// Lists context bundles for a workflow ordered by most recent.
    pub async fn list_bundles(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<ContextBundle>, StateError> {
        self.store
            .list_context_bundles_for_workflow(workflow_id)
            .await
    }

    async fn extract_task_output(
        &self,
        task_id: TaskId,
        output_json: &Option<serde_json::Value>,
    ) -> Result<serde_json::Value, StateError> {
        if let Some(val) = output_json {
            return Ok(val.clone());
        }
        let checkpoints = self.store.list_checkpoints(task_id).await?;
        for cp in checkpoints.into_iter().rev() {
            if cp.kind == CheckpointKind::Step {
                match cp.payload_ref {
                    PayloadRef::Inline { body, .. } => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                            return Ok(v);
                        }
                        return Ok(json!({ "text": body }));
                    }
                    PayloadRef::Blob {
                        digest,
                        media_type,
                        byte_len,
                    } => {
                        let pref = PayloadRef::Blob {
                            digest,
                            media_type,
                            byte_len,
                        };
                        let bytes = self.artifacts.get_bytes(&pref).await?;
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                            return Ok(v);
                        }
                        return Ok(json!({ "text": String::from_utf8_lossy(&bytes) }));
                    }
                }
            }
        }
        Err(StateError::Core(CoreError::ContextAssemblyFailed {
            reason: format!("upstream task '{task_id}' has no output or step checkpoint"),
        }))
    }
}
