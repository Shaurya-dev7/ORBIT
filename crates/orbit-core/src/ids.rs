//! Strongly-typed domain identifiers and monotonic fencing epoch for `orbit-core`.

use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

macro_rules! define_uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Wraps an existing [`Uuid`] without performing any I/O or randomness.
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Returns the underlying [`Uuid`].
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl From<Uuid> for $name {
            fn from(uuid: Uuid) -> Self {
                Self(uuid)
            }
        }
    };
}

define_uuid_id!(
    /// Immutable identifier of a registered agent blueprint.
    AgentId
);

define_uuid_id!(
    /// Identifier of a workflow grouping coordinated tasks.
    WorkflowId
);

define_uuid_id!(
    /// Identifier of a durable task unit of work.
    TaskId
);

define_uuid_id!(
    /// Identifier of a tracked external side-effect ledger entry.
    EffectId
);

define_uuid_id!(
    /// Identifier of an atomic pre-reservation against a budget hierarchy.
    ReservationId
);

define_uuid_id!(
    /// Identifier of an explicit capability grant.
    GrantId
);

define_uuid_id!(
    /// Unique identifier of a registered external tool.
    ToolId
);

define_uuid_id!(
    /// Identifier of a fan-out / fan-in quorum barrier.
    BarrierId
);

define_uuid_id!(
    /// Identifier of a durable agent mailbox/pub-sub message.
    MessageId
);

define_uuid_id!(
    /// Identifier of a validated or proposed execution plan (`CAP-012`).
    PlanId
);

define_uuid_id!(
    /// Identifier of an assembled cross-model context bundle (`CAP-012`).
    ContextBundleId
);

define_uuid_id!(
    /// Identifier of a verification engine run (`CAP-012`).
    VerificationId
);

define_uuid_id!(
    /// Identifier of a compiled, content-addressed Worker Card (`F2.1`).
    WorkerCardId
);

define_uuid_id!(
    /// Identifier of an evidence-only cross-family verifier attestation (`F2.2`).
    AttestationId
);

define_uuid_id!(
    /// Identifier of a one-shot deterministic Gatekeeper capability release token (`F2.2`).
    ReleaseTokenId
);

define_uuid_id!(
    /// Identifier of a human-gated trust-tier promotion request (`F2.3`).
    PromotionRequestId
);

define_uuid_id!(
    /// Identifier of a policy-guarded Worker Card cron/interval schedule (`F2.3`).
    ScheduleId
);

define_uuid_id!(
    /// Identifier of a one-command Smart Goal Runner execution.
    GoalId
);

define_uuid_id!(
    /// Identifier of an immutable signed Run Receipt (`orbit.receipt.v1`).
    ReceiptId
);

define_uuid_id!(
    /// Identifier of an audited scoped recovery execution (`recovery_executions`).
    RecoveryId
);

/// Monotonic fencing epoch assigned to each task execution attempt (`attempt_epoch`).
///
/// Tasks start at `AttemptEpoch::ZERO` (`0`) upon admission (`Created -> Queued`)
/// and increment by `1` exclusively on `Queued -> Running`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct AttemptEpoch(u64);

impl AttemptEpoch {
    /// Initial epoch (`0`) before a task has ever been dispatched.
    pub const ZERO: Self = Self(0);

    /// Constructs an [`AttemptEpoch`] from a raw `u64`.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw `u64` epoch value.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the next monotonic epoch (`self + 1`), failing on `u64` overflow.
    pub fn next(self) -> Result<Self, CoreError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(CoreError::EpochOverflow { current: self })
    }

    /// Verifies that `presented` matches `self` (the authoritative current epoch).
    ///
    /// - `presented < self` -> `CoreError::StaleEpoch`
    /// - `presented > self` -> `CoreError::InvalidEpoch`
    pub fn verify(self, presented: Self) -> Result<(), CoreError> {
        if presented < self {
            return Err(CoreError::StaleEpoch {
                expected: self,
                presented,
            });
        }
        if presented > self {
            return Err(CoreError::InvalidEpoch {
                expected: self,
                presented,
            });
        }
        Ok(())
    }
}

impl fmt::Display for AttemptEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<u64> for AttemptEpoch {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

/// Monotonic sequence number for the append-only causal event journal (`REQ-REP-001`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct EventSeq(u64);

impl EventSeq {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Result<Self, CoreError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or_else(|| CoreError::InvalidIdentifier {
                reason: "event sequence number overflow".to_string(),
            })
    }
}

impl fmt::Display for EventSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Maximum byte length for [`IdempotencyKey`] and [`StepKey`].
pub const MAX_KEY_LEN: usize = 256;

fn validate_bounded_key(raw: &str, label: &str) -> Result<(), CoreError> {
    if raw.is_empty() {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("{label} cannot be empty"),
        });
    }
    if raw.len() > MAX_KEY_LEN {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("{label} length {} exceeds max {MAX_KEY_LEN}", raw.len()),
        });
    }
    if raw.contains('\0') || raw.chars().any(char::is_control) {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("{label} contains null or control characters"),
        });
    }
    Ok(())
}

/// Caller-provided or runtime-generated idempotency key (`REQ-TSK-001`, `REQ-TXN-004`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Validates and constructs an [`IdempotencyKey`] (non-empty, <= 256 bytes, no control chars).
    pub fn new(raw: impl Into<String>) -> Result<Self, CoreError> {
        let s = raw.into();
        validate_bounded_key(&s, "idempotency_key")?;
        Ok(Self(s))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Deterministic step identifier within a task's checkpointed execution (`REQ-REC-003`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StepKey(String);

impl StepKey {
    /// Validates and constructs a [`StepKey`] (non-empty, <= 256 bytes, no control chars).
    pub fn new(raw: impl Into<String>) -> Result<Self, CoreError> {
        let s = raw.into();
        validate_bounded_key(&s, "step_key")?;
        Ok(Self(s))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StepKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated 64-character lowercase hexadecimal SHA-256 content digest.
///
/// Hashing itself happens at the I/O edge; `orbit-core` validates structure only.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentDigest(String);

impl ContentDigest {
    /// Validates a 64-character lowercase hex SHA-256 digest string.
    pub fn new(raw: impl Into<String>) -> Result<Self, CoreError> {
        let s = raw.into();
        if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(CoreError::InvalidIdentifier {
                reason: "content digest must be a 64-character lowercase hex SHA-256 string"
                    .to_string(),
            });
        }
        Ok(Self(s))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
