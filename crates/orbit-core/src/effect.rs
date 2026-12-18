//! External Side-Effect Ledger FSM (`REQ-TXN-004`, `REQ-TXN-005`, `REQ-REC-005`, Invariant 5).

use core::fmt;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::capability::Capability;
use crate::checkpoint::PayloadRef;
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, ContentDigest, EffectId, IdempotencyKey, TaskId};

/// Canonical external side-effect lifecycle states (`REQ-TXN-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectStatus {
    Pending,
    InFlight,
    Succeeded,
    FailedSafe,
    OutcomeUnknown,
}

impl EffectStatus {
    /// All 5 canonical effect statuses in fixed order.
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::InFlight,
        Self::Succeeded,
        Self::FailedSafe,
        Self::OutcomeUnknown,
    ];

    /// Returns `true` if `self` is terminal (`SUCCEEDED`).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded)
    }

    /// Returns `true` if transitioning `self -> target` is structurally legal.
    ///
    /// Note: `OutcomeUnknown -> Succeeded | FailedSafe` additionally requires an
    /// explicit [`EffectResolutionSource`], and `OutcomeUnknown -> InFlight` is strictly
    /// forbidden (`BlindRetryForbidden`).
    #[must_use]
    pub const fn can_transition_to(self, target: Self) -> bool {
        matches!(
            (self, target),
            (Self::Pending, Self::InFlight)
                | (Self::InFlight, Self::Succeeded)
                | (Self::InFlight, Self::FailedSafe)
                | (Self::InFlight, Self::OutcomeUnknown)
                | (Self::FailedSafe, Self::InFlight)
                | (Self::OutcomeUnknown, Self::Succeeded)
                | (Self::OutcomeUnknown, Self::FailedSafe)
        )
    }
}

impl fmt::Display for EffectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Pending => "PENDING",
            Self::InFlight => "IN_FLIGHT",
            Self::Succeeded => "SUCCEEDED",
            Self::FailedSafe => "FAILED_SAFE",
            Self::OutcomeUnknown => "OUTCOME_UNKNOWN",
        };
        f.write_str(label)
    }
}

/// Authoritative resolution source required to exit `OUTCOME_UNKNOWN` (`REQ-REC-005`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum EffectResolutionSource {
    ProviderReconciler,
    HumanApproval { actor: String, note: String },
}

/// Typed transitions for [`EffectRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transition", rename_all = "snake_case")]
pub enum EffectTransition {
    /// `PENDING -> IN_FLIGHT`: Must be durably persisted before outbound call leaves gateway.
    MarkInFlight,
    /// `IN_FLIGHT -> SUCCEEDED`: Confirmed completed with recorded receipt/output.
    MarkSucceeded { receipt_ref: Option<PayloadRef> },
    /// `IN_FLIGHT -> FAILED_SAFE`: Confirmed failed prior to external mutation; safe to retry.
    MarkFailedSafe,
    /// `IN_FLIGHT -> OUTCOME_UNKNOWN`: Worker crashed or timed out mid-call.
    MarkOutcomeUnknown,
    /// `FAILED_SAFE -> IN_FLIGHT`: Safe retry after confirmed non-mutation.
    RetryInFlight,
    /// `OUTCOME_UNKNOWN -> SUCCEEDED`: Resolved via read-only reconciler or human sign-off.
    ResolveSucceeded {
        source: EffectResolutionSource,
        receipt_ref: Option<PayloadRef>,
    },
    /// `OUTCOME_UNKNOWN -> FAILED_SAFE`: Resolved via read-only reconciler or human sign-off.
    ResolveFailedSafe { source: EffectResolutionSource },
}

impl EffectTransition {
    /// Returns the target [`EffectStatus`] implied by this transition.
    #[must_use]
    pub const fn target_status(&self) -> EffectStatus {
        match self {
            Self::MarkInFlight | Self::RetryInFlight => EffectStatus::InFlight,
            Self::MarkSucceeded { .. } | Self::ResolveSucceeded { .. } => EffectStatus::Succeeded,
            Self::MarkFailedSafe | Self::ResolveFailedSafe { .. } => EffectStatus::FailedSafe,
            Self::MarkOutcomeUnknown => EffectStatus::OutcomeUnknown,
        }
    }
}

/// Durable external side-effect ledger entry (`REQ-TXN-004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectRecord {
    pub effect_id: EffectId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub capability: Capability,
    pub idempotency_key: IdempotencyKey,
    pub request_digest: ContentDigest,
    pub status: EffectStatus,
    pub receipt_ref: Option<PayloadRef>,
    pub resolution_source: Option<EffectResolutionSource>,
    pub updated_at: OffsetDateTime,
}

impl EffectRecord {
    /// Creates a new side-effect ledger entry in `EffectStatus::Pending`.
    #[must_use]
    pub const fn new(
        effect_id: EffectId,
        task_id: TaskId,
        attempt_epoch: AttemptEpoch,
        capability: Capability,
        idempotency_key: IdempotencyKey,
        request_digest: ContentDigest,
        now: OffsetDateTime,
    ) -> Self {
        Self {
            effect_id,
            task_id,
            attempt_epoch,
            capability,
            idempotency_key,
            request_digest,
            status: EffectStatus::Pending,
            receipt_ref: None,
            resolution_source: None,
            updated_at: now,
        }
    }

    /// Applies an [`EffectTransition`] if legal, enforcing Invariant 5 (no blind retry on `OUTCOME_UNKNOWN`).
    pub fn transition(
        &mut self,
        trigger: EffectTransition,
        now: OffsetDateTime,
    ) -> Result<EffectStatus, CoreError> {
        let from = self.status;
        let to = trigger.target_status();

        if from == EffectStatus::OutcomeUnknown && to == EffectStatus::InFlight {
            return Err(CoreError::BlindRetryForbidden {
                effect_id: self.effect_id,
            });
        }

        if from.is_terminal() {
            return Err(CoreError::InvalidEffectTransition {
                from,
                to,
                reason: "SUCCEEDED effect is terminal; return cached receipt instead".to_string(),
            });
        }

        if !from.can_transition_to(to) {
            return Err(CoreError::InvalidEffectTransition {
                from,
                to,
                reason: format!("effect transition {from} -> {to} is not permitted"),
            });
        }

        match trigger {
            EffectTransition::MarkInFlight => {
                if from != EffectStatus::Pending {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "MarkInFlight is only valid from PENDING".to_string(),
                    });
                }
            }
            EffectTransition::RetryInFlight => {
                if from != EffectStatus::FailedSafe {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "RetryInFlight is only valid from FAILED_SAFE".to_string(),
                    });
                }
            }
            EffectTransition::MarkSucceeded { receipt_ref } => {
                if from != EffectStatus::InFlight {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "MarkSucceeded is only valid from IN_FLIGHT".to_string(),
                    });
                }
                self.receipt_ref = receipt_ref;
            }
            EffectTransition::MarkFailedSafe => {
                if from != EffectStatus::InFlight {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "MarkFailedSafe is only valid from IN_FLIGHT".to_string(),
                    });
                }
            }
            EffectTransition::MarkOutcomeUnknown => {
                if from != EffectStatus::InFlight {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "MarkOutcomeUnknown is only valid from IN_FLIGHT".to_string(),
                    });
                }
            }
            EffectTransition::ResolveSucceeded {
                source,
                receipt_ref,
            } => {
                if from != EffectStatus::OutcomeUnknown {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "ResolveSucceeded is only valid from OUTCOME_UNKNOWN".to_string(),
                    });
                }
                validate_resolution_source(&source, from, to)?;
                self.resolution_source = Some(source);
                self.receipt_ref = receipt_ref;
            }
            EffectTransition::ResolveFailedSafe { source } => {
                if from != EffectStatus::OutcomeUnknown {
                    return Err(CoreError::InvalidEffectTransition {
                        from,
                        to,
                        reason: "ResolveFailedSafe is only valid from OUTCOME_UNKNOWN".to_string(),
                    });
                }
                validate_resolution_source(&source, from, to)?;
                self.resolution_source = Some(source);
            }
        }

        self.status = to;
        self.updated_at = now;
        Ok(to)
    }
}

fn validate_resolution_source(
    source: &EffectResolutionSource,
    from: EffectStatus,
    to: EffectStatus,
) -> Result<(), CoreError> {
    if let EffectResolutionSource::HumanApproval { actor, .. } = source {
        if actor.trim().is_empty() {
            return Err(CoreError::InvalidEffectTransition {
                from,
                to,
                reason: "HumanApproval requires a non-empty actor".to_string(),
            });
        }
    }
    Ok(())
}

/// Verifies that an idempotent lookup matches the original request payload digest (`REQ-TSK-001`, `REQ-TXN-004`).
pub fn verify_idempotent_lookup(
    existing: &EffectRecord,
    incoming_request_digest: &ContentDigest,
) -> Result<(), CoreError> {
    if &existing.request_digest != incoming_request_digest {
        return Err(CoreError::IdempotencyConflict {
            key: existing.idempotency_key.clone(),
        });
    }
    Ok(())
}
