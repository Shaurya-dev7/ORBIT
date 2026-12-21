//! Pure progress-aware velocity loop watchdog, semantic loop detector,
//! grace-window guard, and Cadence graduated self-healing engine (`orbit-core`, zero I/O).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::context_builder::sha256_hex;
use crate::ids::ContentDigest;

/// Distinguishes provider-reported usage from kernel fallback estimates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    Measured,
    Estimated,
}

/// Operation kind tracked by the velocity watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogOperationKind {
    Llm,
    Tool,
}

/// Spiral pattern detected by the progress-aware velocity watchdog and semantic loop detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpiralPattern {
    IdenticalConsecutive,
    OscillatingLoop,
    ZeroProgressStall,
    RepeatingErrorCycle,
    ProgressFreeMonologue,
    ContextOrTruncationThrash,
}

/// Tunable thresholds for the progress-aware velocity watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogConfig {
    pub max_identical_calls: u32,
    pub max_stall_calls_without_progress: u32,
    pub max_stall_spend_nano_usd: u64,
    pub max_oscillating_cycle_repeats: u32,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            max_identical_calls: 3,
            max_stall_calls_without_progress: 12,
            max_stall_spend_nano_usd: 500_000_000,
            max_oscillating_cycle_repeats: 2,
        }
    }
}

/// Structural + exact fingerprint of a single LLM or tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallFingerprint {
    pub operation_kind: WatchdogOperationKind,
    pub target_name: String,
    pub request_digest: ContentDigest,
    pub structural_key: String,
}

/// Verdict returned by [`TaskWatchdogState::evaluate_call`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum WatchdogVerdict {
    Allow,
    PauseForInspection {
        pattern: SpiralPattern,
        detail: String,
        calls_since_progress: u32,
        spend_since_progress_nano_usd: u64,
    },
}

/// Structured observation fed into the semantic loop detector & self-healing engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrajectoryObservation {
    pub call_kind: WatchdogOperationKind,
    pub target: String,
    pub provider: Option<String>,
    pub structural_key: String,
    pub content_digest: String,
    pub normalized_action_sig: Option<String>,
    pub normalized_error_sig: Option<String>,
    pub had_tool_calls: bool,
    pub truncated_or_context_overflow: bool,
    pub current_max_tokens: Option<u32>,
    #[serde(default)]
    pub normalized_text: Option<String>,
    #[serde(default)]
    pub state_digest: Option<String>,
}

/// Policy configuration for Cadence adaptive inspection and 4-tier graduated self-healing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SelfHealingConfig {
    pub enabled: bool,
    pub grace_error_steps: u32,
    pub monologue_threshold: u32,
    pub truncation_threshold: u32,
    pub max_tier1_nudges: u32,
    pub suppress_signature_ttl_turns: u32,
    pub enable_truncation_boost: bool,
    pub enable_cross_provider_escalation: bool,
    pub max_total_interventions: u32,
    pub identical_content_threshold: u32,
    pub cadence_base_interval: u32,
    pub cadence_growth_step: u32,
    pub cadence_max_interval: u32,
    #[serde(default = "default_fuzzy_similarity_threshold")]
    pub fuzzy_similarity_threshold: f64,
    #[serde(default = "default_state_stall_turns")]
    pub state_stall_turns: usize,
}

const fn default_fuzzy_similarity_threshold() -> f64 {
    0.85
}

const fn default_state_stall_turns() -> usize {
    4
}

impl Default for SelfHealingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            grace_error_steps: 2,
            monologue_threshold: 3,
            truncation_threshold: 2,
            max_tier1_nudges: 1,
            suppress_signature_ttl_turns: 2,
            enable_truncation_boost: true,
            enable_cross_provider_escalation: true,
            max_total_interventions: 3,
            identical_content_threshold: 3,
            cadence_base_interval: 2,
            cadence_growth_step: 2,
            cadence_max_interval: 8,
            fuzzy_similarity_threshold: default_fuzzy_similarity_threshold(),
            state_stall_turns: default_state_stall_turns(),
        }
    }
}

/// Graduated self-healing intervention emitted by [`TaskWatchdogState::evaluate_observation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoopIntervention {
    None,
    InjectSteeringNudge {
        pattern: SpiralPattern,
        tier: u8,
        directive: String,
    },
    SuppressSignatureAndNudge {
        pattern: SpiralPattern,
        tier: u8,
        blocked_signature: String,
        ttl_turns: u32,
        directive: String,
    },
    AutoBoostMaxTokens {
        pattern: SpiralPattern,
        tier: u8,
        suggested_max_tokens: u32,
        directive: String,
    },
    CrossProviderFreshEyes {
        pattern: SpiralPattern,
        tier: u8,
        exclude_provider: String,
        directive: String,
    },
    PauseTask {
        pattern: SpiralPattern,
        tier: u8,
        reason: String,
    },
}

/// Per-task deterministic watchdog and graduated self-healing state.
#[derive(Debug, Clone)]
pub struct TaskWatchdogState {
    recent: Vec<CallFingerprint>,
    consecutive_identical: u32,
    calls_since_progress: u32,
    spend_since_progress_nano_usd: u64,
    // Phase 1.1 semantic loop & graduated healing state
    recent_observations: Vec<(String, String)>,
    consecutive_same_content: u32,
    recent_normalized_texts: Vec<String>,
    consecutive_fuzzy_similar: u32,
    last_state_digest: Option<String>,
    consecutive_state_stall: usize,
    last_error_sig: Option<String>,
    consecutive_same_error: u32,
    consecutive_monologue_turns: u32,
    consecutive_truncations: u32,
    suppressed_signatures: BTreeMap<String, u32>,
    tier1_nudges_issued: u32,
    tier2_applied: bool,
    tier3_applied: bool,
    total_interventions: u32,
    had_active_healing: bool,
    cadence_interval: u32,
}

impl Default for TaskWatchdogState {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            consecutive_identical: 0,
            calls_since_progress: 0,
            spend_since_progress_nano_usd: 0,
            recent_observations: Vec::new(),
            consecutive_same_content: 0,
            recent_normalized_texts: Vec::new(),
            consecutive_fuzzy_similar: 0,
            last_state_digest: None,
            consecutive_state_stall: 0,
            last_error_sig: None,
            consecutive_same_error: 0,
            consecutive_monologue_turns: 0,
            consecutive_truncations: 0,
            suppressed_signatures: BTreeMap::new(),
            tier1_nudges_issued: 0,
            tier2_applied: false,
            tier3_applied: false,
            total_interventions: 0,
            had_active_healing: false,
            cadence_interval: SelfHealingConfig::default().cadence_base_interval,
        }
    }
}

impl TaskWatchdogState {
    /// Resets stall counters when a task commits durable forward progress
    /// (e.g., a new `Step` checkpoint or distinct artifact/output).
    pub fn record_progress(&mut self) {
        self.recent.clear();
        self.consecutive_identical = 0;
        self.calls_since_progress = 0;
        self.spend_since_progress_nano_usd = 0;
        self.recent_observations.clear();
        self.consecutive_same_content = 0;
        self.recent_normalized_texts.clear();
        self.consecutive_fuzzy_similar = 0;
        self.last_state_digest = None;
        self.consecutive_state_stall = 0;
        self.last_error_sig = None;
        self.consecutive_same_error = 0;
        self.consecutive_monologue_turns = 0;
        self.consecutive_truncations = 0;
        self.suppressed_signatures.clear();
        self.tier1_nudges_issued = 0;
        self.tier2_applied = false;
        self.tier3_applied = false;
    }

    /// Evaluates a call against identical-repeat, oscillating-loop, and zero-progress stall rules.
    pub fn evaluate_call(
        &mut self,
        cfg: &WatchdogConfig,
        fp: CallFingerprint,
        estimated_spend_nano_usd: u64,
    ) -> WatchdogVerdict {
        if self
            .recent
            .last()
            .is_some_and(|prev| prev.request_digest == fp.request_digest)
        {
            self.consecutive_identical += 1;
        } else {
            self.consecutive_identical = 1;
        }

        self.calls_since_progress += 1;
        self.spend_since_progress_nano_usd = self
            .spend_since_progress_nano_usd
            .saturating_add(estimated_spend_nano_usd);

        self.recent.push(fp.clone());
        if self.recent.len() > 24 {
            let drain = self.recent.len() - 24;
            self.recent.drain(..drain);
        }

        // 1. Exact identical consecutive calls
        if self.consecutive_identical > cfg.max_identical_calls.max(1) {
            return WatchdogVerdict::PauseForInspection {
                pattern: SpiralPattern::IdenticalConsecutive,
                detail: format!(
                    "repeated identical call to '{}' {} times without progress",
                    fp.target_name, self.consecutive_identical
                ),
                calls_since_progress: self.calls_since_progress,
                spend_since_progress_nano_usd: self.spend_since_progress_nano_usd,
            };
        }

        // 2. Oscillating / rephrased ping-pong loop (period 2..=4 on structural_key)
        let min_repeats = cfg.max_oscillating_cycle_repeats.max(2) as usize;
        for period in 2..=4usize {
            let needed = period * min_repeats;
            if self.recent.len() >= needed {
                let tail = &self.recent[self.recent.len() - needed..];
                let first_cycle = &tail[..period];
                let has_distinct = first_cycle
                    .iter()
                    .any(|c| c.structural_key != first_cycle[0].structural_key);
                let all_match = has_distinct
                    && tail.chunks_exact(period).all(|chunk| {
                        chunk
                            .iter()
                            .zip(first_cycle.iter())
                            .all(|(a, b)| a.structural_key == b.structural_key)
                    });
                if all_match {
                    let cycle_desc: Vec<&str> = first_cycle
                        .iter()
                        .map(|c| c.structural_key.as_str())
                        .collect();
                    return WatchdogVerdict::PauseForInspection {
                        pattern: SpiralPattern::OscillatingLoop,
                        detail: format!(
                            "oscillating loop [{}] repeated {} times without progress",
                            cycle_desc.join(" -> "),
                            min_repeats
                        ),
                        calls_since_progress: self.calls_since_progress,
                        spend_since_progress_nano_usd: self.spend_since_progress_nano_usd,
                    };
                }
            }
        }

        // 3. Zero-progress call or spend stall
        if self.calls_since_progress > cfg.max_stall_calls_without_progress
            || self.spend_since_progress_nano_usd > cfg.max_stall_spend_nano_usd
        {
            return WatchdogVerdict::PauseForInspection {
                pattern: SpiralPattern::ZeroProgressStall,
                detail: format!(
                    "{} calls and {} nano_usd spent since last durable progress",
                    self.calls_since_progress, self.spend_since_progress_nano_usd
                ),
                calls_since_progress: self.calls_since_progress,
                spend_since_progress_nano_usd: self.spend_since_progress_nano_usd,
            };
        }

        WatchdogVerdict::Allow
    }

    /// Adds settled spend delta since last progress (when actual differs from estimate).
    pub fn record_settled_spend(&mut self, actual_nano_usd: u64, estimated_nano_usd: u64) {
        if actual_nano_usd >= estimated_nano_usd {
            self.spend_since_progress_nano_usd = self
                .spend_since_progress_nano_usd
                .saturating_add(actual_nano_usd - estimated_nano_usd);
        } else {
            self.spend_since_progress_nano_usd = self
                .spend_since_progress_nano_usd
                .saturating_sub(estimated_nano_usd - actual_nano_usd);
        }
    }

    /// Evaluates a structured trajectory observation with grace-window protection and
    /// 4-tier graduated self-healing escalation.
    pub fn evaluate_observation(
        &mut self,
        obs: TrajectoryObservation,
        healing: &SelfHealingConfig,
    ) -> LoopIntervention {
        if !healing.enabled {
            return LoopIntervention::None;
        }

        // Decrement pre-existing suppression TTLs on subsequent turns.
        self.tick_suppressions(obs.normalized_action_sig.as_deref());

        if !obs.content_digest.is_empty()
            && self
                .recent_observations
                .last()
                .is_some_and(|(_, prev_digest)| prev_digest == &obs.content_digest)
        {
            self.consecutive_same_content += 1;
        } else {
            self.consecutive_same_content = 1;
        }

        self.recent_observations
            .push((obs.structural_key.clone(), obs.content_digest.clone()));
        if self.recent_observations.len() > 24 {
            let drain = self.recent_observations.len() - 24;
            self.recent_observations.drain(..drain);
        }

        if let Some(txt) = obs.normalized_text.as_ref().filter(|s| !s.is_empty()) {
            let curr = normalize_semantic_text(txt);
            if let Some(prev) = self.recent_normalized_texts.last() {
                let trigram_sim = trigram_jaccard_similarity(prev, &curr);
                let simhash_sim = simhash_similarity(simhash64(prev), simhash64(&curr));
                let combined = trigram_sim.max(simhash_sim);
                if combined >= healing.fuzzy_similarity_threshold {
                    self.consecutive_fuzzy_similar += 1;
                } else {
                    self.consecutive_fuzzy_similar = 1;
                }
            } else {
                self.consecutive_fuzzy_similar = 1;
            }
            self.recent_normalized_texts.push(curr);
            if self.recent_normalized_texts.len() > 24 {
                let drain = self.recent_normalized_texts.len() - 24;
                self.recent_normalized_texts.drain(..drain);
            }
        } else {
            self.consecutive_fuzzy_similar = 0;
        }

        if let Some(digest) = obs.state_digest.as_ref().filter(|s| !s.is_empty()) {
            if self.last_state_digest.as_deref() == Some(digest.as_str()) {
                self.consecutive_state_stall += 1;
            } else {
                self.last_state_digest = Some(digest.clone());
                self.consecutive_state_stall = 1;
            }
        } else {
            self.last_state_digest = None;
            self.consecutive_state_stall = 0;
        }

        if let Some(err) = obs.normalized_error_sig.as_ref().filter(|s| !s.is_empty()) {
            if self.last_error_sig.as_deref() == Some(err.as_str()) {
                self.consecutive_same_error += 1;
            } else {
                self.last_error_sig = Some(err.clone());
                self.consecutive_same_error = 1;
            }
        } else {
            self.last_error_sig = None;
            self.consecutive_same_error = 0;
        }

        if obs.call_kind == WatchdogOperationKind::Llm && !obs.had_tool_calls {
            self.consecutive_monologue_turns += 1;
        } else {
            self.consecutive_monologue_turns = 0;
        }

        if obs.truncated_or_context_overflow {
            self.consecutive_truncations += 1;
        } else {
            self.consecutive_truncations = 0;
        }

        let detected = self.detect_stuck_pattern(healing);
        let Some(pattern) = detected else {
            return LoopIntervention::None;
        };

        // Immediately tighten Cadence inspection interval on any detected anomaly.
        self.cadence_interval = healing.cadence_base_interval.max(1);

        if self.total_interventions >= healing.max_total_interventions {
            return LoopIntervention::PauseTask {
                pattern,
                tier: 4,
                reason: format!(
                    "exhausted {} self-healing interventions for {:?} on '{}'",
                    healing.max_total_interventions, pattern, obs.target
                ),
            };
        }

        if pattern == SpiralPattern::ContextOrTruncationThrash
            && healing.enable_truncation_boost
            && !self.tier2_applied
        {
            let base = obs.current_max_tokens.unwrap_or(2048);
            let suggested_max_tokens = base.saturating_mul(2).min(16_384);
            self.tier2_applied = true;
            self.total_interventions += 1;
            self.had_active_healing = true;
            return LoopIntervention::AutoBoostMaxTokens {
                pattern,
                tier: 2,
                suggested_max_tokens,
                directive: format!(
                    "<system-reminder>Output on '{}' hit truncation/context limits repeatedly. \
                     max_tokens has been raised to {}. Produce a concise, complete response or split into smaller steps.</system-reminder>",
                    obs.target, suggested_max_tokens
                ),
            };
        }

        if self.tier1_nudges_issued < healing.max_tier1_nudges {
            self.tier1_nudges_issued += 1;
            self.total_interventions += 1;
            self.had_active_healing = true;
            return LoopIntervention::InjectSteeringNudge {
                pattern,
                tier: 1,
                directive: format!(
                    "<system-reminder>Loop detected ({:?}) targeting '{}'. \
                     Do not repeat the same arguments or approach; choose a different tool, inspect inputs, or pivot strategy.</system-reminder>",
                    pattern, obs.target
                ),
            };
        }

        if !self.tier2_applied {
            let blocked_signature = obs
                .normalized_action_sig
                .clone()
                .unwrap_or_else(|| format!("{}::{}", obs.target, obs.structural_key));
            let ttl_turns = healing.suppress_signature_ttl_turns.max(1);
            self.suppressed_signatures
                .insert(blocked_signature.clone(), ttl_turns);
            self.tier2_applied = true;
            self.total_interventions += 1;
            self.had_active_healing = true;
            return LoopIntervention::SuppressSignatureAndNudge {
                pattern,
                tier: 2,
                blocked_signature,
                ttl_turns,
                directive: format!(
                    "<system-reminder>The repeated call signature for '{}' is temporarily blocked for {} turns. \
                     Try a distinct tool or modified parameters.</system-reminder>",
                    obs.target, ttl_turns
                ),
            };
        }

        if healing.enable_cross_provider_escalation && !self.tier3_applied {
            if let Some(exclude_provider) = obs.provider.clone().filter(|p| !p.is_empty()) {
                self.tier3_applied = true;
                self.total_interventions += 1;
                self.had_active_healing = true;
                return LoopIntervention::CrossProviderFreshEyes {
                    pattern,
                    tier: 3,
                    exclude_provider: exclude_provider.clone(),
                    directive: format!(
                        "<system-reminder>Escalating to a different provider (excluding '{}') for a fresh diagnostic turn after repeated {:?} on '{}'.</system-reminder>",
                        exclude_provider, pattern, obs.target
                    ),
                };
            }
        }

        LoopIntervention::PauseTask {
            pattern,
            tier: 4,
            reason: format!(
                "self-healing tiers exhausted for {:?} on '{}'",
                pattern, obs.target
            ),
        }
    }

    /// Returns true if the given normalized signature is currently suppressed.
    pub fn is_signature_suppressed(&self, sig: &str) -> bool {
        self.suppressed_signatures
            .get(sig)
            .is_some_and(|ttl| *ttl > 0)
    }

    /// Marks durable forward progress, clears loop/suppression state, relaxes Cadence interval,
    /// and returns `true` iff an active self-healing intervention preceded this progress.
    pub fn mark_progress_and_check_recovery(&mut self) -> bool {
        self.mark_progress_with_config(&SelfHealingConfig::default())
    }

    /// Config-aware version of [`TaskWatchdogState::mark_progress_and_check_recovery`].
    pub fn mark_progress_with_config(&mut self, cfg: &SelfHealingConfig) -> bool {
        self.record_progress();

        let base = cfg.cadence_base_interval.max(1);
        let max = cfg.cadence_max_interval.max(base);
        let next = self
            .cadence_interval
            .max(base)
            .saturating_add(cfg.cadence_growth_step);
        self.cadence_interval = next.min(max);

        let recovered = self.had_active_healing;
        self.had_active_healing = false;
        recovered
    }

    /// Current Cadence adaptive inspection interval.
    pub fn active_cadence_interval(&self) -> u32 {
        self.cadence_interval
    }

    /// Total self-healing interventions issued for this task.
    pub fn total_interventions(&self) -> u32 {
        self.total_interventions
    }

    fn tick_suppressions(&mut self, current_sig: Option<&str>) {
        let mut expired = Vec::new();
        for (sig, ttl) in &mut self.suppressed_signatures {
            if current_sig == Some(sig.as_str()) {
                continue;
            }
            if *ttl <= 1 {
                expired.push(sig.clone());
            } else {
                *ttl -= 1;
            }
        }
        for sig in expired {
            self.suppressed_signatures.remove(&sig);
        }
    }

    fn detect_stuck_pattern(&self, healing: &SelfHealingConfig) -> Option<SpiralPattern> {
        if self.consecutive_truncations >= healing.truncation_threshold.max(1) {
            return Some(SpiralPattern::ContextOrTruncationThrash);
        }
        if self.consecutive_same_error > healing.grace_error_steps {
            return Some(SpiralPattern::RepeatingErrorCycle);
        }
        if self.consecutive_same_content >= healing.identical_content_threshold.max(1)
            || self.consecutive_fuzzy_similar >= healing.identical_content_threshold.max(1)
        {
            return Some(SpiralPattern::IdenticalConsecutive);
        }
        if self.consecutive_state_stall >= healing.state_stall_turns.max(1) {
            return Some(SpiralPattern::ProgressFreeMonologue);
        }
        // Period 2..=4 oscillating loop over structural_key with >= 2 cycle repeats.
        for period in 2..=4usize {
            let needed = period * 2;
            if self.recent_observations.len() >= needed {
                let tail = &self.recent_observations[self.recent_observations.len() - needed..];
                let first_cycle = &tail[..period];
                let has_distinct = first_cycle.iter().any(|(k, _)| k != &first_cycle[0].0);
                let all_match = has_distinct
                    && tail.chunks_exact(period).all(|chunk| {
                        chunk
                            .iter()
                            .zip(first_cycle.iter())
                            .all(|(a, b)| a.0 == b.0)
                    });
                if all_match {
                    return Some(SpiralPattern::OscillatingLoop);
                }
            }
        }
        if self.consecutive_monologue_turns >= healing.monologue_threshold.max(1) {
            return Some(SpiralPattern::ProgressFreeMonologue);
        }
        None
    }
}

/// Character 3-gram Jaccard similarity in `[0.0, 1.0]`.
#[must_use]
pub fn trigram_jaccard_similarity(a: &str, b: &str) -> f64 {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    if ca.is_empty() && cb.is_empty() {
        return 1.0;
    }
    if ca.len() < 3 || cb.len() < 3 {
        return if a == b { 1.0 } else { 0.0 };
    }
    let set_a: BTreeSet<[char; 3]> = ca.windows(3).map(|w| [w[0], w[1], w[2]]).collect();
    let set_b: BTreeSet<[char; 3]> = cb.windows(3).map(|w| [w[0], w[1], w[2]]).collect();
    let intersection = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    if union == 0 {
        0.0
    } else {
        (intersection as f64) / (union as f64)
    }
}

/// 64-bit SimHash over character 3-gram shingles (with token fallback for short inputs).
#[must_use]
pub fn simhash64(text: &str) -> u64 {
    let mut weights = [0i32; 64];
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= 3 {
        for w in chars.windows(3) {
            let mut buf = [0u8; 12];
            let mut len = 0usize;
            for &ch in w {
                let encoded = ch.to_ascii_lowercase().encode_utf8(&mut buf[len..]);
                len += encoded.len();
            }
            add_simhash_token(&mut weights, &buf[..len], 1);
        }
    } else {
        for raw in text.split(|c: char| !c.is_alphanumeric()) {
            let tok = raw.to_ascii_lowercase();
            if !tok.is_empty() {
                add_simhash_token(&mut weights, tok.as_bytes(), 1);
            }
        }
    }
    let mut hash = 0u64;
    for (bit, &w) in weights.iter().enumerate() {
        if w >= 0 {
            hash |= 1u64 << bit;
        }
    }
    hash
}

fn add_simhash_token(weights: &mut [i32; 64], bytes: &[u8], weight: i32) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for (bit, slot) in weights.iter_mut().enumerate() {
        if (h >> bit) & 1 == 1 {
            *slot += weight;
        } else {
            *slot -= weight;
        }
    }
}

/// Similarity in `[0.0, 1.0]` derived from Hamming distance between two 64-bit SimHashes.
#[must_use]
pub fn simhash_similarity(a: u64, b: u64) -> f64 {
    1.0 - (f64::from((a ^ b).count_ones()) / 64.0)
}

/// Normalizes text by lowercasing ASCII, collapsing whitespace, and replacing volatile runtime
/// noise (UUIDs, ISO-8601 timestamps, ephemeral request/call IDs, timings, line numbers).
pub fn normalize_semantic_text(input: &str) -> String {
    let lowered = input.to_ascii_lowercase();
    let bytes = lowered.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            i += 1;
            continue;
        }

        // 1. UUID: 8-4-4-4-12 hex
        if let Some(len) = match_uuid(&bytes[i..]) {
            out.push_str("<uuid>");
            i += len;
            continue;
        }

        // 2. ISO-8601 timestamp: YYYY-MM-DDTHH:MM:SS...
        if let Some(len) = match_iso_timestamp(&bytes[i..]) {
            out.push_str("<ts>");
            i += len;
            continue;
        }

        // 3. Ephemeral IDs: req_..., call_..., chatcmpl-..., msg_...
        if let Some(len) = match_ephemeral_id(&bytes[i..]) {
            out.push_str("<id>");
            i += len;
            continue;
        }

        // 4. "line <digits>"
        if bytes[i..].starts_with(b"line ") && at_word_start(bytes, i) {
            let after = &bytes[i + 5..];
            let digits = count_digits(after);
            if digits > 0 && at_word_end(after, digits) {
                out.push_str("line <n>");
                i += 5 + digits;
                continue;
            }
        }

        // 5. Timings: <num>ms or <num>s
        if bytes[i].is_ascii_digit() && at_word_start(bytes, i) {
            if let Some((len, unit)) = match_timing(&bytes[i..]) {
                out.push_str(unit);
                i += len;
                continue;
            }
        }

        let ch = lowered[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Computes a deterministic 64-char SHA-256 hex digest over normalized `(label, args_or_payload, outcome_or_error)`.
pub fn semantic_signature(label: &str, args_or_payload: &str, outcome_or_error: &str) -> String {
    let norm_label = normalize_semantic_text(label);
    let norm_args = normalize_semantic_text(args_or_payload);
    let norm_outcome = normalize_semantic_text(outcome_or_error);
    let mut buf =
        String::with_capacity(norm_label.len() + norm_args.len() + norm_outcome.len() + 2);
    buf.push_str(&norm_label);
    buf.push('\0');
    buf.push_str(&norm_args);
    buf.push('\0');
    buf.push_str(&norm_outcome);
    sha256_hex(buf.as_bytes())
}

fn at_word_start(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || (!bytes[idx - 1].is_ascii_alphanumeric() && bytes[idx - 1] != b'_')
}

fn at_word_end(slice: &[u8], len: usize) -> bool {
    len >= slice.len() || (!slice[len].is_ascii_alphanumeric() && slice[len] != b'_')
}

fn count_digits(s: &[u8]) -> usize {
    s.iter().take_while(|b| b.is_ascii_digit()).count()
}

fn match_uuid(s: &[u8]) -> Option<usize> {
    if s.len() < 36 {
        return None;
    }
    let hyp_positions = [8, 13, 18, 23];
    for (idx, &b) in s.iter().take(36).enumerate() {
        if hyp_positions.contains(&idx) {
            if b != b'-' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    at_word_end(s, 36).then_some(36)
}

fn match_iso_timestamp(s: &[u8]) -> Option<usize> {
    // YYYY-MM-DDtHH:MM:SS (minimum 19 bytes)
    if s.len() < 19 {
        return None;
    }
    if !(s[0..4].iter().all(|b| b.is_ascii_digit())
        && s[4] == b'-'
        && s[5..7].iter().all(|b| b.is_ascii_digit())
        && s[7] == b'-'
        && s[8..10].iter().all(|b| b.is_ascii_digit())
        && s[10] == b't'
        && s[11..13].iter().all(|b| b.is_ascii_digit())
        && s[13] == b':'
        && s[14..16].iter().all(|b| b.is_ascii_digit())
        && s[16] == b':'
        && s[17..19].iter().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut len = 19;
    if len < s.len() && s[len] == b'.' {
        len += 1;
        len += count_digits(&s[len..]);
    }
    if len < s.len() && s[len] == b'z' {
        len += 1;
    } else if len + 6 <= s.len()
        && (s[len] == b'+' || s[len] == b'-')
        && s[len + 1..len + 3].iter().all(|b| b.is_ascii_digit())
        && s[len + 3] == b':'
        && s[len + 4..len + 6].iter().all(|b| b.is_ascii_digit())
    {
        len += 6;
    }
    Some(len)
}

fn match_ephemeral_id(s: &[u8]) -> Option<usize> {
    const PREFIXES: [&[u8]; 4] = [b"req_", b"call_", b"chatcmpl-", b"msg_"];
    for prefix in PREFIXES {
        if s.starts_with(prefix) {
            let mut len = prefix.len();
            let extra = s[len..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-')
                .count();
            if extra > 0 {
                len += extra;
                return Some(len);
            }
        }
    }
    None
}

fn match_timing(s: &[u8]) -> Option<(usize, &'static str)> {
    let int_digits = count_digits(s);
    if int_digits == 0 {
        return None;
    }
    let mut len = int_digits;
    if len < s.len() && s[len] == b'.' {
        let frac = count_digits(&s[len + 1..]);
        if frac == 0 {
            return None;
        }
        len += 1 + frac;
    }
    if s[len..].starts_with(b"ms") && at_word_end(s, len + 2) {
        return Some((len + 2, "<ms>"));
    }
    if s[len..].starts_with(b"s") && at_word_end(s, len + 1) {
        return Some((len + 1, "<s>"));
    }
    None
}
