//! Cross-model minimal scoped context builder rules (`CAP-012` Step 4.3).
//!
//! Pure, zero-I/O assembly of bounded context bundles that strip raw multi-turn
//! transcripts, cap inline bytes, convert oversized payloads to `orbit://artifact/<sha256>`
//! handles, propagate `TaintState` monotonically, and compute deterministic `context_digest`s.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::checkpoint::PayloadRef;
use crate::error::CoreError;
use crate::ids::{ContentDigest, ContextBundleId, TaskId, WorkflowId};
use crate::state_coord::StateScope;
use crate::tool::{TaintState, ToolTrustLevel};

/// Keys stripped from upstream task outputs to prevent raw conversation transcript forwarding.
const RAW_HISTORY_KEYS: &[&str] = &[
    "messages",
    "raw_history",
    "conversation_history",
    "transcript",
    "chat_history",
];

/// Configurable byte and entry limits for cross-model context assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudgetConfig {
    #[serde(default = "default_max_inline_bytes")]
    pub max_inline_bytes: usize,
    #[serde(default = "default_max_upstream_summary_bytes")]
    pub max_upstream_summary_bytes: usize,
    #[serde(default = "default_max_blackboard_entries")]
    pub max_blackboard_entries: usize,
    #[serde(default = "default_true")]
    pub include_artifact_refs: bool,
}

const fn default_max_inline_bytes() -> usize {
    8192
}

const fn default_max_upstream_summary_bytes() -> usize {
    2048
}

const fn default_max_blackboard_entries() -> usize {
    16
}

const fn default_true() -> bool {
    true
}

impl Default for ContextBudgetConfig {
    fn default() -> Self {
        Self {
            max_inline_bytes: default_max_inline_bytes(),
            max_upstream_summary_bytes: default_max_upstream_summary_bytes(),
            max_blackboard_entries: default_max_blackboard_entries(),
            include_artifact_refs: true,
        }
    }
}

/// A single bounded item included in a cross-model [`ContextBundle`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextSourceItem {
    UpstreamSummary {
        node_key: String,
        task_id: TaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_model_id: Option<String>,
        summary_json: serde_json::Value,
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_ref: Option<PayloadRef>,
    },
    BlackboardSnippet {
        scope_kind: StateScope,
        scope_id: String,
        key: String,
        version: u64,
        value_preview: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_ref: Option<PayloadRef>,
    },
    ArtifactHandle {
        label: String,
        uri: String,
        digest: ContentDigest,
        byte_len: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_hint: Option<String>,
    },
}

/// Deterministic, taint-tracked context bundle delivered to a downstream model/task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBundle {
    pub bundle_id: ContextBundleId,
    pub workflow_id: WorkflowId,
    pub target_task_id: TaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_model_id: Option<String>,
    pub items: Vec<ContextSourceItem>,
    pub merged_taint: TaintState,
    pub total_inline_bytes: usize,
    pub omitted_raw_history_bytes: usize,
    pub context_digest: ContentDigest,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Candidate upstream task output passed into [`assemble_context_bundle`].
#[derive(Debug, Clone)]
pub struct UpstreamCandidate {
    pub node_key: String,
    pub task_id: TaskId,
    pub source_model_id: Option<String>,
    pub output_json: serde_json::Value,
    pub taint: TaintState,
    /// Optional pre-offloaded artifact `(digest, byte_len)` for oversized outputs.
    pub offloaded_artifact: Option<(ContentDigest, u64)>,
}

/// Candidate blackboard entry passed into [`assemble_context_bundle`].
#[derive(Debug, Clone)]
pub struct BlackboardCandidate {
    pub scope_kind: StateScope,
    pub scope_id: String,
    pub key: String,
    pub version: u64,
    pub value_json: serde_json::Value,
    pub taint: TaintState,
    pub offloaded_artifact: Option<(ContentDigest, u64)>,
}

/// Explicit artifact reference passed into [`assemble_context_bundle`].
#[derive(Debug, Clone)]
pub struct ArtifactCandidate {
    pub label: String,
    pub digest: ContentDigest,
    pub byte_len: u64,
    pub content_hint: Option<String>,
    pub taint: TaintState,
}

/// Monotonically merges two [`TaintState`] values without ever clearing taint.
#[must_use]
pub fn merge_taint_states(base: &TaintState, incoming: &TaintState) -> TaintState {
    match incoming {
        TaintState::Clean => base.clone(),
        TaintState::Confidential => base.join(ToolTrustLevel::ConfidentialInternal, "context"),
        TaintState::Tainted { sources } => {
            let mut acc = base.clone();
            for s in sources {
                acc = acc.join(ToolTrustLevel::UntrustedExternal, s);
            }
            acc
        }
        TaintState::TaintedConfidential { sources } => {
            let mut acc = base.join(ToolTrustLevel::ConfidentialInternal, "context");
            for s in sources {
                acc = acc.join(ToolTrustLevel::UntrustedExternal, s);
            }
            acc
        }
    }
}

/// Strips raw multi-turn transcript fields from a JSON value, returning `(cleaned, stripped_bytes)`.
#[must_use]
pub fn strip_raw_history(value: &serde_json::Value) -> (serde_json::Value, usize) {
    match value {
        serde_json::Value::Object(map) => {
            let mut cleaned = serde_json::Map::new();
            let mut omitted = 0usize;
            for (k, v) in map {
                if RAW_HISTORY_KEYS.contains(&k.as_str()) {
                    omitted =
                        omitted.saturating_add(serde_json::to_vec(v).map(|b| b.len()).unwrap_or(0));
                } else {
                    let (sub, sub_omitted) = strip_raw_history(v);
                    omitted = omitted.saturating_add(sub_omitted);
                    cleaned.insert(k.clone(), sub);
                }
            }
            (serde_json::Value::Object(cleaned), omitted)
        }
        other => (other.clone(), 0),
    }
}

/// Builds a bounded JSON excerpt object for an offloaded payload whose serialized size fits within `cap`.
fn build_bounded_excerpt(
    stripped: &serde_json::Value,
    digest: &ContentDigest,
    full_len: usize,
    cap: usize,
) -> Option<serde_json::Value> {
    let uri = format!("orbit://artifact/{}", digest.as_str());
    let base_stub = serde_json::json!({
        "_offloaded": true,
        "omitted_bytes": full_len,
        "artifact_uri": uri,
    });
    let base_len = serde_json::to_vec(&base_stub).map(|b| b.len()).unwrap_or(0);
    if base_len > cap {
        return None;
    }

    // Leave headroom for `"excerpt":"..."` JSON escaping when slicing a bounded preview.
    let raw_str = serde_json::to_string(stripped).unwrap_or_default();
    let max_preview = cap.saturating_sub(base_len).saturating_sub(18);
    if max_preview > 0 && !raw_str.is_empty() {
        let mut end = max_preview.min(raw_str.len());
        while end > 0 && !raw_str.is_char_boundary(end) {
            end -= 1;
        }
        while end > 0 {
            let candidate = serde_json::json!({
                "_offloaded": true,
                "omitted_bytes": full_len,
                "artifact_uri": uri,
                "excerpt": &raw_str[..end],
            });
            let cand_len = serde_json::to_vec(&candidate)
                .map(|b| b.len())
                .unwrap_or(usize::MAX);
            if cand_len <= cap {
                return Some(candidate);
            }
            // Back off cleanly on UTF-8 boundaries when JSON escaping expands length.
            let step = (end / 4).max(1);
            end = end.saturating_sub(step);
            while end > 0 && !raw_str.is_char_boundary(end) {
                end -= 1;
            }
        }
    }

    Some(base_stub)
}

/// Assembles a bounded, taint-propagating [`ContextBundle`] deterministically.
#[allow(clippy::too_many_arguments)]
pub fn assemble_context_bundle(
    bundle_id: ContextBundleId,
    workflow_id: WorkflowId,
    target_task_id: TaskId,
    target_model_id: Option<String>,
    upstream: Vec<UpstreamCandidate>,
    blackboard: Vec<BlackboardCandidate>,
    artifacts: Vec<ArtifactCandidate>,
    config: &ContextBudgetConfig,
    now: OffsetDateTime,
) -> Result<ContextBundle, CoreError> {
    if config.max_inline_bytes == 0 || config.max_upstream_summary_bytes == 0 {
        return Err(CoreError::ContextAssemblyFailed {
            reason: "max_inline_bytes and max_upstream_summary_bytes must be > 0".to_string(),
        });
    }

    let mut items = Vec::new();
    let mut merged_taint = TaintState::Clean;
    let mut total_inline_bytes = 0usize;
    let mut omitted_raw_history_bytes = 0usize;

    for u in upstream {
        merged_taint = merge_taint_states(&merged_taint, &u.taint);
        let (stripped, stripped_bytes) = strip_raw_history(&u.output_json);
        omitted_raw_history_bytes = omitted_raw_history_bytes.saturating_add(stripped_bytes);

        let full_bytes =
            serde_json::to_vec(&stripped).map_err(|e| CoreError::ContextAssemblyFailed {
                reason: format!("failed to serialize upstream summary: {e}"),
            })?;
        let full_len = full_bytes.len();
        let remaining = config.max_inline_bytes.saturating_sub(total_inline_bytes);
        let cap = config.max_upstream_summary_bytes.min(remaining);

        if full_len <= cap && u.offloaded_artifact.is_none() {
            total_inline_bytes = total_inline_bytes.saturating_add(full_len);
            items.push(ContextSourceItem::UpstreamSummary {
                node_key: u.node_key,
                task_id: u.task_id,
                source_model_id: u.source_model_id,
                summary_json: stripped,
                truncated: false,
                artifact_ref: None,
            });
        } else {
            let (digest, byte_len) = match u.offloaded_artifact {
                Some((d, len)) => (d, len),
                None => (
                    ContentDigest::new(sha256_hex(&full_bytes))?,
                    full_len as u64,
                ),
            };
            omitted_raw_history_bytes = omitted_raw_history_bytes.saturating_add(full_len);

            if let Some(excerpt_obj) = build_bounded_excerpt(&stripped, &digest, full_len, cap) {
                let excerpt_len = serde_json::to_vec(&excerpt_obj)
                    .map(|b| b.len())
                    .unwrap_or(0);
                total_inline_bytes = total_inline_bytes.saturating_add(excerpt_len);
                let payload_ref = if config.include_artifact_refs {
                    Some(PayloadRef::Blob {
                        digest: digest.clone(),
                        media_type: "application/json".to_string(),
                        byte_len,
                    })
                } else {
                    None
                };
                items.push(ContextSourceItem::UpstreamSummary {
                    node_key: u.node_key.clone(),
                    task_id: u.task_id,
                    source_model_id: u.source_model_id,
                    summary_json: excerpt_obj,
                    truncated: true,
                    artifact_ref: payload_ref,
                });
            }
            if config.include_artifact_refs {
                items.push(ContextSourceItem::ArtifactHandle {
                    label: format!("upstream:{}", u.node_key),
                    uri: format!("orbit://artifact/{}", digest.as_str()),
                    digest,
                    byte_len,
                    content_hint: Some("application/json".to_string()),
                });
            }
        }
    }

    for bb in blackboard.into_iter().take(config.max_blackboard_entries) {
        merged_taint = merge_taint_states(&merged_taint, &bb.taint);
        let (stripped, stripped_bytes) = strip_raw_history(&bb.value_json);
        omitted_raw_history_bytes = omitted_raw_history_bytes.saturating_add(stripped_bytes);
        let raw_bytes =
            serde_json::to_vec(&stripped).map_err(|e| CoreError::ContextAssemblyFailed {
                reason: format!("failed to serialize blackboard value: {e}"),
            })?;
        let raw_len = raw_bytes.len();
        let remaining = config.max_inline_bytes.saturating_sub(total_inline_bytes);
        let cap = config.max_upstream_summary_bytes.min(remaining);

        if raw_len <= cap && bb.offloaded_artifact.is_none() {
            total_inline_bytes = total_inline_bytes.saturating_add(raw_len);
            items.push(ContextSourceItem::BlackboardSnippet {
                scope_kind: bb.scope_kind,
                scope_id: bb.scope_id,
                key: bb.key,
                version: bb.version,
                value_preview: stripped,
                artifact_ref: None,
            });
        } else {
            let (digest, byte_len) = match bb.offloaded_artifact {
                Some((d, len)) => (d, len),
                None => (ContentDigest::new(sha256_hex(&raw_bytes))?, raw_len as u64),
            };
            omitted_raw_history_bytes = omitted_raw_history_bytes.saturating_add(raw_len);
            if let Some(excerpt_obj) = build_bounded_excerpt(&stripped, &digest, raw_len, cap) {
                let excerpt_len = serde_json::to_vec(&excerpt_obj)
                    .map(|b| b.len())
                    .unwrap_or(0);
                total_inline_bytes = total_inline_bytes.saturating_add(excerpt_len);
                let payload_ref = if config.include_artifact_refs {
                    Some(PayloadRef::Blob {
                        digest: digest.clone(),
                        media_type: "application/json".to_string(),
                        byte_len,
                    })
                } else {
                    None
                };
                items.push(ContextSourceItem::BlackboardSnippet {
                    scope_kind: bb.scope_kind,
                    scope_id: bb.scope_id,
                    key: bb.key.clone(),
                    version: bb.version,
                    value_preview: excerpt_obj,
                    artifact_ref: payload_ref,
                });
            }
            if config.include_artifact_refs {
                items.push(ContextSourceItem::ArtifactHandle {
                    label: format!("blackboard:{}", bb.key),
                    uri: format!("orbit://artifact/{}", digest.as_str()),
                    digest,
                    byte_len,
                    content_hint: Some("application/json".to_string()),
                });
            }
        }
    }

    for art in artifacts {
        merged_taint = merge_taint_states(&merged_taint, &art.taint);
        if config.include_artifact_refs {
            items.push(ContextSourceItem::ArtifactHandle {
                label: art.label,
                uri: format!("orbit://artifact/{}", art.digest.as_str()),
                digest: art.digest,
                byte_len: art.byte_len,
                content_hint: art.content_hint,
            });
        }
    }

    // Deterministic digest over workflow, target, items, and merged taint (excluding bundle_id/now).
    let canonical = serde_json::json!({
        "workflow_id": workflow_id,
        "target_task_id": target_task_id,
        "target_model_id": target_model_id,
        "items": items,
        "merged_taint": merged_taint,
    });
    let canonical_bytes =
        serde_json::to_vec(&canonical).map_err(|e| CoreError::ContextAssemblyFailed {
            reason: format!("failed to canonicalize context bundle: {e}"),
        })?;
    let context_digest = ContentDigest::new(sha256_hex(&canonical_bytes))?;

    Ok(ContextBundle {
        bundle_id,
        workflow_id,
        target_task_id,
        target_model_id,
        items,
        merged_taint,
        total_inline_bytes,
        omitted_raw_history_bytes,
        context_digest,
        created_at: now,
    })
}

/// Pure-Rust FIPS 180-4 SHA-256 returning 64 lowercase hex characters (zero I/O deps).
#[must_use]
pub(crate) fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let j = i * 4;
            *word = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
