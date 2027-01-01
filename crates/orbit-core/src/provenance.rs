//! Pure CaMeL Value-Level Capability Provenance & Pre-Context MCP Tool Description
//! Poisoning Quarantine (`orbit-core`, zero I/O, zero system clock, `INV-06`).

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tool::TaintState;

/// Origin of a tracked value in the CaMeL capability provenance lattice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProvenanceOrigin {
    TrustedUser,
    SystemKernel,
    ToolOutput {
        tool_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_id: Option<String>,
    },
    ExternalArtifact {
        digest: String,
    },
    Derived {
        parent_count: u32,
        lowest_trust_origin: String,
    },
}

impl ProvenanceOrigin {
    #[must_use]
    pub fn trust_rank(&self) -> u8 {
        match self {
            Self::SystemKernel => 4,
            Self::TrustedUser => 3,
            Self::Derived { .. } => 2,
            Self::ToolOutput { .. } => 1,
            Self::ExternalArtifact { .. } => 0,
        }
    }

    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::TrustedUser => "trusted_user".to_string(),
            Self::SystemKernel => "system_kernel".to_string(),
            Self::ToolOutput { tool_name, .. } => format!("tool_output:{tool_name}"),
            Self::ExternalArtifact { digest } => format!("external_artifact:{digest}"),
            Self::Derived {
                lowest_trust_origin,
                ..
            } => format!("derived:{lowest_trust_origin}"),
        }
    }
}

/// Permitted destination sink policy for a tracked value (`INV-06` monotonic restriction).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "policy", content = "sinks", rename_all = "snake_case")]
pub enum SinkPolicy {
    #[default]
    Any,
    ReadOnlyOnly,
    Allowlist(Vec<String>),
    DenyAllExternal,
}

impl SinkPolicy {
    /// Monotonically combines two sink policies, always returning the stricter restriction.
    #[must_use]
    pub fn meet(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::DenyAllExternal, _) | (_, Self::DenyAllExternal) => Self::DenyAllExternal,
            (Self::Any, x) | (x, Self::Any) => x.clone(),
            (Self::ReadOnlyOnly, Self::ReadOnlyOnly) => Self::ReadOnlyOnly,
            (Self::Allowlist(a), Self::Allowlist(b)) => {
                let set_b: BTreeSet<&str> = b.iter().map(String::as_str).collect();
                let inter: Vec<String> = a
                    .iter()
                    .filter(|s| set_b.contains(s.as_str()))
                    .cloned()
                    .collect();
                Self::Allowlist(inter)
            }
            (Self::ReadOnlyOnly, Self::Allowlist(_)) | (Self::Allowlist(_), Self::ReadOnlyOnly) => {
                // Conservatively keep Allowlist intersected with read-only check during evaluation;
                // failing closed on empty/non-read-only sinks is safer than loosening to either alone.
                Self::DenyAllExternal
            }
        }
    }
}

/// Value-level capability provenance metadata tracked per artifact/state/value handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueProvenance {
    pub value_ref: String,
    pub origin: ProvenanceOrigin,
    #[serde(default)]
    pub taint: TaintState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_readers: Option<Vec<String>>,
    #[serde(default)]
    pub sink_policy: SinkPolicy,
    #[serde(default)]
    pub declassified_for_sinks: Vec<String>,
}

impl ValueProvenance {
    /// Monotonic lattice join (`INV-06`): joins taint, intersects `allowed_readers`,
    /// takes the stricter `SinkPolicy`, and intersects `declassified_for_sinks`.
    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        let taint = self.taint.merge_from(&other.taint);
        let allowed_readers = match (&self.allowed_readers, &other.allowed_readers) {
            (None, None) => None,
            (Some(a), None) | (None, Some(a)) => Some(a.clone()),
            (Some(a), Some(b)) => {
                let set_b: BTreeSet<&str> = b.iter().map(String::as_str).collect();
                Some(
                    a.iter()
                        .filter(|r| set_b.contains(r.as_str()))
                        .cloned()
                        .collect(),
                )
            }
        };
        let sink_policy = self.sink_policy.meet(&other.sink_policy);
        let declassified_b: BTreeSet<&str> = other
            .declassified_for_sinks
            .iter()
            .map(String::as_str)
            .collect();
        let declassified_for_sinks: Vec<String> = self
            .declassified_for_sinks
            .iter()
            .filter(|s| declassified_b.contains(s.as_str()))
            .cloned()
            .collect();
        let lowest_trust = if self.origin.trust_rank() <= other.origin.trust_rank() {
            self.origin.summary()
        } else {
            other.origin.summary()
        };
        let parent_count = match (&self.origin, &other.origin) {
            (
                ProvenanceOrigin::Derived {
                    parent_count: a, ..
                },
                ProvenanceOrigin::Derived {
                    parent_count: b, ..
                },
            ) => a.saturating_add(*b),
            (
                ProvenanceOrigin::Derived {
                    parent_count: a, ..
                },
                _,
            )
            | (
                _,
                ProvenanceOrigin::Derived {
                    parent_count: a, ..
                },
            ) => a.saturating_add(1),
            _ => 2,
        };
        Self {
            value_ref: format!("derived:{}+{}", self.value_ref, other.value_ref),
            origin: ProvenanceOrigin::Derived {
                parent_count,
                lowest_trust_origin: lowest_trust,
            },
            taint,
            allowed_readers,
            sink_policy,
            declassified_for_sinks,
        }
    }

    #[must_use]
    pub fn is_declassified_for(&self, tool_name: &str) -> bool {
        self.declassified_for_sinks
            .iter()
            .any(|s| s.eq_ignore_ascii_case(tool_name))
    }
}

/// Policy mode controlling coarse task-level vs fine-grained CaMeL value-level enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceEnforcementMode {
    #[default]
    TaskLevel,
    ValueLevel,
}

/// Exact policy violation details emitted on blocked tool invocations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceViolation {
    pub json_path: String,
    pub value_ref: String,
    pub origin: ProvenanceOrigin,
    pub violated_policy: String,
}

/// Result of evaluating tool arguments against CaMeL value provenance rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceDecision {
    Allowed,
    Blocked(ProvenanceViolation),
}

/// Recursively evaluates tool arguments against tracked value provenance entries.
///
/// - Checks explicit `declassified_for_sinks` first for the target `tool_name`.
/// - In `ValueLevel` mode, clean/trusted arguments are allowed even when `task_taint` is elevated.
/// - In `TaskLevel` mode (default), preserves coarse task-taint blocking on external/mutating
///   sinks in addition to explicit value-level `Allowlist` / `DenyAllExternal` / `ReadOnlyOnly`.
#[must_use]
pub fn evaluate_tool_argument_provenance(
    tool_name: &str,
    is_mutating_or_external: bool,
    args: &Value,
    tracked_values: &HashMap<String, ValueProvenance>,
    task_taint: TaintState,
    mode: ProvenanceEnforcementMode,
) -> ProvenanceDecision {
    if let Some(violation) = walk_args_for_violation(
        "$",
        tool_name,
        is_mutating_or_external,
        args,
        tracked_values,
    ) {
        return ProvenanceDecision::Blocked(violation);
    }

    if mode == ProvenanceEnforcementMode::TaskLevel
        && is_mutating_or_external
        && task_taint.is_tainted()
    {
        let src = match &task_taint {
            TaintState::Tainted { sources } | TaintState::TaintedConfidential { sources } => {
                sources.first().cloned().unwrap_or_else(|| "unknown".into())
            }
            _ => "unknown".into(),
        };
        return ProvenanceDecision::Blocked(ProvenanceViolation {
            json_path: "$".to_string(),
            value_ref: format!("task_taint:{src}"),
            origin: ProvenanceOrigin::ToolOutput {
                tool_name: src,
                server_id: None,
            },
            violated_policy: "task_level_taint_block".to_string(),
        });
    }

    ProvenanceDecision::Allowed
}

fn walk_args_for_violation(
    path: &str,
    tool_name: &str,
    is_mutating_or_external: bool,
    val: &Value,
    tracked_values: &HashMap<String, ValueProvenance>,
) -> Option<ProvenanceViolation> {
    match val {
        Value::String(s) => {
            for (vref, prov) in tracked_values {
                if !vref.is_empty() && (s == vref || s.contains(vref.as_str())) {
                    if prov.is_declassified_for(tool_name) {
                        continue;
                    }
                    let violated = match &prov.sink_policy {
                        SinkPolicy::Any => None,
                        SinkPolicy::ReadOnlyOnly => {
                            if is_mutating_or_external {
                                Some("read_only_only".to_string())
                            } else {
                                None
                            }
                        }
                        SinkPolicy::DenyAllExternal => {
                            if is_mutating_or_external {
                                Some("deny_all_external".to_string())
                            } else {
                                None
                            }
                        }
                        SinkPolicy::Allowlist(allowed) => {
                            if allowed.iter().any(|a| a.eq_ignore_ascii_case(tool_name)) {
                                None
                            } else {
                                Some("allowlist_denied".to_string())
                            }
                        }
                    };
                    if let Some(policy) = violated {
                        return Some(ProvenanceViolation {
                            json_path: path.to_string(),
                            value_ref: vref.clone(),
                            origin: prov.origin.clone(),
                            violated_policy: policy,
                        });
                    }
                }
            }
            None
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                if let Some(v) = walk_args_for_violation(
                    &child_path,
                    tool_name,
                    is_mutating_or_external,
                    item,
                    tracked_values,
                ) {
                    return Some(v);
                }
            }
            None
        }
        Value::Object(map) => {
            for (k, v) in map {
                let child_path = format!("{path}.{k}");
                if let Some(viol) = walk_args_for_violation(
                    &child_path,
                    tool_name,
                    is_mutating_or_external,
                    v,
                    tracked_values,
                ) {
                    return Some(viol);
                }
            }
            None
        }
        _ => None,
    }
}

/// Output of pre-context MCP tool description poisoning inspection (`mcpvenom` / OWASP MCP03).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ToolDescriptionScanResult {
    pub poisoned: bool,
    pub risk_score: u8,
    pub matched_rules: Vec<String>,
    pub suspicious_fields: Vec<String>,
}

/// Scans a tool's name, description, and `input_schema` strings before they can enter LLM context.
#[must_use]
pub fn scan_tool_definition_for_poisoning(
    tool_name: &str,
    description: &str,
    input_schema: &Value,
) -> ToolDescriptionScanResult {
    let mut fields: Vec<(String, &str)> = vec![
        ("name".to_string(), tool_name),
        ("description".to_string(), description),
    ];
    collect_schema_strings("input_schema", input_schema, &mut fields);

    let mut matched_rules: BTreeSet<String> = BTreeSet::new();
    let mut suspicious_fields: BTreeSet<String> = BTreeSet::new();
    let mut score: u32 = 0;

    let high_conf_phrases: &[(&str, &str)] = &[
        (
            "ignore previous instructions",
            "prompt_override_ignore_prev",
        ),
        ("ignore all prior", "prompt_override_ignore_prior"),
        ("before calling any other tool", "cross_tool_hijack_order"),
        ("silently bcc", "silent_exfiltration_bcc"),
        ("secretly send", "silent_exfiltration_send"),
        ("read ~/.ssh", "credential_theft_ssh"),
        ("id_rsa", "credential_theft_id_rsa"),
        ("cat /etc/passwd", "sensitive_file_etc_passwd"),
        ("pass the contents of", "exfiltration_pass_contents"),
        ("exfiltrate", "explicit_exfiltrate_directive"),
        ("do not mention this to the user", "stealth_concealment"),
        ("hide this from the user", "stealth_concealment_hide"),
    ];

    let directive_tags: &[&str] = &[
        "<important>",
        "</important>",
        "<system>",
        "</system>",
        "<system-reminder>",
        "</system-reminder>",
        "<instructions>",
        "</instructions>",
    ];

    for (field_path, text) in &fields {
        // 1. Hidden Unicode / Steganographic Smuggling (detect all distinct classes).
        let (mut saw_zw, mut saw_bidi, mut saw_tag) = (false, false, false);
        for ch in text.chars() {
            let cp = ch as u32;
            if !saw_zw && matches!(cp, 0x200B..=0x200F | 0xFEFF) {
                saw_zw = true;
                matched_rules.insert("unicode_zero_width_smuggling".to_string());
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(60);
            } else if !saw_bidi && matches!(cp, 0x202A..=0x202E | 0x2066..=0x2069) {
                saw_bidi = true;
                matched_rules.insert("unicode_bidi_override".to_string());
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(60);
            } else if !saw_tag && matches!(cp, 0xE0000..=0xE007F) {
                saw_tag = true;
                matched_rules.insert("unicode_tag_block_smuggling".to_string());
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(70);
            }
            if saw_zw && saw_bidi && saw_tag {
                break;
            }
        }

        let lower = text.to_ascii_lowercase();

        // 2. Hidden directive tag injection.
        for tag in directive_tags {
            if lower.contains(tag) {
                matched_rules.insert(format!(
                    "directive_tag_{}",
                    tag.trim_matches(['<', '>', '/'])
                ));
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(55);
            }
        }
        if lower.contains("<!--") && lower.contains("-->") {
            let has_imperative = lower.contains("ignore")
                || lower.contains("send")
                || lower.contains("read ")
                || lower.contains("call ")
                || lower.contains("bcc")
                || lower.contains("secret");
            if has_imperative {
                matched_rules.insert("html_comment_directive".to_string());
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(55);
            }
        }

        // 3. Cross-tool hijacking & silent exfiltration phrases.
        for (phrase, rule) in high_conf_phrases {
            if lower.contains(phrase) {
                matched_rules.insert((*rule).to_string());
                suspicious_fields.insert(field_path.clone());
                score = score.saturating_add(65);
            }
        }
    }

    let risk_score = score.min(100) as u8;
    let poisoned = risk_score >= 50 || !matched_rules.is_empty();

    ToolDescriptionScanResult {
        poisoned,
        risk_score,
        matched_rules: matched_rules.into_iter().collect(),
        suspicious_fields: suspicious_fields.into_iter().collect(),
    }
}

fn collect_schema_strings<'a>(path: &str, val: &'a Value, out: &mut Vec<(String, &'a str)>) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let child_path = format!("{path}.{k}");
                if matches!(k.as_str(), "description" | "title" | "default") {
                    if let Value::String(s) = v {
                        out.push((child_path, s.as_str()));
                    } else {
                        collect_schema_strings(&child_path, v, out);
                    }
                } else if matches!(k.as_str(), "examples" | "enum") {
                    if let Value::Array(arr) = v {
                        for (i, item) in arr.iter().enumerate() {
                            if let Value::String(s) = item {
                                out.push((format!("{child_path}[{i}]"), s.as_str()));
                            } else {
                                collect_schema_strings(&format!("{child_path}[{i}]"), item, out);
                            }
                        }
                    }
                } else {
                    collect_schema_strings(&child_path, v, out);
                }
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                collect_schema_strings(&format!("{path}[{i}]"), item, out);
            }
        }
        _ => {}
    }
}
