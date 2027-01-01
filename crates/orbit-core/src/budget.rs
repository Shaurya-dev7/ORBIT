//! Fixed-point hierarchical budgets and atomic pre-reservation (`REQ-RES-001`, `REQ-RES-002`, `REQ-RES-005`).
//!
//! No floating-point (`f32`/`f64`) arithmetic is used anywhere in budget accounting.
//! All monetary values use [`NanoUsd`] (`1 USD = 1_000_000_000`) bounded by `i64::MAX`
//! for SQLite `INTEGER` and PostgreSQL `BIGINT` compatibility.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::ids::ReservationId;

/// Maximum value representable in signed 64-bit SQL `INTEGER`/`BIGINT` columns.
pub const MAX_SAFE_BUDGET_UNITS: u64 = i64::MAX as u64;

/// Fixed-point USD amount in nano-dollars (`1 USD = 1_000_000_000 NanoUsd`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct NanoUsd(u64);

impl NanoUsd {
    /// Zero nano-dollars.
    pub const ZERO: Self = Self(0);

    /// Number of nano-dollars per 1 USD (`1_000_000_000`).
    pub const PER_USD: u64 = 1_000_000_000;

    /// Constructs a [`NanoUsd`] validated to fit within `i64::MAX`.
    pub const fn new(value: u64) -> Result<Self, CoreError> {
        if value > MAX_SAFE_BUDGET_UNITS {
            return Err(CoreError::BudgetOverflow {
                reason: String::new(),
            });
        }
        Ok(Self(value))
    }

    /// Fallible constructor with descriptive error message.
    pub fn try_from_u64(value: u64) -> Result<Self, CoreError> {
        if value > MAX_SAFE_BUDGET_UNITS {
            return Err(CoreError::BudgetOverflow {
                reason: format!("nano_usd {value} exceeds i64::MAX ({MAX_SAFE_BUDGET_UNITS})"),
            });
        }
        Ok(Self(value))
    }

    /// Returns the raw `u64` nano-dollar count.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Checked addition bounded by `i64::MAX`.
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        let sum = self
            .0
            .checked_add(rhs.0)
            .ok_or_else(|| CoreError::BudgetOverflow {
                reason: format!("nano_usd addition overflow: {} + {}", self.0, rhs.0),
            })?;
        Self::try_from_u64(sum)
    }

    /// Checked subtraction.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or_else(|| CoreError::BudgetOverflow {
                reason: format!("nano_usd subtraction underflow: {} - {}", self.0, rhs.0),
            })
    }

    /// Saturating subtraction (used for computing overage/refunds).
    #[must_use]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

impl fmt::Display for NanoUsd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let whole = self.0 / Self::PER_USD;
        let frac = self.0 % Self::PER_USD;
        write!(f, "{whole}.{frac:09} USD")
    }
}

/// Hierarchical budget scope (`REQ-RES-001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Fleet,
    Workflow,
    Task,
}

/// Tracked resource dimensions (`REQ-RES-001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetDimension {
    CostNanoUsd,
    InputTokens,
    OutputTokens,
    ModelCalls,
    ToolCalls,
    RuntimeSeconds,
}

impl BudgetDimension {
    /// All 6 budget dimensions in canonical order.
    pub const ALL: [Self; 6] = [
        Self::CostNanoUsd,
        Self::InputTokens,
        Self::OutputTokens,
        Self::ModelCalls,
        Self::ToolCalls,
        Self::RuntimeSeconds,
    ];
}

/// Configurable budget ceiling across all 6 dimensions.
///
/// `None` means no cap on that dimension at this tier; `Some(v)` enforces `<= v`
/// and is validated `<= i64::MAX`.
///
/// Optional soft-budget downgrade fields allow routing to a cheaper fallback model
/// strictly before the hard `100%` cap (`INV-04` always hard-blocks with `402` at `100%`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BudgetLimits {
    pub cost_nano_usd: Option<NanoUsd>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub model_calls: Option<u64>,
    pub tool_calls: Option<u64>,
    pub runtime_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_downgrade_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_downgrade_model_id: Option<String>,
}

/// Decision returned by [`evaluate_soft_budget_downgrade`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoftBudgetDecision {
    KeepRequested,
    DowngradeTo(String),
    HardLimitExceeded,
}

/// Evaluates whether a request should stay on the requested model, gracefully downgrade
/// to a cheaper fallback model, or hard-stop at `100%` (`INV-04`).
#[must_use]
pub fn evaluate_soft_budget_downgrade(
    spent_nano_usd: u64,
    limit_nano_usd: u64,
    requested_model_id: &str,
    soft_downgrade_ratio: Option<f64>,
    soft_downgrade_model_id: Option<&str>,
) -> SoftBudgetDecision {
    if limit_nano_usd > 0 && spent_nano_usd >= limit_nano_usd {
        return SoftBudgetDecision::HardLimitExceeded;
    }
    let Some(ratio) = soft_downgrade_ratio.filter(|r| r.is_finite() && *r > 0.0 && *r < 1.0) else {
        return SoftBudgetDecision::KeepRequested;
    };
    let Some(fallback) = soft_downgrade_model_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return SoftBudgetDecision::KeepRequested;
    };
    if limit_nano_usd == 0 || fallback == requested_model_id {
        return SoftBudgetDecision::KeepRequested;
    }
    let spend_ratio = (spent_nano_usd as f64) / (limit_nano_usd as f64);
    if spend_ratio >= ratio {
        SoftBudgetDecision::DowngradeTo(fallback.to_string())
    } else {
        SoftBudgetDecision::KeepRequested
    }
}

impl BudgetLimits {
    /// Validates that all configured limits fit within `i64::MAX`.
    pub fn validate(&self) -> Result<(), CoreError> {
        let checks = [
            (BudgetDimension::InputTokens, self.input_tokens),
            (BudgetDimension::OutputTokens, self.output_tokens),
            (BudgetDimension::ModelCalls, self.model_calls),
            (BudgetDimension::ToolCalls, self.tool_calls),
            (BudgetDimension::RuntimeSeconds, self.runtime_seconds),
        ];
        if let Some(cost) = self.cost_nano_usd {
            NanoUsd::try_from_u64(cost.as_u64())?;
        }
        for (dim, val) in checks {
            if let Some(v) = val {
                if v > MAX_SAFE_BUDGET_UNITS {
                    return Err(CoreError::BudgetOverflow {
                        reason: format!(
                            "{dim:?} limit {v} exceeds i64::MAX ({MAX_SAFE_BUDGET_UNITS})"
                        ),
                    });
                }
            }
        }
        if let Some(ratio) = self.soft_downgrade_ratio {
            if !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
                return Err(CoreError::BudgetOverflow {
                    reason: format!(
                        "soft_downgrade_ratio must be finite and in (0.0, 1.0), got {ratio}"
                    ),
                });
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn limit_for(&self, dim: BudgetDimension) -> Option<u64> {
        match dim {
            BudgetDimension::CostNanoUsd => match self.cost_nano_usd {
                Some(v) => Some(v.as_u64()),
                None => None,
            },
            BudgetDimension::InputTokens => self.input_tokens,
            BudgetDimension::OutputTokens => self.output_tokens,
            BudgetDimension::ModelCalls => self.model_calls,
            BudgetDimension::ToolCalls => self.tool_calls,
            BudgetDimension::RuntimeSeconds => self.runtime_seconds,
        }
    }
}

/// Six-dimensional resource usage or reservation delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BudgetDelta {
    pub cost_nano_usd: NanoUsd,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub model_calls: u64,
    pub tool_calls: u64,
    pub runtime_seconds: u64,
}

impl BudgetDelta {
    /// Zero usage across all 6 dimensions.
    pub const ZERO: Self = Self {
        cost_nano_usd: NanoUsd::ZERO,
        input_tokens: 0,
        output_tokens: 0,
        model_calls: 0,
        tool_calls: 0,
        runtime_seconds: 0,
    };

    /// Validates that all fields fit within `i64::MAX`.
    pub fn validate(&self) -> Result<(), CoreError> {
        NanoUsd::try_from_u64(self.cost_nano_usd.as_u64())?;
        for dim in [
            BudgetDimension::InputTokens,
            BudgetDimension::OutputTokens,
            BudgetDimension::ModelCalls,
            BudgetDimension::ToolCalls,
            BudgetDimension::RuntimeSeconds,
        ] {
            let v = self.get(dim);
            if v > MAX_SAFE_BUDGET_UNITS {
                return Err(CoreError::BudgetOverflow {
                    reason: format!("{dim:?} value {v} exceeds i64::MAX ({MAX_SAFE_BUDGET_UNITS})"),
                });
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn get(&self, dim: BudgetDimension) -> u64 {
        match dim {
            BudgetDimension::CostNanoUsd => self.cost_nano_usd.as_u64(),
            BudgetDimension::InputTokens => self.input_tokens,
            BudgetDimension::OutputTokens => self.output_tokens,
            BudgetDimension::ModelCalls => self.model_calls,
            BudgetDimension::ToolCalls => self.tool_calls,
            BudgetDimension::RuntimeSeconds => self.runtime_seconds,
        }
    }

    /// Checked addition across all 6 dimensions, bounded by `i64::MAX`.
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        let out = Self {
            cost_nano_usd: self.cost_nano_usd.checked_add(rhs.cost_nano_usd)?,
            input_tokens: checked_add_safe(
                BudgetDimension::InputTokens,
                self.input_tokens,
                rhs.input_tokens,
            )?,
            output_tokens: checked_add_safe(
                BudgetDimension::OutputTokens,
                self.output_tokens,
                rhs.output_tokens,
            )?,
            model_calls: checked_add_safe(
                BudgetDimension::ModelCalls,
                self.model_calls,
                rhs.model_calls,
            )?,
            tool_calls: checked_add_safe(
                BudgetDimension::ToolCalls,
                self.tool_calls,
                rhs.tool_calls,
            )?,
            runtime_seconds: checked_add_safe(
                BudgetDimension::RuntimeSeconds,
                self.runtime_seconds,
                rhs.runtime_seconds,
            )?,
        };
        Ok(out)
    }

    /// Checked subtraction across all 6 dimensions.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        Ok(Self {
            cost_nano_usd: self.cost_nano_usd.checked_sub(rhs.cost_nano_usd)?,
            input_tokens: checked_sub_safe(
                BudgetDimension::InputTokens,
                self.input_tokens,
                rhs.input_tokens,
            )?,
            output_tokens: checked_sub_safe(
                BudgetDimension::OutputTokens,
                self.output_tokens,
                rhs.output_tokens,
            )?,
            model_calls: checked_sub_safe(
                BudgetDimension::ModelCalls,
                self.model_calls,
                rhs.model_calls,
            )?,
            tool_calls: checked_sub_safe(
                BudgetDimension::ToolCalls,
                self.tool_calls,
                rhs.tool_calls,
            )?,
            runtime_seconds: checked_sub_safe(
                BudgetDimension::RuntimeSeconds,
                self.runtime_seconds,
                rhs.runtime_seconds,
            )?,
        })
    }

    /// Element-wise saturating subtraction (`self - rhs`, floored at `0`).
    #[must_use]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self {
            cost_nano_usd: self.cost_nano_usd.saturating_sub(rhs.cost_nano_usd),
            input_tokens: self.input_tokens.saturating_sub(rhs.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(rhs.output_tokens),
            model_calls: self.model_calls.saturating_sub(rhs.model_calls),
            tool_calls: self.tool_calls.saturating_sub(rhs.tool_calls),
            runtime_seconds: self.runtime_seconds.saturating_sub(rhs.runtime_seconds),
        }
    }
}

fn checked_add_safe(dim: BudgetDimension, a: u64, b: u64) -> Result<u64, CoreError> {
    let sum = a.checked_add(b).ok_or_else(|| CoreError::BudgetOverflow {
        reason: format!("{dim:?} addition overflow: {a} + {b}"),
    })?;
    if sum > MAX_SAFE_BUDGET_UNITS {
        return Err(CoreError::BudgetOverflow {
            reason: format!("{dim:?} sum {sum} exceeds i64::MAX ({MAX_SAFE_BUDGET_UNITS})"),
        });
    }
    Ok(sum)
}

fn checked_sub_safe(dim: BudgetDimension, a: u64, b: u64) -> Result<u64, CoreError> {
    a.checked_sub(b).ok_or_else(|| CoreError::BudgetOverflow {
        reason: format!("{dim:?} subtraction underflow: {a} - {b}"),
    })
}

/// Configurable threshold policy actions (`REQ-RES-005`, `TECHSTACK.md` Section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdKind {
    Warn,
    RestrictExpensiveModels,
    HardStop,
}

/// Validated percentage thresholds (`0..=100`, monotonically ordered).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BudgetThresholds {
    pub warn_pct: Option<u8>,
    pub restrict_expensive_models_pct: Option<u8>,
    pub hard_stop_pct: Option<u8>,
}

impl BudgetThresholds {
    /// Constructs and validates a [`BudgetThresholds`] policy.
    pub fn new(
        warn_pct: Option<u8>,
        restrict_expensive_models_pct: Option<u8>,
        hard_stop_pct: Option<u8>,
    ) -> Result<Self, CoreError> {
        let mut prev: Option<u8> = None;
        for (name, opt) in [
            ("warn_pct", warn_pct),
            (
                "restrict_expensive_models_pct",
                restrict_expensive_models_pct,
            ),
            ("hard_stop_pct", hard_stop_pct),
        ] {
            if let Some(pct) = opt {
                if pct > 100 {
                    return Err(CoreError::InvalidBudgetConfig {
                        reason: format!("{name} ({pct}) must be <= 100"),
                    });
                }
                if let Some(p) = prev {
                    if pct < p {
                        return Err(CoreError::InvalidBudgetConfig {
                            reason: format!(
                                "thresholds must be monotonically non-decreasing: {p} > {pct}"
                            ),
                        });
                    }
                }
                prev = Some(pct);
            }
        }
        Ok(Self {
            warn_pct,
            restrict_expensive_models_pct,
            hard_stop_pct,
        })
    }
}

/// Event emitted at most once when a tier crosses a configured utilization threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThresholdCrossed {
    pub scope: BudgetScope,
    pub dimension: BudgetDimension,
    pub kind: ThresholdKind,
    pub pct: u8,
}

/// Accounting state for a single budget tier (`Fleet`, `Workflow`, or `Task`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetTier {
    pub scope: BudgetScope,
    pub limits: BudgetLimits,
    pub spent: BudgetDelta,
    pub reserved: BudgetDelta,
    pub overage: BudgetDelta,
    pub thresholds: BudgetThresholds,
    pub fired_thresholds: BTreeSet<(BudgetDimension, ThresholdKind)>,
}

impl BudgetTier {
    /// Creates a new [`BudgetTier`] after validating its limits.
    pub fn new(
        scope: BudgetScope,
        limits: BudgetLimits,
        thresholds: BudgetThresholds,
    ) -> Result<Self, CoreError> {
        limits.validate()?;
        Ok(Self {
            scope,
            limits,
            spent: BudgetDelta::ZERO,
            reserved: BudgetDelta::ZERO,
            overage: BudgetDelta::ZERO,
            thresholds,
            fired_thresholds: BTreeSet::new(),
        })
    }

    /// Read-only check verifying `spent + reserved + estimated <= limit` across all 6 dimensions.
    pub fn check_reserve(&self, estimated: BudgetDelta) -> Result<(), CoreError> {
        estimated.validate()?;
        let committed = self.spent.checked_add(self.reserved)?;
        let projected = committed.checked_add(estimated)?;

        for dim in BudgetDimension::ALL {
            if let Some(cap) = self.limits.limit_for(dim) {
                let proj = projected.get(dim);
                if proj > cap {
                    let used = committed.get(dim);
                    let available = cap.saturating_sub(used);
                    return Err(CoreError::BudgetExceeded {
                        scope: self.scope,
                        dimension: dim,
                        requested: estimated.get(dim),
                        available,
                    });
                }
            }
        }
        Ok(())
    }

    /// Read-only check verifying `settle` arithmetic will not overflow or underflow.
    fn check_settle(&self, estimated: BudgetDelta, actual: BudgetDelta) -> Result<(), CoreError> {
        actual.validate()?;
        self.reserved.checked_sub(estimated)?;
        self.spent.checked_add(actual)?;
        let delta_overage = actual.saturating_sub(estimated);
        self.overage.checked_add(delta_overage)?;
        Ok(())
    }

    fn apply_settle(
        &mut self,
        estimated: BudgetDelta,
        actual: BudgetDelta,
    ) -> Result<Vec<ThresholdCrossed>, CoreError> {
        self.reserved = self.reserved.checked_sub(estimated)?;
        self.spent = self.spent.checked_add(actual)?;
        let delta_overage = actual.saturating_sub(estimated);
        self.overage = self.overage.checked_add(delta_overage)?;
        Ok(self.evaluate_thresholds())
    }

    fn evaluate_thresholds(&mut self) -> Vec<ThresholdCrossed> {
        let mut events = Vec::new();
        let configured = [
            (ThresholdKind::Warn, self.thresholds.warn_pct),
            (
                ThresholdKind::RestrictExpensiveModels,
                self.thresholds.restrict_expensive_models_pct,
            ),
            (ThresholdKind::HardStop, self.thresholds.hard_stop_pct),
        ];

        for dim in BudgetDimension::ALL {
            let Some(cap) = self.limits.limit_for(dim) else {
                continue;
            };
            if cap == 0 {
                continue;
            }
            let spent_val = self.spent.get(dim);
            let pct_u128 = (u128::from(spent_val) * 100) / u128::from(cap);
            let pct = u8::try_from(pct_u128.min(100)).unwrap_or(100);

            for (kind, opt_threshold) in configured {
                let Some(threshold) = opt_threshold else {
                    continue;
                };
                if pct >= threshold && self.fired_thresholds.insert((dim, kind)) {
                    events.push(ThresholdCrossed {
                        scope: self.scope,
                        dimension: dim,
                        kind,
                        pct,
                    });
                }
            }
        }
        events
    }
}

/// Active pre-reservation record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetReservation {
    pub id: ReservationId,
    pub estimated: BudgetDelta,
}

/// Result returned upon settling a reservation with actual provider/tool usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettlementReport {
    pub reservation_id: ReservationId,
    pub actual: BudgetDelta,
    pub refunded: BudgetDelta,
    pub overage: BudgetDelta,
    pub threshold_events: Vec<ThresholdCrossed>,
}

/// Nested Fleet -> Workflow -> Task budget hierarchy with atomic pre-reservation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetHierarchy {
    pub fleet: BudgetTier,
    pub workflow: BudgetTier,
    pub task: BudgetTier,
    pub active_reservations: BTreeMap<ReservationId, BudgetReservation>,
}

impl BudgetHierarchy {
    /// Creates a new 3-tier [`BudgetHierarchy`].
    ///
    /// Validates that each tier's `scope` matches its slot (`Fleet`, `Workflow`, `Task`).
    pub fn new(
        fleet: BudgetTier,
        workflow: BudgetTier,
        task: BudgetTier,
    ) -> Result<Self, CoreError> {
        if fleet.scope != BudgetScope::Fleet
            || workflow.scope != BudgetScope::Workflow
            || task.scope != BudgetScope::Task
        {
            return Err(CoreError::InvalidBudgetConfig {
                reason: "BudgetHierarchy tiers must match Fleet, Workflow, Task scopes".into(),
            });
        }
        Ok(Self {
            fleet,
            workflow,
            task,
            active_reservations: BTreeMap::new(),
        })
    }

    /// Atomically reserves `estimated` across **all three** tiers (`task`, `workflow`, `fleet`).
    ///
    /// If any tier or dimension fails, **zero tiers are mutated** and an error is returned.
    pub fn reserve(
        &mut self,
        reservation_id: ReservationId,
        estimated: BudgetDelta,
    ) -> Result<(), CoreError> {
        if self.active_reservations.contains_key(&reservation_id) {
            return Err(CoreError::BudgetReservationMismatch {
                reservation_id,
                reason: "duplicate active reservation_id".into(),
            });
        }

        // Phase 1: Validate all 3 tiers read-only before mutating anything.
        self.task.check_reserve(estimated)?;
        self.workflow.check_reserve(estimated)?;
        self.fleet.check_reserve(estimated)?;

        // Phase 2: All checks passed; commit reservation across all 3 tiers.
        self.task.reserved = self.task.reserved.checked_add(estimated)?;
        self.workflow.reserved = self.workflow.reserved.checked_add(estimated)?;
        self.fleet.reserved = self.fleet.reserved.checked_add(estimated)?;
        self.active_reservations.insert(
            reservation_id,
            BudgetReservation {
                id: reservation_id,
                estimated,
            },
        );
        Ok(())
    }

    /// Settles an active reservation with `actual` usage, refunding unused reservation
    /// and explicitly tracking any unexpected provider `overage` (`actual > estimated`).
    pub fn settle(
        &mut self,
        reservation_id: ReservationId,
        actual: BudgetDelta,
    ) -> Result<SettlementReport, CoreError> {
        let Some(reservation) = self.active_reservations.get(&reservation_id).copied() else {
            return Err(CoreError::BudgetReservationNotFound { reservation_id });
        };

        // Validate all 3 tiers before mutating.
        self.task.check_settle(reservation.estimated, actual)?;
        self.workflow.check_settle(reservation.estimated, actual)?;
        self.fleet.check_settle(reservation.estimated, actual)?;

        self.active_reservations.remove(&reservation_id);

        let mut threshold_events = Vec::new();
        threshold_events.extend(self.task.apply_settle(reservation.estimated, actual)?);
        threshold_events.extend(self.workflow.apply_settle(reservation.estimated, actual)?);
        threshold_events.extend(self.fleet.apply_settle(reservation.estimated, actual)?);

        Ok(SettlementReport {
            reservation_id,
            actual,
            refunded: reservation.estimated.saturating_sub(actual),
            overage: actual.saturating_sub(reservation.estimated),
            threshold_events,
        })
    }

    /// Releases 100% of an unexecuted reservation (e.g., pre-dispatch `FAILED_SAFE` error).
    pub fn release(&mut self, reservation_id: ReservationId) -> Result<BudgetDelta, CoreError> {
        let Some(reservation) = self.active_reservations.get(&reservation_id).copied() else {
            return Err(CoreError::BudgetReservationNotFound { reservation_id });
        };

        // Validate subtraction on all 3 tiers before mutating.
        self.task.reserved.checked_sub(reservation.estimated)?;
        self.workflow.reserved.checked_sub(reservation.estimated)?;
        self.fleet.reserved.checked_sub(reservation.estimated)?;

        self.active_reservations.remove(&reservation_id);
        self.task.reserved = self.task.reserved.checked_sub(reservation.estimated)?;
        self.workflow.reserved = self.workflow.reserved.checked_sub(reservation.estimated)?;
        self.fleet.reserved = self.fleet.reserved.checked_sub(reservation.estimated)?;

        Ok(reservation.estimated)
    }
}
