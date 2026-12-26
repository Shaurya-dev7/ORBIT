//! Pure, zero-I/O gateway & DAG context handoff envelope, prefix-preserving injection,
//! and monotonic taint carryover.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{ContentDigest, CoreError, TaintState, TenantId};

/// Maximum number of parent run IDs allowed in a single `X-Orbit-Context-From` header.
pub const MAX_HANDOFF_PARENTS: usize = 8;

/// Default inline summary byte budget per upstream run inside `<orbit-handoff>` (`4 KiB`).
pub const DEFAULT_HANDOFF_INLINE_BYTES: usize = 4 * 1024;

/// Output byte threshold above which full gateway output is offloaded to `ArtifactStore` (`8 KiB`).
pub const HANDOFF_OFFLOAD_THRESHOLD_BYTES: usize = 8 * 1024;

/// Durable lineage & handoff record for a single governed gateway completion.
/// Never stores raw BYOK keys, auth headers, or `orb_...` tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayRunHandoffRecord {
    pub run_id: String,
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_key_name: Option<String>,
    pub selected_provider: String,
    pub selected_model: String,
    #[serde(default)]
    pub parent_run_ids: Vec<String>,
    pub summary_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_digest: Option<ContentDigest>,
    pub payload_bytes: u64,
    #[serde(default)]
    pub taint_state: TaintState,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// Compact structured provenance entry inside a handoff context block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffContextEntry {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_key_name: Option<String>,
    pub selected_model: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_handle: Option<String>,
}

/// Compact deterministic structured payload built from 1..N upstream `GatewayRunHandoffRecord`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffContextBlock {
    pub entries: Vec<HandoffContextEntry>,
    pub joined_taint: TaintState,
}

/// Parses comma-separated `X-Orbit-Context-From` run IDs, trims whitespace,
/// deduplicates preserving order, and validates safe ID characters and max count (`<= 8`).
pub fn parse_context_from_header(header: &str) -> Result<Vec<String>, CoreError> {
    let mut out = Vec::new();
    for part in header.split(',') {
        let id = part.trim();
        if id.is_empty() {
            continue;
        }
        if id.len() > 96
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(CoreError::InvalidIdentifier {
                reason: format!("invalid handoff run_id '{id}'"),
            });
        }
        if !out.iter().any(|existing| existing == id) {
            out.push(id.to_string());
        }
        if out.len() > MAX_HANDOFF_PARENTS {
            return Err(CoreError::InvalidInput {
                reason: format!(
                    "X-Orbit-Context-From exceeds maximum of {MAX_HANDOFF_PARENTS} parent runs"
                ),
            });
        }
    }
    Ok(out)
}

/// Truncates `s` to at most `max_bytes` along a valid UTF-8 char boundary.
#[must_use]
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...[truncated]", &s[..end])
}

/// Builds a bounded, deterministic `<orbit-handoff>` context block from upstream runs
/// and computes the monotonic joined [`TaintState`] across all parents.
#[must_use]
pub fn build_gateway_handoff_message(
    parents: &[GatewayRunHandoffRecord],
    max_inline_bytes: usize,
) -> (String, TaintState) {
    let mut joined_taint = TaintState::Clean;
    let mut entries = Vec::with_capacity(parents.len());
    let budget = max_inline_bytes.max(128);

    for p in parents {
        joined_taint = joined_taint.merge_from(&p.taint_state);
        let artifact_handle = p
            .artifact_digest
            .as_ref()
            .map(|d| format!("orbit://artifact/{}", d.as_str()));
        let summary = truncate_utf8_bytes(&p.summary_text, budget);
        entries.push(HandoffContextEntry {
            run_id: p.run_id.clone(),
            role: p.role.clone(),
            selected_key_name: p.selected_key_name.clone(),
            selected_model: p.selected_model.clone(),
            summary,
            artifact_handle,
        });
    }

    let mut lines = vec!["<orbit-handoff>".to_string()];
    for e in &entries {
        let role_lbl = e.role.as_deref().unwrap_or("upstream");
        let key_lbl = e.selected_key_name.as_deref().unwrap_or("default-key");
        lines.push(format!(
            "[run={} role={} key={} model={}]",
            e.run_id, role_lbl, key_lbl, e.selected_model
        ));
        if let Some(ref handle) = e.artifact_handle {
            lines.push(format!("artifact: {handle}"));
        }
        lines.push(e.summary.clone());
        lines.push(String::new());
    }
    lines.push("</orbit-handoff>".to_string());

    (lines.join("\n"), joined_taint)
}

/// Injects `handoff_text` into `messages` **after** all leading `system` / `developer`
/// messages (never mutating the system prompt KV-cache prefix) and directly before the final `user` turn.
pub fn inject_handoff_preserving_prefix(
    messages: &mut Vec<serde_json::Value>,
    handoff_text: String,
) {
    // Strip any prior injected <orbit-handoff> message to keep retries idempotent.
    messages.retain(|m| {
        !m.get("content")
            .and_then(|c| c.as_str())
            .is_some_and(|s| s.contains("<orbit-handoff>"))
    });

    let leading_sys_end = messages
        .iter()
        .take_while(|m| {
            matches!(
                m.get("role").and_then(|r| r.as_str()),
                Some("system" | "developer")
            )
        })
        .count();

    let last_user_idx = messages
        .iter()
        .rposition(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"));

    let insert_idx = match last_user_idx {
        Some(u_idx) if u_idx >= leading_sys_end => u_idx,
        _ => leading_sys_end,
    };

    messages.insert(
        insert_idx,
        serde_json::json!({
            "role": "user",
            "content": handoff_text,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_context_from_deduplicates_and_rejects_bad_ids() {
        let parsed = parse_context_from_header(" run_1 , run_2, run_1 , ").unwrap();
        assert_eq!(parsed, vec!["run_1", "run_2"]);

        assert!(parse_context_from_header("../bad").is_err());
        let too_many = (0..=MAX_HANDOFF_PARENTS)
            .map(|i| format!("run_{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_context_from_header(&too_many).is_err());
    }

    #[test]
    fn build_handoff_joins_taint_and_preserves_prefix() {
        let now = OffsetDateTime::from_unix_timestamp(1_766_700_000).unwrap();
        let tid = TenantId::new("t1").unwrap();
        let parents = vec![GatewayRunHandoffRecord {
            run_id: "run_abc".into(),
            tenant_id: tid,
            project_id: Some("prj_1".into()),
            role: Some("researcher".into()),
            selected_key_name: Some("Key 1".into()),
            selected_provider: "anthropic".into(),
            selected_model: "claude-3-5-sonnet".into(),
            parent_run_ids: vec![],
            summary_text: "Finding A: use RAII guard.".into(),
            artifact_digest: Some(ContentDigest::new("a".repeat(64)).unwrap()),
            payload_bytes: 10_240,
            taint_state: TaintState::Tainted {
                sources: vec!["web_fetch".into()],
            },
            created_at: now,
            expires_at: now + time::Duration::hours(24),
        }];

        let (text, taint) = build_gateway_handoff_message(&parents, 4096);
        assert!(text.contains("<orbit-handoff>"));
        assert!(text.contains("role=researcher key=Key 1"));
        assert!(text.contains("orbit://artifact/"));
        assert!(taint.is_tainted());

        let mut msgs = vec![
            serde_json::json!({"role": "system", "content": "Immutable system prompt"}),
            serde_json::json!({"role": "user", "content": "Implement Finding A"}),
        ];
        inject_handoff_preserving_prefix(&mut msgs, text);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "Immutable system prompt");
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("<orbit-handoff>"));
        assert_eq!(msgs[2]["content"], "Implement Finding A");
    }
}
