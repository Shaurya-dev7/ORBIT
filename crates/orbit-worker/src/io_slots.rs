//! Zero-compute async LLM/HTTP I/O slot offloading (`step.ai.infer()` pattern).
//!
//! Releases the scarce local compute concurrency permit while awaiting slow remote
//! HTTP/SSE LLM responses, bounded by a separate higher `max_inflight_io_waits` limit.

use std::future::Future;
use std::sync::Arc;

use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Error returned when an [`IoSlotPool`] permit cannot be acquired.
#[derive(Debug, Error)]
pub enum IoWaitPermitError {
    #[error("compute semaphore closed")]
    ComputeClosed,
    #[error("io-wait semaphore closed")]
    IoWaitClosed,
}

/// Dual-semaphore pool separating active compute slots from parked async LLM I/O waits.
#[derive(Debug, Clone)]
pub struct IoSlotPool {
    compute: Arc<Semaphore>,
    io_waits: Arc<Semaphore>,
    max_concurrency: usize,
    max_inflight_io_waits: usize,
}

impl IoSlotPool {
    /// Creates a new pool with `max_concurrency` compute permits and
    /// `max_inflight_io_waits` parked I/O permits (clamped to at least `max_concurrency`).
    #[must_use]
    pub fn new(max_concurrency: usize, max_inflight_io_waits: usize) -> Self {
        let compute_cap = max_concurrency.max(1);
        let io_cap = max_inflight_io_waits.max(compute_cap);
        Self {
            compute: Arc::new(Semaphore::new(compute_cap)),
            io_waits: Arc::new(Semaphore::new(io_cap)),
            max_concurrency: compute_cap,
            max_inflight_io_waits: io_cap,
        }
    }

    #[must_use]
    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    #[must_use]
    pub fn max_inflight_io_waits(&self) -> usize {
        self.max_inflight_io_waits
    }

    #[must_use]
    pub fn available_compute_permits(&self) -> usize {
        self.compute.available_permits()
    }

    #[must_use]
    pub fn available_io_permits(&self) -> usize {
        self.io_waits.available_permits()
    }

    /// Acquires an active compute slot permit.
    pub async fn acquire_compute(&self) -> Result<OwnedSemaphorePermit, IoWaitPermitError> {
        Arc::clone(&self.compute)
            .acquire_owned()
            .await
            .map_err(|_| IoWaitPermitError::ComputeClosed)
    }

    /// Releases `compute_permit` while awaiting `fut` (holding a separate higher-capacity
    /// I/O wait permit instead), then re-acquires and returns a compute permit once `fut` completes.
    pub async fn park_during_io<F, T>(
        &self,
        compute_permit: OwnedSemaphorePermit,
        fut: F,
    ) -> Result<(T, OwnedSemaphorePermit), IoWaitPermitError>
    where
        F: Future<Output = T>,
    {
        let io_permit = Arc::clone(&self.io_waits)
            .acquire_owned()
            .await
            .map_err(|_| IoWaitPermitError::IoWaitClosed)?;
        drop(compute_permit);
        let output = fut.await;
        drop(io_permit);
        let resumed = self.acquire_compute().await?;
        Ok((output, resumed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn park_during_io_runs_six_200ms_waits_concurrently_with_two_compute_slots() {
        let pool = Arc::new(IoSlotPool::new(2, 8));
        let max_parked = Arc::new(AtomicUsize::new(0));
        let currently_parked = Arc::new(AtomicUsize::new(0));

        let start = Instant::now();
        let mut handles = Vec::new();
        for i in 0..6usize {
            let pool = Arc::clone(&pool);
            let max_parked = Arc::clone(&max_parked);
            let currently_parked = Arc::clone(&currently_parked);
            handles.push(tokio::spawn(async move {
                let permit = pool.acquire_compute().await.expect("compute permit");
                let (val, _resumed) = pool
                    .park_during_io(permit, async {
                        let cur = currently_parked.fetch_add(1, Ordering::SeqCst) + 1;
                        max_parked.fetch_max(cur, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        currently_parked.fetch_sub(1, Ordering::SeqCst);
                        i * 10
                    })
                    .await
                    .expect("parked io");
                val
            }));
        }

        let mut results = Vec::new();
        for h in handles {
            results.push(h.await.expect("join"));
        }
        let elapsed = start.elapsed();

        assert_eq!(results, vec![0, 10, 20, 30, 40, 50]);
        assert!(
            max_parked.load(Ordering::SeqCst) >= 4,
            "expected >=4 concurrent parked IO waits, got {}",
            max_parked.load(Ordering::SeqCst)
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "expected parallel IO wait < 500ms, got {elapsed:?}"
        );
        assert_eq!(pool.available_compute_permits(), 2);
        assert_eq!(pool.available_io_permits(), 8);
    }
}
