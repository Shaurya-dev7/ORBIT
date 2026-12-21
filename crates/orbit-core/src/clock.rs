//! Pure, zero-I/O deterministic clock abstraction & virtual time-skipping clock (`orbit-core`).
//!
//! `orbit-core` never reads the OS system clock; production crates (`orbit-state`,
//! `orbit-worker`, `orbit-gateway`, `orbit-api`) provide `SystemClock`, while tests can
//! inject [`VirtualClock`] to jump days/weeks forward in microseconds without `sleep()`.

use std::sync::RwLock;

use time::{Duration, OffsetDateTime};

/// Abstract time source injected into ORBIT runtime services.
pub trait OrbitClock: Send + Sync + std::fmt::Debug {
    fn now(&self) -> OffsetDateTime;
}

/// Deterministic, thread-safe time-skipping clock for zero-sleep tests (`orbit-core`).
#[derive(Debug)]
pub struct VirtualClock {
    current: RwLock<OffsetDateTime>,
}

impl VirtualClock {
    #[must_use]
    pub fn new(start: OffsetDateTime) -> Self {
        Self {
            current: RwLock::new(start),
        }
    }

    /// Advances the virtual clock strictly forward by `delta` (non-positive deltas are no-ops)
    /// and returns the resulting timestamp.
    pub fn advance(&self, delta: Duration) -> OffsetDateTime {
        let mut guard = self
            .current
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if delta > Duration::ZERO {
            *guard += delta;
        }
        *guard
    }

    /// Sets the virtual clock to an explicit timestamp.
    pub fn set(&self, ts: OffsetDateTime) {
        let mut guard = self
            .current
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = ts;
    }
}

impl OrbitClock for VirtualClock {
    fn now(&self) -> OffsetDateTime {
        *self
            .current
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
