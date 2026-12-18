//! Loop & Progress-Aware Velocity Watchdog (`REQ-RES-006`).
//!
//! Detects exact identical repeats, oscillating/rephrased loops, and zero-progress
//! spend/call stalls out-of-band before exhausting budgets.

use std::collections::HashMap;
use std::sync::Mutex;

use orbit_core::{
    CallFingerprint, ContentDigest, TaskId, TaskWatchdogState, WatchdogConfig, WatchdogVerdict,
};

/// Error returned when a task repeats the identical LLM request too many times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CircuitBreakerTripped {
    pub task_id: TaskId,
    pub consecutive_count: u32,
    pub max_identical_calls: u32,
}

#[derive(Default)]
struct TaskLoopState {
    last_digest: Option<ContentDigest>,
    consecutive_count: u32,
}

/// Thread-safe per-task loop circuit breaker.
pub struct LoopCircuitBreaker {
    max_identical_calls: u32,
    states: Mutex<HashMap<TaskId, TaskLoopState>>,
}

impl LoopCircuitBreaker {
    /// Creates a breaker that allows up to `max_identical_calls` consecutive identical
    /// calls before tripping on the next (`max_identical_calls + 1`) identical call.
    #[must_use]
    pub fn new(max_identical_calls: u32) -> Self {
        Self {
            max_identical_calls: max_identical_calls.max(1),
            states: Mutex::new(HashMap::new()),
        }
    }

    /// Records a request digest for `task_id` and returns `Err` if it exceeds `max_identical_calls`.
    pub fn check_and_record(
        &self,
        task_id: TaskId,
        request_digest: &ContentDigest,
    ) -> Result<(), CircuitBreakerTripped> {
        let mut guard = self.states.lock().expect("breaker mutex poisoned");
        let entry = guard.entry(task_id).or_default();

        if entry.last_digest.as_ref() == Some(request_digest) {
            entry.consecutive_count += 1;
        } else {
            entry.last_digest = Some(request_digest.clone());
            entry.consecutive_count = 1;
        }

        if entry.consecutive_count > self.max_identical_calls {
            return Err(CircuitBreakerTripped {
                task_id,
                consecutive_count: entry.consecutive_count,
                max_identical_calls: self.max_identical_calls,
            });
        }
        Ok(())
    }
}

/// Thread-safe, progress-aware velocity watchdog shared across LLM & Tool gateways.
pub struct VelocityWatchdog {
    config: WatchdogConfig,
    tasks: Mutex<HashMap<TaskId, TaskWatchdogState>>,
}

impl VelocityWatchdog {
    #[must_use]
    pub fn new(config: WatchdogConfig) -> Self {
        Self {
            config,
            tasks: Mutex::new(HashMap::new()),
        }
    }

    pub fn evaluate_call(
        &self,
        task_id: TaskId,
        fp: CallFingerprint,
        estimated_spend_nano_usd: u64,
    ) -> WatchdogVerdict {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        let entry = guard.entry(task_id).or_default();
        entry.evaluate_call(&self.config, fp, estimated_spend_nano_usd)
    }

    pub fn record_progress(&self, task_id: TaskId) {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        if let Some(entry) = guard.get_mut(&task_id) {
            entry.record_progress();
        }
    }

    pub fn record_settled_spend(
        &self,
        task_id: TaskId,
        actual_nano_usd: u64,
        estimated_nano_usd: u64,
    ) {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        if let Some(entry) = guard.get_mut(&task_id) {
            entry.record_settled_spend(actual_nano_usd, estimated_nano_usd);
        }
    }
}
