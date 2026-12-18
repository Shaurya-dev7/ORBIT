//! Pure progress-aware velocity loop watchdog & usage source classification (`orbit-core`, zero I/O).

use serde::{Deserialize, Serialize};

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

/// Spiral pattern detected by the progress-aware velocity watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpiralPattern {
    IdenticalConsecutive,
    OscillatingLoop,
    ZeroProgressStall,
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

/// Per-task deterministic watchdog state.
#[derive(Debug, Clone, Default)]
pub struct TaskWatchdogState {
    recent: Vec<CallFingerprint>,
    consecutive_identical: u32,
    calls_since_progress: u32,
    spend_since_progress_nano_usd: u64,
}

impl TaskWatchdogState {
    /// Resets stall counters when a task commits durable forward progress
    /// (e.g., a new `Step` checkpoint or distinct artifact/output).
    pub fn record_progress(&mut self) {
        self.recent.clear();
        self.consecutive_identical = 0;
        self.calls_since_progress = 0;
        self.spend_since_progress_nano_usd = 0;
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
}
