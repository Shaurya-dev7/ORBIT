//! Loop & Progress-Aware Velocity Watchdog (`REQ-RES-006`) + Active Self-Healing State.
//!
//! Detects exact identical repeats, oscillating/rephrased loops, repeating error cycles,
//! progress-free monologues, and truncation thrashing out-of-band before exhausting budgets.

use std::collections::HashMap;
use std::sync::Mutex;

use orbit_core::{
    CallFingerprint, ContentDigest, LoopIntervention, SelfHealingConfig, TaskId, TaskWatchdogState,
    TrajectoryObservation, WatchdogConfig, WatchdogVerdict,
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

    /// Removes per-task state once a task reaches a terminal state.
    pub fn remove_task(&self, task_id: TaskId) {
        let mut guard = self.states.lock().expect("breaker mutex poisoned");
        guard.remove(&task_id);
    }

    /// Defense-in-depth cap pruning when entries exceed `max_entries`.
    pub fn prune_over_cap(&self, max_entries: usize) {
        let mut guard = self.states.lock().expect("breaker mutex poisoned");
        if guard.len() > max_entries {
            let excess = guard.len() - max_entries;
            let keys: Vec<TaskId> = guard.keys().take(excess).copied().collect();
            for k in keys {
                guard.remove(&k);
            }
        }
    }

    #[must_use]
    pub fn tracked_tasks_len(&self) -> usize {
        self.states.lock().expect("breaker mutex poisoned").len()
    }
}

/// Thread-safe, progress-aware velocity watchdog + graduated self-healing coordinator
/// shared across LLM & Tool gateways.
pub struct VelocityWatchdog {
    config: WatchdogConfig,
    healing: SelfHealingConfig,
    tasks: Mutex<HashMap<TaskId, TaskWatchdogState>>,
    pending_interventions: Mutex<HashMap<TaskId, LoopIntervention>>,
}

impl VelocityWatchdog {
    #[must_use]
    pub fn new(config: WatchdogConfig) -> Self {
        Self {
            config,
            healing: SelfHealingConfig::default(),
            tasks: Mutex::new(HashMap::new()),
            pending_interventions: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn with_self_healing(mut self, healing: SelfHealingConfig) -> Self {
        self.healing = healing;
        self
    }

    #[must_use]
    pub fn healing_config(&self) -> SelfHealingConfig {
        self.healing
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

    pub fn evaluate_observation(
        &self,
        task_id: TaskId,
        obs: TrajectoryObservation,
    ) -> LoopIntervention {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        let entry = guard.entry(task_id).or_default();
        entry.evaluate_observation(obs, &self.healing)
    }

    pub fn is_signature_suppressed(&self, task_id: TaskId, sig: &str) -> bool {
        let guard = self.tasks.lock().expect("watchdog mutex poisoned");
        guard
            .get(&task_id)
            .is_some_and(|entry| entry.is_signature_suppressed(sig))
    }

    pub fn record_progress(&self, task_id: TaskId) {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        if let Some(entry) = guard.get_mut(&task_id) {
            entry.record_progress();
        }
    }

    pub fn record_progress_and_check_recovery(&self, task_id: TaskId) -> bool {
        let mut guard = self.tasks.lock().expect("watchdog mutex poisoned");
        if let Some(entry) = guard.get_mut(&task_id) {
            entry.mark_progress_with_config(&self.healing)
        } else {
            false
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

    pub fn set_pending_intervention(&self, task_id: TaskId, intervention: LoopIntervention) {
        let mut guard = self
            .pending_interventions
            .lock()
            .expect("pending_interventions mutex poisoned");
        guard.insert(task_id, intervention);
    }

    pub fn take_pending_intervention(&self, task_id: TaskId) -> Option<LoopIntervention> {
        let mut guard = self
            .pending_interventions
            .lock()
            .expect("pending_interventions mutex poisoned");
        guard.remove(&task_id)
    }

    /// Removes all watchdog & pending intervention state once a task reaches a terminal state.
    pub fn remove_task(&self, task_id: TaskId) {
        let mut tasks = self.tasks.lock().expect("watchdog mutex poisoned");
        tasks.remove(&task_id);
        drop(tasks);
        let mut pending = self
            .pending_interventions
            .lock()
            .expect("pending_interventions mutex poisoned");
        pending.remove(&task_id);
    }

    /// Defense-in-depth cap pruning when entries exceed `max_entries`.
    pub fn prune_over_cap(&self, max_entries: usize) {
        let mut tasks = self.tasks.lock().expect("watchdog mutex poisoned");
        if tasks.len() > max_entries {
            let excess = tasks.len() - max_entries;
            let keys: Vec<TaskId> = tasks.keys().take(excess).copied().collect();
            for k in keys {
                tasks.remove(&k);
            }
        }
        drop(tasks);
        let mut pending = self
            .pending_interventions
            .lock()
            .expect("pending_interventions mutex poisoned");
        if pending.len() > max_entries {
            let excess = pending.len() - max_entries;
            let keys: Vec<TaskId> = pending.keys().take(excess).copied().collect();
            for k in keys {
                pending.remove(&k);
            }
        }
    }

    #[must_use]
    pub fn tracked_tasks_len(&self) -> usize {
        self.tasks.lock().expect("watchdog mutex poisoned").len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn terminal_eviction_and_cap_free_entries() {
        let breaker = LoopCircuitBreaker::new(3);
        let wd = VelocityWatchdog::new(WatchdogConfig::default());
        let t1 = TaskId::from_uuid(Uuid::new_v4());
        let t2 = TaskId::from_uuid(Uuid::new_v4());
        let digest = ContentDigest::new("0".repeat(64)).expect("digest");

        breaker.check_and_record(t1, &digest).expect("ok");
        breaker.check_and_record(t2, &digest).expect("ok");
        wd.set_pending_intervention(
            t1,
            LoopIntervention::InjectSteeringNudge {
                pattern: orbit_core::SpiralPattern::IdenticalConsecutive,
                tier: 1,
                directive: "steer".into(),
            },
        );
        assert_eq!(breaker.tracked_tasks_len(), 2);

        breaker.remove_task(t1);
        wd.remove_task(t1);
        assert_eq!(breaker.tracked_tasks_len(), 1);
        assert!(wd.take_pending_intervention(t1).is_none());

        breaker.prune_over_cap(0);
        wd.prune_over_cap(0);
        assert_eq!(breaker.tracked_tasks_len(), 0);
        assert_eq!(wd.tracked_tasks_len(), 0);
    }
}
