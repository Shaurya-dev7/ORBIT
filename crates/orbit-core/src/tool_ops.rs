//! Capability-filtered BM25 tool search and read-only parallel batch safety validation
//! (`orbit-core`, zero I/O).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::capability::{Capability, CapabilityGrant, CapabilitySet};
use crate::error::CoreError;
use crate::ids::{ContentDigest, StepKey, ToolId};
use crate::tool::{TaintState, ToolKind, ToolSideEffectClass, ToolSpec, ToolTrustLevel};

/// Query parameters for [`search_authorized_tools`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSearchQuery {
    pub query: String,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    #[serde(default)]
    pub include_quarantined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_effect_filter: Option<ToolSideEffectClass>,
}

const fn default_max_results() -> usize {
    10
}

impl Default for ToolSearchQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            max_results: default_max_results(),
            include_quarantined: false,
            side_effect_filter: None,
        }
    }
}

/// Ranked tool search hit returned by [`search_authorized_tools`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSearchMatch {
    pub tool_id: ToolId,
    pub name: String,
    pub kind: ToolKind,
    pub side_effect_class: ToolSideEffectClass,
    pub description: String,
    pub score: f64,
    pub matched_terms: Vec<String>,
}

/// Single tool invocation in a parallel read-only batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchToolItem {
    pub index: usize,
    pub tool_name: String,
    pub step_key: StepKey,
    pub arguments_digest: ContentDigest,
}

/// Bounds for [`validate_readonly_tool_batch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchValidationConfig {
    pub max_batch_size: usize,
    pub max_concurrency: usize,
}

impl Default for BatchValidationConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 16,
            max_concurrency: 8,
        }
    }
}

/// Validated parallel read-only tool batch ready for bounded concurrent execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedToolBatch {
    pub items: Vec<BatchToolItem>,
    pub effective_concurrency: usize,
}

fn required_capability_for_tool(tool: &ToolSpec) -> Capability {
    match tool.kind {
        ToolKind::Mcp => {
            if let Some((srv, name)) = tool.name.split_once('.') {
                Capability::McpTool {
                    server: srv.to_string(),
                    tool: name.to_string(),
                }
            } else {
                Capability::McpTool {
                    server: "mcp".to_string(),
                    tool: tool.name.clone(),
                }
            }
        }
        ToolKind::Wasm => Capability::McpTool {
            server: "wasm".to_string(),
            tool: tool.name.clone(),
        },
        ToolKind::Http => {
            let host = tool
                .endpoint_url
                .as_deref()
                .and_then(|u| {
                    let rest = u
                        .strip_prefix("https://")
                        .or_else(|| u.strip_prefix("http://"))
                        .unwrap_or(u);
                    let host_port = rest.split('/').next()?;
                    let h = host_port.split(':').next()?;
                    (!h.is_empty()).then(|| h.to_ascii_lowercase())
                })
                .unwrap_or_else(|| "*".to_string());
            Capability::NetEgress { host }
        }
        ToolKind::Filesystem => {
            let path_prefix = tool
                .root_dir
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("/")
                .to_string();
            match tool.side_effect_class {
                ToolSideEffectClass::ReadOnly => Capability::FsRead { path_prefix },
                ToolSideEffectClass::Mutating => Capability::FsWrite { path_prefix },
            }
        }
    }
}

fn tokenize_text(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '_' | '-'
                        | '.'
                        | '/'
                        | ':'
                        | ','
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '"'
                        | '\''
                )
        })
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn extract_schema_terms(schema_json: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(schema_json) else {
        return Vec::new();
    };
    let mut terms = Vec::new();
    if let Some(props) = val.get("properties").and_then(|v| v.as_object()) {
        for (k, v) in props {
            terms.extend(tokenize_text(k));
            if let Some(desc) = v.get("description").and_then(|d| d.as_str()) {
                terms.extend(tokenize_text(desc));
            }
        }
    }
    terms
}

/// Deterministic capability-filtered BM25 tool search (`INV-06` zero-leakage).
#[must_use]
pub fn search_authorized_tools(
    query: &ToolSearchQuery,
    catalog: &[ToolSpec],
    grants: &[CapabilityGrant],
    now: OffsetDateTime,
) -> Vec<ToolSearchMatch> {
    let mut cap_set = CapabilitySet::new();
    for g in grants {
        let _ = cap_set.insert(g.clone());
    }

    let authorized: Vec<&ToolSpec> = catalog
        .iter()
        .filter(|tool| {
            if tool.quarantined && !query.include_quarantined {
                return false;
            }
            if let Some(filter) = query.side_effect_filter {
                if tool.side_effect_class != filter {
                    return false;
                }
            }
            let req_cap = required_capability_for_tool(tool);
            cap_set.authorize(&req_cap, now).is_allowed()
        })
        .collect();

    if authorized.is_empty() {
        return Vec::new();
    }

    let limit = query.max_results.clamp(1, 50);
    let q_trimmed = query.query.trim();
    if q_trimmed.is_empty() {
        let mut hits: Vec<ToolSearchMatch> = authorized
            .into_iter()
            .map(|t| ToolSearchMatch {
                tool_id: t.tool_id,
                name: t.name.clone(),
                kind: t.kind,
                side_effect_class: t.side_effect_class,
                description: t.description.clone(),
                score: 1.0,
                matched_terms: Vec::new(),
            })
            .collect();
        hits.sort_by(|a, b| a.name.cmp(&b.name));
        hits.truncate(limit);
        return hits;
    }

    let q_terms: BTreeSet<String> = tokenize_text(q_trimmed).into_iter().collect();
    if q_terms.is_empty() {
        return Vec::new();
    }

    let doc_tokens: Vec<Vec<String>> = authorized
        .iter()
        .map(|t| {
            let mut toks = tokenize_text(&t.name);
            toks.extend(tokenize_text(&t.description));
            toks.extend(extract_schema_terms(&t.input_schema_json));
            toks
        })
        .collect();

    let n_docs = authorized.len() as f64;
    let avg_dl = (doc_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n_docs).max(1.0);
    let k1 = 1.2_f64;
    let b = 0.75_f64;
    let q_lower = q_trimmed.to_ascii_lowercase();

    let mut df: BTreeMap<&str, usize> = BTreeMap::new();
    for term in &q_terms {
        let cnt = doc_tokens
            .iter()
            .filter(|toks| toks.iter().any(|t| t == term))
            .count();
        df.insert(term.as_str(), cnt);
    }

    let mut hits: Vec<ToolSearchMatch> = Vec::new();
    for (idx, tool) in authorized.iter().enumerate() {
        let toks = &doc_tokens[idx];
        let dl = toks.len() as f64;
        let mut score = 0.0_f64;
        let mut matched = Vec::new();

        for term in &q_terms {
            let tf = toks.iter().filter(|t| *t == term).count() as f64;
            if tf <= 0.0 {
                continue;
            }
            matched.push(term.clone());
            let doc_freq = *df.get(term.as_str()).unwrap_or(&0) as f64;
            let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
            let num = tf * (k1 + 1.0);
            let den = tf + k1 * (1.0 - b + b * (dl / avg_dl));
            score += idf * (num / den);
        }

        let name_lower = tool.name.to_ascii_lowercase();
        if name_lower == q_lower {
            score += 5.0;
        } else if name_lower.starts_with(&q_lower) || name_lower.contains(&q_lower) {
            score += 2.0;
        }

        if score > 0.0 {
            hits.push(ToolSearchMatch {
                tool_id: tool.tool_id,
                name: tool.name.clone(),
                kind: tool.kind,
                side_effect_class: tool.side_effect_class,
                description: tool.description.clone(),
                score,
                matched_terms: matched,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
    });
    hits.truncate(limit);
    hits
}

/// Validates a parallel read-only tool batch (`INV-05` safety law).
pub fn validate_readonly_tool_batch(
    items: &[BatchToolItem],
    resolved_tools: &BTreeMap<String, ToolSpec>,
    cfg: &BatchValidationConfig,
) -> Result<ValidatedToolBatch, CoreError> {
    if items.is_empty() {
        return Err(CoreError::InvalidToolBatch {
            reason: "tool batch must not be empty".to_string(),
        });
    }
    if items.len() > cfg.max_batch_size {
        return Err(CoreError::InvalidToolBatch {
            reason: format!(
                "tool batch size {} exceeds max_batch_size {}",
                items.len(),
                cfg.max_batch_size
            ),
        });
    }

    let mut seen_steps = BTreeSet::new();
    for item in items {
        if !seen_steps.insert(item.step_key.as_str()) {
            return Err(CoreError::InvalidToolBatch {
                reason: format!("duplicate step_key '{}' in batch", item.step_key.as_str()),
            });
        }
        let spec = resolved_tools
            .get(&item.tool_name)
            .ok_or_else(|| CoreError::ToolNotFound {
                tool_name: item.tool_name.clone(),
            })?;
        if spec.quarantined {
            return Err(CoreError::ToolQuarantined {
                tool_name: item.tool_name.clone(),
            });
        }
        if spec.side_effect_class != ToolSideEffectClass::ReadOnly {
            return Err(CoreError::MutatingToolNotAllowedInBatch {
                tool_name: item.tool_name.clone(),
            });
        }
    }

    let effective_concurrency = cfg.max_concurrency.min(items.len()).max(1);
    Ok(ValidatedToolBatch {
        items: items.to_vec(),
        effective_concurrency,
    })
}

/// Monotonically joins taint across parallel batch tool results in deterministic order.
#[must_use]
pub fn merge_batch_taints(
    initial: &TaintState,
    observed: &[(ToolTrustLevel, String)],
) -> TaintState {
    let mut state = initial.clone();
    for (trust, source) in observed {
        state = state.join(*trust, source);
    }
    state
}
