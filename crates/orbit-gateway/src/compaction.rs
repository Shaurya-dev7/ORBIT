//! Live reversible context compaction backed by `ArtifactStore` (`orbit-gateway`).

use orbit_core::{
    plan_context_compaction_with_cache_state, AttemptEpoch, CompactionConfig, CompactionMessage,
    CompactionPlan, CompactionRole, CompactionStage, EventKind, ExecutionMode, PayloadRef, TaskId,
    WorkflowId,
};
use orbit_protocol::{CompactContextResponse, CompactedOffloadRefDto};
use orbit_state::{ArtifactStore, RecordEventParams, StateError, StateStore};
use serde_json::{json, Value};
use time::OffsetDateTime;

use crate::proxy::GatewayError;

fn extract_content_str(v: &Value) -> String {
    match v.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Estimates token overhead of OpenAI-format `tools` schema definitions.
#[must_use]
pub fn estimate_tools_schema_tokens(tools: Option<&Value>) -> u64 {
    match tools {
        Some(v) if !v.is_null() => {
            let serialized = serde_json::to_string(v).unwrap_or_default();
            orbit_core::estimate_tokens_approx(&serialized)
        }
        _ => 0,
    }
}

/// Canonicalizes OpenAI tool definitions deterministically for stable KV prompt caching.
#[must_use]
pub fn canonicalize_openai_tools(tools: &Value) -> Value {
    match tools.as_array() {
        Some(arr) => Value::Array(orbit_core::canonicalize_tool_definitions(arr)),
        None => tools.clone(),
    }
}

/// Converts OpenAI-format JSON messages into pure `orbit-core` [`CompactionMessage`]s.
#[must_use]
pub fn openai_messages_to_core(messages: &[Value]) -> Vec<CompactionMessage> {
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let role = match m.get("role").and_then(|v| v.as_str()).unwrap_or("user") {
                "system" => CompactionRole::System,
                "developer" => CompactionRole::Developer,
                "assistant" => CompactionRole::Assistant,
                "tool" => CompactionRole::Tool,
                _ => CompactionRole::User,
            };
            let content = extract_content_str(m);
            let tool_call_id = m
                .get("tool_call_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let tool_calls_val = m.get("tool_calls").and_then(|v| v.as_array());
            let has_tool_calls = tool_calls_val.is_some_and(|a| !a.is_empty());
            let pinned = m.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false)
                || m.get("rule_pin").and_then(|v| v.as_bool()).unwrap_or(false);
            // Metadata-only pinning: NEVER infer steering or pinning from message text substrings.
            let is_steering = m
                .get("is_steering")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let tool_calls_json = tool_calls_val
                .filter(|arr| !arr.is_empty())
                .map(|arr| serde_json::to_string(arr).unwrap_or_default());
            let tool_calls_tokens = tool_calls_json
                .as_deref()
                .map(orbit_core::estimate_tokens_approx)
                .unwrap_or(0);
            let est_tokens =
                orbit_core::estimate_tokens_approx(&content).saturating_add(tool_calls_tokens);
            CompactionMessage {
                index,
                role,
                content,
                tool_call_id,
                has_tool_calls,
                tool_calls_json,
                pinned,
                is_steering,
                estimated_tokens: Some(est_tokens),
            }
        })
        .collect()
}

/// Reconstructs OpenAI-format JSON messages from a [`CompactionPlan`], keeping untouched
/// messages (including `tool_calls`, `tool_call_id`, and `name`) byte-for-byte identical.
#[must_use]
pub fn apply_compaction_to_openai_messages(
    original: &[Value],
    plan: &CompactionPlan,
) -> Vec<Value> {
    if plan.stage == CompactionStage::None {
        return original.to_vec();
    }

    let s1_indices: std::collections::HashSet<usize> = plan
        .offload_spans
        .iter()
        .filter(|s| s.span_id.starts_with("span-s1-"))
        .flat_map(|s| s.message_indices.iter().copied())
        .collect();

    let s2_first_index: Option<usize> = plan
        .offload_spans
        .iter()
        .find(|s| s.span_id.starts_with("span-s2-"))
        .and_then(|s| s.message_indices.first().copied());

    plan.compacted_messages
        .iter()
        .map(|cm| {
            if s2_first_index == Some(cm.index) && cm.content.starts_with("[ORBIT compacted turns")
            {
                return json!({
                    "role": "assistant",
                    "content": cm.content,
                });
            }
            if let Some(orig) = original.get(cm.index) {
                if s1_indices.contains(&cm.index) {
                    let mut updated = orig.clone();
                    if let Some(obj) = updated.as_object_mut() {
                        obj.insert("content".to_string(), Value::String(cm.content.clone()));
                    }
                    return updated;
                }
                return orig.clone();
            }
            json!({
                "role": "assistant",
                "content": cm.content,
            })
        })
        .collect()
}

fn stage_label(stage: CompactionStage) -> &'static str {
    match stage {
        CompactionStage::None => "none",
        CompactionStage::Stage1ObservationMasking => "stage1_observation_masking",
        CompactionStage::Stage2StructuredRollup => "stage2_structured_rollup",
    }
}

/// Runs staged compaction, persists every offload span into `ArtifactStore` for full
/// reversibility, and emits `EventKind::ContextCompacted` when compaction fires.
#[allow(clippy::too_many_arguments)]
pub async fn compact_messages_with_artifacts<S: StateStore + ?Sized>(
    store: &S,
    artifacts: &dyn ArtifactStore,
    workflow_id: WorkflowId,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    execution_mode: ExecutionMode,
    messages: &[Value],
    cfg: &CompactionConfig,
    now: OffsetDateTime,
) -> Result<(CompactContextResponse, Vec<Value>), GatewayError> {
    compact_messages_with_artifacts_and_cache(
        store,
        artifacts,
        workflow_id,
        task_id,
        attempt_epoch,
        execution_mode,
        messages,
        cfg,
        None,
        now,
    )
    .await
}

/// Cache-aware version of [`compact_messages_with_artifacts`].
#[allow(clippy::too_many_arguments)]
pub async fn compact_messages_with_artifacts_and_cache<S: StateStore + ?Sized>(
    store: &S,
    artifacts: &dyn ArtifactStore,
    workflow_id: WorkflowId,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    execution_mode: ExecutionMode,
    messages: &[Value],
    cfg: &CompactionConfig,
    observed_cache_hit_ratio: Option<f64>,
    now: OffsetDateTime,
) -> Result<(CompactContextResponse, Vec<Value>), GatewayError> {
    let core_msgs = openai_messages_to_core(messages);
    let plan = plan_context_compaction_with_cache_state(&core_msgs, cfg, observed_cache_hit_ratio);

    if plan.stage == CompactionStage::None {
        return Ok((
            CompactContextResponse {
                stage: stage_label(plan.stage).to_string(),
                original_estimated_tokens: plan.original_estimated_tokens,
                compacted_estimated_tokens: plan.compacted_estimated_tokens,
                tokens_saved: 0,
                offloaded_bytes: 0,
                prefix_preserved_count: plan.prefix_preserved_count,
                recent_preserved_count: plan.recent_preserved_count,
                offloads: Vec::new(),
                messages: messages.to_vec(),
            },
            messages.to_vec(),
        ));
    }

    let mut offloads = Vec::with_capacity(plan.offload_spans.len());
    for span in &plan.offload_spans {
        let pref = artifacts
            .put_bytes(span.raw_payload_utf8.as_bytes())
            .await?;
        let stored_digest = match pref {
            PayloadRef::Blob { digest, .. } => digest,
            PayloadRef::Inline { .. } => {
                return Err(GatewayError::State(StateError::InvalidState(
                    "artifact store returned inline ref for compacted span".to_string(),
                )));
            }
        };
        if stored_digest != span.content_digest {
            return Err(GatewayError::State(StateError::InvalidState(format!(
                "compacted span '{}' digest mismatch: expected {}, stored {}",
                span.span_id, span.content_digest, stored_digest
            ))));
        }
        offloads.push(CompactedOffloadRefDto {
            span_id: span.span_id.clone(),
            digest: span.content_digest.as_str().to_string(),
            artifact_uri: format!("orbit://artifact/{}", span.content_digest.as_str()),
            byte_len: span.byte_len,
            message_indices: span.message_indices.clone(),
        });
    }

    let compacted_openai = apply_compaction_to_openai_messages(messages, &plan);
    let stage_str = stage_label(plan.stage).to_string();

    let _ = store
        .record_event(RecordEventParams {
            ts: now,
            workflow_id,
            task_id: Some(task_id),
            attempt_epoch: Some(attempt_epoch),
            execution_mode,
            kind: EventKind::ContextCompacted,
            detail: json!({
                "stage": stage_str,
                "original_estimated_tokens": plan.original_estimated_tokens,
                "compacted_estimated_tokens": plan.compacted_estimated_tokens,
                "tokens_saved": plan.tokens_saved,
                "offloaded_bytes": plan.offloaded_bytes,
                "offload_count": offloads.len(),
                "prefix_preserved_count": plan.prefix_preserved_count,
                "recent_preserved_count": plan.recent_preserved_count,
            }),
        })
        .await;

    Ok((
        CompactContextResponse {
            stage: stage_str,
            original_estimated_tokens: plan.original_estimated_tokens,
            compacted_estimated_tokens: plan.compacted_estimated_tokens,
            tokens_saved: plan.tokens_saved,
            offloaded_bytes: plan.offloaded_bytes,
            prefix_preserved_count: plan.prefix_preserved_count,
            recent_preserved_count: plan.recent_preserved_count,
            offloads,
            messages: compacted_openai.clone(),
        },
        compacted_openai,
    ))
}
