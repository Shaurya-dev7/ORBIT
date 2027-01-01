//! Pure Earned Automation Gates, Two-Stage Governance (Human Baseline -> Statistical Eligibility),
//! Wilson 95% LCB, Page-CUSUM / Dual-Window Drift Detection, Zero-Tolerance Auto-Demotion,
//! and Policy-Guarded Schedule Dispatch with deterministic 5%–10% audit probes (`orbit-core`, zero I/O).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::context_builder::sha256_hex;
use crate::error::CoreError;
use crate::ids::{ContentDigest, ScheduleId};
use crate::worker_card::{ActionRiskClass, TrustTier};

/// 95% two-sided normal quantile used for Wilson lower confidence bound.
const WILSON_Z_95: f64 = 1.959_963_984_540_054;

/// Configuration governing Stage A (human baseline) vs Stage B (statistical eligibility & drift).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutonomyGovernanceConfig {
    /// Default `false` -> Stage A (human-gated baseline first).
    #[serde(default)]
    pub statistical_governance_enabled: bool,
    /// Minimum verified `action_outcome_evidence` samples required in Stage B.
    #[serde(default = "default_min_baseline")]
    pub min_baseline_evidence_count: u64,
    #[serde(default = "default_lcb_assisted")]
    pub min_wilson_lcb_95_assisted: f64,
    #[serde(default = "default_lcb_scheduled")]
    pub min_wilson_lcb_95_scheduled: f64,
    #[serde(default = "default_cusum_k")]
    pub cusum_k: f64,
    #[serde(default = "default_cusum_h")]
    pub cusum_h: f64,
    #[serde(default = "default_recent_n")]
    pub dual_window_recent_n: usize,
    #[serde(default = "default_max_drop")]
    pub dual_window_max_drop: f64,
    /// Deterministic audit probe rate in basis points (clamped to `500..=1000`, i.e., 5%–10%).
    #[serde(default = "default_probe_bps")]
    pub scheduled_audit_probe_bps: u32,
}

const fn default_min_baseline() -> u64 {
    30
}
const fn default_lcb_assisted() -> f64 {
    0.85
}
const fn default_lcb_scheduled() -> f64 {
    0.95
}
const fn default_cusum_k() -> f64 {
    0.05
}
const fn default_cusum_h() -> f64 {
    1.25
}
const fn default_recent_n() -> usize {
    10
}
const fn default_max_drop() -> f64 {
    0.20
}
const fn default_probe_bps() -> u32 {
    1_000
}

impl Default for AutonomyGovernanceConfig {
    fn default() -> Self {
        Self {
            statistical_governance_enabled: false,
            min_baseline_evidence_count: default_min_baseline(),
            min_wilson_lcb_95_assisted: default_lcb_assisted(),
            min_wilson_lcb_95_scheduled: default_lcb_scheduled(),
            cusum_k: default_cusum_k(),
            cusum_h: default_cusum_h(),
            dual_window_recent_n: default_recent_n(),
            dual_window_max_drop: default_max_drop(),
            scheduled_audit_probe_bps: default_probe_bps(),
        }
    }
}

/// Single verified evidence sample derived from `action_outcome_evidence`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceOutcomeSample {
    pub passed: bool,
    pub security_or_tamper_fault: bool,
    pub human_overridden: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
}

/// NaN-safe Wilson 95% lower confidence bound in `[0.0, 1.0]`.
#[must_use]
pub fn wilson_lower_bound_95(successes: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let n = total as f64;
    let s = successes.min(total) as f64;
    let p_hat = s / n;
    let z2 = WILSON_Z_95 * WILSON_Z_95;
    let denom = 1.0 + z2 / n;
    let center = p_hat + z2 / (2.0 * n);
    let inner = (p_hat * (1.0 - p_hat) + z2 / (4.0 * n)) / n;
    let margin = WILSON_Z_95 * inner.max(0.0).sqrt();
    let lcb = (center - margin) / denom;
    if lcb.is_nan() {
        0.0
    } else {
        lcb.clamp(0.0, 1.0)
    }
}

/// Output of zero-tolerance fault, Page-CUSUM, and dual-window drift detection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriftReport {
    pub drifted: bool,
    pub zero_tolerance_fault: bool,
    pub cusum_score: f64,
    pub baseline_success_rate: f64,
    pub recent_success_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Evaluates zero-tolerance security faults, one-sided upper Page-CUSUM on failure/override rate,
/// and dual-window recent-vs-baseline success-rate drop.
#[must_use]
pub fn evaluate_drift(
    samples: &[EvidenceOutcomeSample],
    cfg: &AutonomyGovernanceConfig,
) -> DriftReport {
    if samples.iter().any(|s| s.security_or_tamper_fault) {
        return DriftReport {
            drifted: true,
            zero_tolerance_fault: true,
            cusum_score: cfg.cusum_h + 1.0,
            baseline_success_rate: 0.0,
            recent_success_rate: 0.0,
            reason: Some("zero-tolerance security/tamper/taint fault detected".to_string()),
        };
    }
    if samples.is_empty() {
        return DriftReport {
            drifted: false,
            zero_tolerance_fault: false,
            cusum_score: 0.0,
            baseline_success_rate: 0.0,
            recent_success_rate: 0.0,
            reason: None,
        };
    }

    // One-sided upper Page-CUSUM over failure/override indicator x_i in {0.0, 1.0}.
    let k = if cfg.cusum_k.is_finite() {
        cfg.cusum_k.max(0.0)
    } else {
        default_cusum_k()
    };
    let h = if cfg.cusum_h.is_finite() && cfg.cusum_h > 0.0 {
        cfg.cusum_h
    } else {
        default_cusum_h()
    };
    let mut cusum = 0.0_f64;
    let mut max_cusum = 0.0_f64;
    for s in samples {
        let fail_ind = if !s.passed || s.human_overridden {
            1.0
        } else {
            0.0
        };
        cusum = (cusum + fail_ind - k).max(0.0);
        if cusum > max_cusum {
            max_cusum = cusum;
        }
    }

    let ok_count = samples
        .iter()
        .filter(|s| s.passed && !s.human_overridden)
        .count() as f64;
    let overall_rate = ok_count / (samples.len() as f64);

    let recent_n = cfg.dual_window_recent_n.max(1);
    let (baseline_rate, recent_rate, dual_window_tripped) = if samples.len() >= 2 * recent_n {
        let split = samples.len() - recent_n;
        let base_slice = &samples[..split];
        let rec_slice = &samples[split..];
        let base_ok = base_slice
            .iter()
            .filter(|s| s.passed && !s.human_overridden)
            .count() as f64;
        let rec_ok = rec_slice
            .iter()
            .filter(|s| s.passed && !s.human_overridden)
            .count() as f64;
        let br = base_ok / (base_slice.len() as f64);
        let rr = rec_ok / (rec_slice.len() as f64);
        let max_drop = if cfg.dual_window_max_drop.is_finite() {
            cfg.dual_window_max_drop.clamp(0.0, 1.0)
        } else {
            default_max_drop()
        };
        (br, rr, rr + max_drop < br)
    } else {
        (overall_rate, overall_rate, false)
    };

    if max_cusum >= h {
        return DriftReport {
            drifted: true,
            zero_tolerance_fault: false,
            cusum_score: max_cusum,
            baseline_success_rate: baseline_rate,
            recent_success_rate: recent_rate,
            reason: Some(format!(
                "CUSUM failure drift score {max_cusum:.3} >= threshold {h:.3}"
            )),
        };
    }

    if dual_window_tripped {
        return DriftReport {
            drifted: true,
            zero_tolerance_fault: false,
            cusum_score: max_cusum,
            baseline_success_rate: baseline_rate,
            recent_success_rate: recent_rate,
            reason: Some(format!(
                "dual-window success rate dropped from {baseline_rate:.3} to {recent_rate:.3}"
            )),
        };
    }

    DriftReport {
        drifted: false,
        zero_tolerance_fault: false,
        cusum_score: max_cusum,
        baseline_success_rate: baseline_rate,
        recent_success_rate: recent_rate,
        reason: None,
    }
}

/// Result of evaluating whether a `(card_digest, action_risk_class)` is eligible for promotion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromotionEligibility {
    pub stage: String,
    pub eligible: bool,
    /// Always `true` — statistical checks compute eligibility, NEVER silent self-promotion.
    pub requires_human_approval: bool,
    pub sample_count: u64,
    pub success_count: u64,
    pub wilson_lcb_95: f64,
    pub drift: DriftReport,
    #[serde(default)]
    pub blocking_reasons: Vec<String>,
}

/// Evaluates Stage A / Stage B promotion eligibility while enforcing step-up and hard-cap laws.
pub fn evaluate_promotion_eligibility(
    card_status: &str,
    schedule_eligible: bool,
    current_tier: TrustTier,
    target_tier: TrustTier,
    risk_class: ActionRiskClass,
    samples: &[EvidenceOutcomeSample],
    cfg: &AutonomyGovernanceConfig,
) -> Result<PromotionEligibility, CoreError> {
    if card_status != "active" {
        return Err(CoreError::WorkerCardRevoked {
            card_id: "unknown".to_string(),
            reason: format!("worker card status is '{card_status}', expected 'active'"),
        });
    }
    if target_tier == TrustTier::Scheduled
        && (risk_class == ActionRiskClass::IrreversibleWide || !schedule_eligible)
    {
        return Err(CoreError::AutonomyHardCapViolation {
            reason: format!(
                "cannot promote risk '{}' (schedule_eligible={schedule_eligible}) to scheduled",
                risk_class.as_str()
            ),
        });
    }
    // Enforce strict step-up order: Manual -> Assisted -> Scheduled.
    let valid_step = matches!(
        (current_tier, target_tier),
        (TrustTier::Manual, TrustTier::Assisted)
            | (TrustTier::Assisted, TrustTier::Scheduled)
            | (TrustTier::Quarantined, TrustTier::Manual)
    );
    if !valid_step {
        return Err(CoreError::AutonomyPromotionIneligible {
            reason: format!(
                "invalid trust-tier transition from '{}' to '{}'",
                current_tier.as_str(),
                target_tier.as_str()
            ),
        });
    }

    let sample_count = samples.len() as u64;
    let success_count = samples
        .iter()
        .filter(|s| s.passed && !s.human_overridden && !s.security_or_tamper_fault)
        .count() as u64;
    let wilson_lcb_95 = wilson_lower_bound_95(success_count, sample_count);
    let drift = evaluate_drift(samples, cfg);
    let mut blocking_reasons = Vec::new();

    if drift.zero_tolerance_fault {
        blocking_reasons.push(
            drift
                .reason
                .clone()
                .unwrap_or_else(|| "zero-tolerance fault present".to_string()),
        );
    }

    let stage = if cfg.statistical_governance_enabled {
        if target_tier != TrustTier::Manual {
            if sample_count < cfg.min_baseline_evidence_count {
                blocking_reasons.push(format!(
                    "AUTONOMY_BASELINE_INSUFFICIENT: {sample_count} < {} verified samples",
                    cfg.min_baseline_evidence_count
                ));
            }
            if drift.drifted && !drift.zero_tolerance_fault {
                blocking_reasons.push(
                    drift
                        .reason
                        .clone()
                        .unwrap_or_else(|| "drift detected in evidence window".to_string()),
                );
            }
            let min_lcb = match target_tier {
                TrustTier::Assisted => cfg.min_wilson_lcb_95_assisted,
                TrustTier::Scheduled => cfg.min_wilson_lcb_95_scheduled,
                TrustTier::Manual | TrustTier::Quarantined => 0.0,
            };
            if sample_count >= cfg.min_baseline_evidence_count && wilson_lcb_95 < min_lcb {
                blocking_reasons.push(format!(
                    "wilson_lcb_95 {wilson_lcb_95:.4} < required {min_lcb:.4}"
                ));
            }
        }
        "stage_b_statistical".to_string()
    } else {
        "stage_a_baseline".to_string()
    };

    Ok(PromotionEligibility {
        stage,
        eligible: blocking_reasons.is_empty(),
        requires_human_approval: true,
        sample_count,
        success_count,
        wilson_lcb_95,
        drift,
        blocking_reasons,
    })
}

/// Deterministic decision returned before dispatching a scheduled Worker Card run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ScheduleDispatchVerdict {
    DispatchLive,
    DispatchAuditProbe { probe_reason: String },
    Blocked { error_code: String, reason: String },
}

/// Reproducible, tamper-proof 5%–10% audit probe selector (`probe_bps` clamped to `500..=1000`).
#[must_use]
pub fn should_trigger_audit_probe(
    card_digest: &ContentDigest,
    schedule_id: ScheduleId,
    run_seq: u64,
    probe_bps: u32,
) -> bool {
    let clamped = probe_bps.clamp(500, 1_000);
    let mut msg = Vec::with_capacity(128);
    msg.extend_from_slice(b"orbit-audit-probe-v1\0");
    msg.extend_from_slice(card_digest.as_str().as_bytes());
    msg.push(0);
    msg.extend_from_slice(schedule_id.to_string().as_bytes());
    msg.push(0);
    msg.extend_from_slice(&run_seq.to_be_bytes());
    let hex = sha256_hex(&msg);
    let bucket_u32 = u32::from_str_radix(&hex[..8], 16).unwrap_or(0) % 10_000;
    bucket_u32 < clamped
}

/// Policy-guarded schedule dispatch evaluator.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn evaluate_schedule_dispatch(
    card_status: &str,
    card_digest: &ContentDigest,
    pinned_card_digest: &ContentDigest,
    schedule_eligible: bool,
    risk_class: ActionRiskClass,
    current_tier: TrustTier,
    schedule_id: ScheduleId,
    run_seq: u64,
    probe_bps: u32,
) -> ScheduleDispatchVerdict {
    if card_status != "active" {
        return ScheduleDispatchVerdict::Blocked {
            error_code: "WORKER_CARD_REVOKED".to_string(),
            reason: format!("worker card status is '{card_status}', expected 'active'"),
        };
    }
    if card_digest != pinned_card_digest {
        return ScheduleDispatchVerdict::Blocked {
            error_code: "SCHEDULE_CARD_DIGEST_DRIFTED".to_string(),
            reason: format!(
                "pinned card digest '{pinned_card_digest}' != active card digest '{card_digest}'"
            ),
        };
    }
    if !schedule_eligible || risk_class == ActionRiskClass::IrreversibleWide {
        return ScheduleDispatchVerdict::Blocked {
            error_code: "AUTONOMY_HARD_CAP_VIOLATION".to_string(),
            reason: format!(
                "risk '{}' (schedule_eligible={schedule_eligible}) is not allowed for unattended scheduling",
                risk_class.as_str()
            ),
        };
    }
    if current_tier != TrustTier::Scheduled {
        return ScheduleDispatchVerdict::Blocked {
            error_code: "SCHEDULE_TRUST_TIER_INSUFFICIENT".to_string(),
            reason: format!(
                "current trust tier is '{}', expected 'scheduled'",
                current_tier.as_str()
            ),
        };
    }
    if should_trigger_audit_probe(card_digest, schedule_id, run_seq, probe_bps) {
        return ScheduleDispatchVerdict::DispatchAuditProbe {
            probe_reason: format!(
                "deterministic audit probe triggered for run_seq={run_seq} ({} bps)",
                probe_bps.clamp(500, 1_000)
            ),
        };
    }
    ScheduleDispatchVerdict::DispatchLive
}
