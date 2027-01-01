//! Prefix-preserving staged context compaction planner (`orbit-core`, zero I/O).
//!
//! Slashes prompt token burn via reversible observation masking (Stage 1) and
//! structured middle-span rollup (Stage 2) while strictly preserving:
//! 1. Leading KV-cacheable System/Developer/pinned prefix messages.
//! 2. Trailing recent turns and indivisible `Assistant(has_tool_calls)` -> `Tool` spans.
//! 3. Trusted metadata-pinned (`pinned`, `is_steering`) directives — NEVER pinning
//!    via untrusted `<system-reminder>` substring matching.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::context_builder::sha256_hex;
use crate::ids::ContentDigest;

/// Configuration for two-stage prefix-preserving context compaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionConfig {
    pub context_window_tokens: u64,
    pub stage1_trigger_ratio: f64,
    pub stage2_trigger_ratio: f64,
    pub preserve_recent_turns: usize,
    pub min_mask_bytes: usize,
    pub preview_chars: usize,
    #[serde(default = "default_warm_cache_hit_ratio")]
    pub warm_cache_hit_ratio_threshold: f64,
    #[serde(default = "default_warm_cache_defer_ratio")]
    pub warm_cache_defer_until_window_ratio: f64,
    /// High-water breakpoint ratio for cache-safe hysteresis compaction.
    #[serde(default = "default_compact_trigger_ratio")]
    pub compact_trigger_ratio: f64,
    /// Low-water target ratio compacted down to at a breakpoint.
    #[serde(default = "default_compact_target_ratio")]
    pub compact_target_ratio: f64,
    /// Number of trailing tool-call/result spans kept unmasked.
    #[serde(default = "default_keep_recent_tool_spans")]
    pub keep_recent_tool_spans: usize,
}

const fn default_warm_cache_hit_ratio() -> f64 {
    0.50
}

const fn default_warm_cache_defer_ratio() -> f64 {
    0.85
}

const fn default_compact_trigger_ratio() -> f64 {
    0.80
}

const fn default_compact_target_ratio() -> f64 {
    0.55
}

const fn default_keep_recent_tool_spans() -> usize {
    3
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            context_window_tokens: 128_000,
            stage1_trigger_ratio: 0.65,
            stage2_trigger_ratio: 0.80,
            preserve_recent_turns: 6,
            min_mask_bytes: 1024,
            preview_chars: 240,
            warm_cache_hit_ratio_threshold: default_warm_cache_hit_ratio(),
            warm_cache_defer_until_window_ratio: default_warm_cache_defer_ratio(),
            compact_trigger_ratio: default_compact_trigger_ratio(),
            compact_target_ratio: default_compact_target_ratio(),
            keep_recent_tool_spans: default_keep_recent_tool_spans(),
        }
    }
}

/// Role of a message in the compaction planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionRole {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

/// A single turn/message considered by [`plan_context_compaction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionMessage {
    pub index: usize,
    pub role: CompactionRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub has_tool_calls: bool,
    /// Original serialized `tool_calls` JSON retained so Stage 2 archives never lose
    /// function names or arguments when folding turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls_json: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub is_steering: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_tokens: Option<u64>,
}

/// Highest compaction stage applied by [`plan_context_compaction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStage {
    None,
    Stage1ObservationMasking,
    Stage2StructuredRollup,
}

/// Reversible artifact span produced when masking or rolling up messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadSpan {
    pub span_id: String,
    pub message_indices: Vec<usize>,
    pub content_digest: ContentDigest,
    pub raw_payload_utf8: String,
    pub byte_len: usize,
    pub replacement_text: String,
}

/// Deterministic compaction plan produced by [`plan_context_compaction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionPlan {
    pub stage: CompactionStage,
    pub original_estimated_tokens: u64,
    pub compacted_estimated_tokens: u64,
    pub tokens_saved: u64,
    pub offloaded_bytes: usize,
    pub prefix_preserved_count: usize,
    pub recent_preserved_count: usize,
    pub offload_spans: Vec<OffloadSpan>,
    pub compacted_messages: Vec<CompactionMessage>,
}

/// Indivisible message span ensuring `Assistant(has_tool_calls)` and all immediately
/// following `Tool` results are always kept, masked, or evicted together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomicMessageSpan {
    pub indices: Vec<usize>,
    pub protected: bool,
    pub is_tool_span: bool,
}

/// Groups `messages` into indivisible [`AtomicMessageSpan`]s so compaction can never
/// orphan a `Tool` result or leave a dangling `Assistant(has_tool_calls)` turn.
#[must_use]
pub fn group_atomic_message_spans(messages: &[CompactionMessage]) -> Vec<AtomicMessageSpan> {
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < messages.len() {
        let mut indices = vec![i];
        let mut protected = is_protected_middle(&messages[i])
            || matches!(
                messages[i].role,
                CompactionRole::System | CompactionRole::Developer
            );
        let is_tool_span =
            messages[i].role == CompactionRole::Assistant && messages[i].has_tool_calls;
        i += 1;
        if is_tool_span {
            while i < messages.len() && messages[i].role == CompactionRole::Tool {
                // Never allow untrusted Tool content to pin the span; only explicit trusted metadata counts.
                if messages[i].pinned || messages[i].is_steering {
                    protected = true;
                }
                indices.push(i);
                i += 1;
            }
        }
        spans.push(AtomicMessageSpan {
            indices,
            protected,
            is_tool_span,
        });
    }
    spans
}

/// Deterministically sorts OpenAI/JSON tool definitions by tool name (`function.name`
/// or `name`) so identical tool sets always serialize byte-identically for KV prompt caching.
#[must_use]
pub fn canonicalize_tool_definitions(tools: &[Value]) -> Vec<Value> {
    fn tool_name(v: &Value) -> &str {
        v.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .or_else(|| v.get("name").and_then(|n| n.as_str()))
            .unwrap_or("")
    }
    let mut out = tools.to_vec();
    out.sort_by(|a, b| {
        tool_name(a)
            .cmp(tool_name(b))
            .then_with(|| a.to_string().cmp(&b.to_string()))
    });
    out
}

/// Pure EMA-calibrated token calibration state (bounded to `[0.5, 2.5]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenCalibrationState {
    pub ema_ratio: f64,
    pub samples: u64,
    pub alpha: f64,
}

impl Default for TokenCalibrationState {
    fn default() -> Self {
        Self {
            ema_ratio: 1.0,
            samples: 0,
            alpha: 0.2,
        }
    }
}

impl TokenCalibrationState {
    /// Updates the EMA multiplier using observed `actual_prompt_tokens / estimated`.
    pub fn calibrate(&mut self, estimated: u64, actual_prompt_tokens: u64) {
        if estimated == 0 || actual_prompt_tokens == 0 {
            return;
        }
        let raw_ratio = (actual_prompt_tokens as f64) / (estimated as f64);
        if !raw_ratio.is_finite() {
            return;
        }
        let clamped_obs = raw_ratio.clamp(0.5, 2.5);
        let alpha = self.alpha.clamp(0.01, 1.0);
        if self.samples == 0 {
            self.ema_ratio = clamped_obs;
        } else {
            self.ema_ratio = ((1.0 - alpha) * self.ema_ratio + alpha * clamped_obs).clamp(0.5, 2.5);
        }
        self.samples = self.samples.saturating_add(1);
    }

    /// Applies the calibrated EMA ratio to a baseline token estimate.
    #[must_use]
    pub fn apply(&self, baseline_estimate: u64) -> u64 {
        let ratio = if self.ema_ratio.is_finite() {
            self.ema_ratio.clamp(0.5, 2.5)
        } else {
            1.0
        };
        ((baseline_estimate as f64) * ratio).ceil().max(1.0) as u64
    }
}

/// Pure byte + structural token estimator distinguishing ASCII prose (~4.0 B/tok),
/// dense JSON/code punctuation (~2.9 B/tok), and multi-byte UTF-8 / CJK (~1.7 B/tok).
pub struct TokenEstimator;

impl TokenEstimator {
    #[must_use]
    pub fn estimate_text(text: &str) -> u64 {
        if text.is_empty() {
            return 4;
        }
        let mut ascii_prose = 0u64;
        let mut ascii_punct = 0u64;
        let mut multibyte_bytes = 0u64;

        for ch in text.chars() {
            if ch.is_ascii() {
                if matches!(
                    ch,
                    '{' | '}'
                        | '['
                        | ']'
                        | ':'
                        | ','
                        | '"'
                        | '\''
                        | ';'
                        | '('
                        | ')'
                        | '<'
                        | '>'
                        | '='
                        | '/'
                        | '\\'
                ) {
                    ascii_punct += 1;
                } else {
                    ascii_prose += 1;
                }
            } else {
                multibyte_bytes += ch.len_utf8() as u64;
            }
        }

        // Weighted byte-per-token approximations: prose ~4.0, code/JSON punct ~2.8, CJK/UTF-8 ~1.7
        let weighted = (ascii_prose as f64) / 4.0
            + (ascii_punct as f64) / 2.8
            + (multibyte_bytes as f64) / 1.7;
        (weighted.ceil() as u64).saturating_add(4)
    }

    #[must_use]
    pub fn estimate_message(msg: &CompactionMessage) -> u64 {
        let content_toks = Self::estimate_text(&msg.content);
        let tc_toks = msg
            .tool_calls_json
            .as_deref()
            .map(Self::estimate_text)
            .unwrap_or(0);
        content_toks.saturating_add(tc_toks)
    }
}

/// Deterministic UTF-8 byte-aware approximate token estimator.
#[must_use]
pub fn estimate_tokens_approx(text: &str) -> u64 {
    TokenEstimator::estimate_text(text)
}

fn message_tokens(msg: &CompactionMessage) -> u64 {
    msg.estimated_tokens
        .unwrap_or_else(|| TokenEstimator::estimate_message(msg))
}

fn total_tokens(messages: &[CompactionMessage]) -> u64 {
    messages.iter().map(message_tokens).sum()
}

/// Metadata-only pinning guard: NEVER inspects untrusted message text for magic substrings.
fn is_protected_middle(msg: &CompactionMessage) -> bool {
    msg.pinned || msg.is_steering
}

fn utf8_safe_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars().take(max_chars) {
        out.push(match ch {
            '\n' | '\r' | '\t' => ' ',
            '"' => '\'',
            other => other,
        });
    }
    out
}

/// Plans deterministic, prefix-preserving staged context compaction.
#[must_use]
pub fn plan_context_compaction(
    messages: &[CompactionMessage],
    cfg: &CompactionConfig,
) -> CompactionPlan {
    plan_context_compaction_with_cache_state(messages, cfg, None)
}

/// Plans deterministic, prefix-preserving staged context compaction while honoring
/// upstream prompt-cache warmth: when `observed_cache_hit_ratio >= warm_cache_hit_ratio_threshold`
/// and prompt usage is below `warm_cache_defer_until_window_ratio`, defers middle-history
/// rewriting (`CompactionStage::None`) so the KV prefix stays byte-identical.
#[must_use]
pub fn plan_context_compaction_with_cache_state(
    messages: &[CompactionMessage],
    cfg: &CompactionConfig,
    observed_cache_hit_ratio: Option<f64>,
) -> CompactionPlan {
    let original_estimated_tokens = total_tokens(messages);

    // Invariant 1: Leading contiguous System / Developer / pinned prefix is frozen.
    let prefix_preserved_count = messages
        .iter()
        .take_while(|m| {
            matches!(m.role, CompactionRole::System | CompactionRole::Developer) || m.pinned
        })
        .count();

    // Invariant 2: Trailing recent turns + tool-call/tool-result pair integrity.
    let mut tail_start = messages
        .len()
        .saturating_sub(cfg.preserve_recent_turns)
        .max(prefix_preserved_count);

    while tail_start > prefix_preserved_count && messages[tail_start].role == CompactionRole::Tool {
        tail_start -= 1;
        if messages[tail_start].role == CompactionRole::Assistant
            && messages[tail_start].has_tool_calls
        {
            break;
        }
    }
    // Never leave leading Tool messages in the tail without their owning Assistant(has_tool_calls).
    while tail_start > prefix_preserved_count
        && messages
            .get(tail_start)
            .is_some_and(|m| m.role == CompactionRole::Tool)
    {
        tail_start -= 1;
    }

    let recent_preserved_count = messages.len().saturating_sub(tail_start);

    let window_tokens = cfg.context_window_tokens.max(1) as f64;
    let prompt_ratio = (original_estimated_tokens as f64) / window_tokens;
    let cache_is_warm = observed_cache_hit_ratio
        .is_some_and(|r| r.is_finite() && r >= cfg.warm_cache_hit_ratio_threshold && r <= 1.0);
    if cache_is_warm && prompt_ratio < cfg.warm_cache_defer_until_window_ratio {
        return CompactionPlan {
            stage: CompactionStage::None,
            original_estimated_tokens,
            compacted_estimated_tokens: original_estimated_tokens,
            tokens_saved: 0,
            offloaded_bytes: 0,
            prefix_preserved_count,
            recent_preserved_count,
            offload_spans: Vec::new(),
            compacted_messages: messages.to_vec(),
        };
    }

    let stage1_threshold = ((cfg.context_window_tokens as f64) * cfg.stage1_trigger_ratio).ceil();
    let stage1_trigger = if stage1_threshold.is_finite() && stage1_threshold >= 0.0 {
        stage1_threshold as u64
    } else {
        u64::MAX
    };

    if original_estimated_tokens < stage1_trigger || tail_start <= prefix_preserved_count {
        return CompactionPlan {
            stage: CompactionStage::None,
            original_estimated_tokens,
            compacted_estimated_tokens: original_estimated_tokens,
            tokens_saved: 0,
            offloaded_bytes: 0,
            prefix_preserved_count,
            recent_preserved_count,
            offload_spans: Vec::new(),
            compacted_messages: messages.to_vec(),
        };
    }

    let mut working = messages.to_vec();
    let mut offload_spans: Vec<OffloadSpan> = Vec::new();
    let mut offloaded_bytes = 0usize;
    let mut masked_indices: BTreeSet<usize> = BTreeSet::new();

    // Stage 1: Reversible observation masking for bulky middle messages.
    for (pos, msg) in working
        .iter_mut()
        .enumerate()
        .take(tail_start)
        .skip(prefix_preserved_count)
    {
        if is_protected_middle(msg) {
            continue;
        }
        let eligible_role = msg.role == CompactionRole::Tool
            || (msg.role != CompactionRole::System && msg.content.len() >= cfg.min_mask_bytes);
        if !eligible_role || msg.content.len() < cfg.min_mask_bytes {
            continue;
        }

        let raw_payload_utf8 = msg.content.clone();
        let byte_len = raw_payload_utf8.len();
        let content_digest = ContentDigest::new(sha256_hex(raw_payload_utf8.as_bytes()))
            .expect("sha256_hex always returns 64-char hex");
        let preview = utf8_safe_preview(&raw_payload_utf8, cfg.preview_chars);
        let replacement_text = format!(
            "[ORBIT archived observation: orbit://artifact/{} ({byte_len} bytes). Preview: \"{preview}\". Use read_artifact_slice to inspect full content.]",
            content_digest.as_str()
        );
        let old_tokens = message_tokens(msg);
        let content_tokens = estimate_tokens_approx(&msg.content);
        let non_content_tokens = old_tokens.saturating_sub(content_tokens);
        let new_tokens =
            estimate_tokens_approx(&replacement_text).saturating_add(non_content_tokens);
        if new_tokens >= old_tokens {
            continue;
        }

        msg.content = replacement_text.clone();
        msg.estimated_tokens = Some(new_tokens);
        offloaded_bytes = offloaded_bytes.saturating_add(byte_len);
        masked_indices.insert(pos);
        offload_spans.push(OffloadSpan {
            span_id: format!("span-s1-{}", msg.index),
            message_indices: vec![msg.index],
            content_digest,
            raw_payload_utf8,
            byte_len,
            replacement_text,
        });
    }

    let post_s1_tokens = total_tokens(&working);
    let stage2_threshold = ((cfg.context_window_tokens as f64) * cfg.stage2_trigger_ratio).ceil();
    let stage2_trigger = if stage2_threshold.is_finite() && stage2_threshold >= 0.0 {
        stage2_threshold as u64
    } else {
        u64::MAX
    };

    if post_s1_tokens <= stage2_trigger {
        let stage = if offload_spans.is_empty() {
            CompactionStage::None
        } else {
            CompactionStage::Stage1ObservationMasking
        };
        return CompactionPlan {
            stage,
            original_estimated_tokens,
            compacted_estimated_tokens: post_s1_tokens,
            tokens_saved: original_estimated_tokens.saturating_sub(post_s1_tokens),
            offloaded_bytes,
            prefix_preserved_count,
            recent_preserved_count,
            offload_spans,
            compacted_messages: working,
        };
    }

    // Stage 2: Structured working-state rollup over atomic spans so
    // [Assistant(has_tool_calls), Tool...] pairs are never orphaned or reordered.
    let middle = &working[prefix_preserved_count..tail_start];
    let mut spans: Vec<(usize, usize, bool)> = Vec::new();
    let mut i = 0usize;
    while i < middle.len() {
        let start = i;
        let mut protected = is_protected_middle(&middle[i]);
        if middle[i].role == CompactionRole::Assistant && middle[i].has_tool_calls {
            i += 1;
            while i < middle.len() && middle[i].role == CompactionRole::Tool {
                if is_protected_middle(&middle[i]) {
                    protected = true;
                }
                i += 1;
            }
        } else {
            i += 1;
        }
        spans.push((start, i, protected));
    }

    let mut foldable: Vec<CompactionMessage> = Vec::new();
    let mut span_is_foldable: Vec<bool> = Vec::with_capacity(spans.len());
    for &(s, e, protected) in &spans {
        if protected {
            span_is_foldable.push(false);
        } else {
            span_is_foldable.push(true);
            foldable.extend_from_slice(&middle[s..e]);
        }
    }

    if foldable.len() <= 1 && offload_spans.is_empty() {
        return CompactionPlan {
            stage: CompactionStage::None,
            original_estimated_tokens,
            compacted_estimated_tokens: post_s1_tokens,
            tokens_saved: original_estimated_tokens.saturating_sub(post_s1_tokens),
            offloaded_bytes,
            prefix_preserved_count,
            recent_preserved_count,
            offload_spans,
            compacted_messages: working,
        };
    }

    if !foldable.is_empty() {
        let first_idx = foldable.first().map_or(0, |m| m.index);
        let last_idx = foldable.last().map_or(0, |m| m.index);
        let foldable_tokens: u64 = foldable.iter().map(message_tokens).sum();

        let mut user_cnt = 0usize;
        let mut assistant_cnt = 0usize;
        let mut tool_cnt = 0usize;
        let mut tool_calls_touched = 0usize;
        let mut error_lines: Vec<String> = Vec::new();
        let mut artifact_handles: Vec<String> = Vec::new();

        for m in &foldable {
            match m.role {
                CompactionRole::User => user_cnt += 1,
                CompactionRole::Assistant => assistant_cnt += 1,
                CompactionRole::Tool => tool_cnt += 1,
                CompactionRole::System | CompactionRole::Developer => {}
            }
            if m.has_tool_calls {
                tool_calls_touched += 1;
            }
            if let Some(ref tid) = m.tool_call_id {
                if artifact_handles.len() < 6 {
                    artifact_handles.push(tid.clone());
                }
            }
            for line in m.content.lines() {
                let lower = line.to_ascii_lowercase();
                if (lower.contains("error") || lower.contains("failed")) && error_lines.len() < 4 {
                    error_lines.push(utf8_safe_preview(line.trim(), 120));
                }
            }
        }

        let raw_payload_utf8 =
            serde_json::to_string(&foldable).unwrap_or_else(|_| String::from("[]"));
        let byte_len = raw_payload_utf8.len();
        let content_digest = ContentDigest::new(sha256_hex(raw_payload_utf8.as_bytes()))
            .expect("sha256_hex always returns 64-char hex");
        let errors_summary = if error_lines.is_empty() {
            "none".to_string()
        } else {
            error_lines.join(" | ")
        };
        let handles_summary = if artifact_handles.is_empty() {
            "none".to_string()
        } else {
            artifact_handles.join(", ")
        };

        let replacement_text = format!(
            "[ORBIT compacted turns {first_idx}..{last_idx} — archive: orbit://artifact/{} ({byte_len} bytes)]\n\
             Roles: user={user_cnt}, assistant={assistant_cnt}, tool={tool_cnt}, tool_call_turns={tool_calls_touched}\n\
             Tool IDs: {handles_summary}\n\
             Errors: {errors_summary}",
            content_digest.as_str()
        );
        let rollup_tokens = estimate_tokens_approx(&replacement_text);

        if rollup_tokens < foldable_tokens {
            let indices: Vec<usize> = foldable.iter().map(|m| m.index).collect();
            let rollup_msg = CompactionMessage {
                index: first_idx,
                role: CompactionRole::Assistant,
                content: replacement_text.clone(),
                tool_call_id: None,
                has_tool_calls: false,
                tool_calls_json: None,
                pinned: false,
                is_steering: false,
                estimated_tokens: Some(rollup_tokens),
            };
            offloaded_bytes = offloaded_bytes.saturating_add(byte_len);
            offload_spans.push(OffloadSpan {
                span_id: format!("span-s2-{first_idx}-{last_idx}"),
                message_indices: indices,
                content_digest,
                raw_payload_utf8,
                byte_len,
                replacement_text,
            });

            // Preserve chronological order: emit rollup at the position of the first folded span
            // and keep every protected atomic span in its exact original order.
            let mut final_msgs = Vec::with_capacity(
                prefix_preserved_count + 1 + middle.len() + recent_preserved_count,
            );
            final_msgs.extend_from_slice(&working[..prefix_preserved_count]);
            let mut emitted_rollup = false;
            for ((s, e, _), is_fold) in spans.iter().zip(span_is_foldable.iter()) {
                if *is_fold {
                    if !emitted_rollup {
                        final_msgs.push(rollup_msg.clone());
                        emitted_rollup = true;
                    }
                } else {
                    final_msgs.extend_from_slice(&middle[*s..*e]);
                }
            }
            final_msgs.extend_from_slice(&working[tail_start..]);
            working = final_msgs;
        }
    }

    let compacted_estimated_tokens = total_tokens(&working);
    let stage = if offload_spans
        .iter()
        .any(|s| s.span_id.starts_with("span-s2-"))
    {
        CompactionStage::Stage2StructuredRollup
    } else if !offload_spans.is_empty() {
        CompactionStage::Stage1ObservationMasking
    } else {
        CompactionStage::None
    };

    CompactionPlan {
        stage,
        original_estimated_tokens,
        compacted_estimated_tokens,
        tokens_saved: original_estimated_tokens.saturating_sub(compacted_estimated_tokens),
        offloaded_bytes,
        prefix_preserved_count,
        recent_preserved_count,
        offload_spans,
        compacted_messages: working,
    }
}
