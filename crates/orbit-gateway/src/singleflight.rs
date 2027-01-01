//! Tenant-scoped, cancellation-safe in-flight `SingleFlight` coalescer (`P4.1`).
//!
//! Uses `tokio::sync::watch` instead of `broadcast` so concurrent/late followers never miss
//! a completion notification or suffer lag drops. An RAII `FlightCleanupGuard` guarantees
//! map entries are removed on completion, error, cancellation, or panic (`inflight_count == 0`).

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

/// Point-in-time telemetry snapshot for [`SingleFlight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleFlightStats {
    pub flights_started: u64,
    pub coalesced_hits: u64,
    pub inflight_count: usize,
}

/// Outcome returned by [`SingleFlight::run_shared`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleFlightOutcome<V> {
    pub value: V,
    pub coalesced: bool,
    pub shared_waiters: usize,
}

struct FlightEntry<V, E> {
    rx: watch::Receiver<Option<Result<V, E>>>,
    waiters: Arc<AtomicUsize>,
}

struct FlightCleanupGuard<K: Eq + Hash + Clone, V, E> {
    key: K,
    map: Arc<Mutex<HashMap<K, FlightEntry<V, E>>>>,
    tx: Option<watch::Sender<Option<Result<V, E>>>>,
}

impl<K: Eq + Hash + Clone, V, E> Drop for FlightCleanupGuard<K, V, E> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            guard.remove(&self.key);
        }
        // If `tx` was not taken by a normal finish, dropping it closes the watch channel so
        // waiting followers wake up immediately and never deadlock on leader panic/cancel.
        let _ = self.tx.take();
    }
}

/// Generic in-flight request coalescer (never caches across sequential calls).
pub struct SingleFlight<K, V, E = String> {
    flights: Arc<Mutex<HashMap<K, FlightEntry<V, E>>>>,
    flights_started: Arc<AtomicU64>,
    coalesced_hits: Arc<AtomicU64>,
}

impl<K, V, E> Default for SingleFlight<K, V, E> {
    fn default() -> Self {
        Self {
            flights: Arc::new(Mutex::new(HashMap::new())),
            flights_started: Arc::new(AtomicU64::new(0)),
            coalesced_hits: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl<K, V, E> Clone for SingleFlight<K, V, E> {
    fn clone(&self) -> Self {
        Self {
            flights: Arc::clone(&self.flights),
            flights_started: Arc::clone(&self.flights_started),
            coalesced_hits: Arc::clone(&self.coalesced_hits),
        }
    }
}

impl<K, V, E> SingleFlight<K, V, E>
where
    K: Eq + Hash + Clone + Send + 'static,
    V: Clone + Send + Sync + 'static,
    E: Clone + Send + Sync + 'static,
{
    #[must_use]
    pub fn new() -> Self {
        Self {
            flights: Arc::new(Mutex::new(HashMap::new())),
            flights_started: Arc::new(AtomicU64::new(0)),
            coalesced_hits: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub fn stats(&self) -> SingleFlightStats {
        let inflight_count = self.flights.lock().map(|g| g.len()).unwrap_or(0);
        SingleFlightStats {
            flights_started: self.flights_started.load(Ordering::Relaxed),
            coalesced_hits: self.coalesced_hits.load(Ordering::Relaxed),
            inflight_count,
        }
    }

    /// Executes `f` once for all concurrent callers sharing `key`.
    ///
    /// - The leader task is spawned with an RAII cleanup guard so cancelling a single caller
    ///   (including the original requester) never leaves followers deadlocked or leaks entries.
    /// - Once the flight settles, `key` is removed immediately so later sequential calls run fresh.
    pub async fn run_shared<F, Fut>(
        &self,
        key: K,
        f: F,
    ) -> Result<SingleFlightOutcome<V>, Option<E>>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<V, E>> + Send + 'static,
    {
        let (mut rx, waiters, is_leader) = {
            let mut guard = self.flights.lock().expect("singleflight lock poisoned");
            if let Some(existing) = guard.get(&key) {
                existing.waiters.fetch_add(1, Ordering::AcqRel);
                self.coalesced_hits.fetch_add(1, Ordering::Relaxed);
                (existing.rx.clone(), Arc::clone(&existing.waiters), false)
            } else {
                let (tx, rx) = watch::channel(None);
                let waiters = Arc::new(AtomicUsize::new(1));
                guard.insert(
                    key.clone(),
                    FlightEntry {
                        rx: rx.clone(),
                        waiters: Arc::clone(&waiters),
                    },
                );
                self.flights_started.fetch_add(1, Ordering::Relaxed);

                let map_clone = Arc::clone(&self.flights);
                let key_clone = key.clone();
                tokio::spawn(async move {
                    let mut cleanup = FlightCleanupGuard {
                        key: key_clone,
                        map: map_clone,
                        tx: Some(tx),
                    };
                    let res = f().await;
                    if let Ok(mut g) = cleanup.map.lock() {
                        g.remove(&cleanup.key);
                    }
                    if let Some(sender) = cleanup.tx.take() {
                        let _ = sender.send(Some(res));
                    }
                });

                (rx, waiters, true)
            }
        };

        loop {
            if let Some(res) = rx.borrow().clone() {
                let total_waiters = waiters.load(Ordering::Acquire);
                return res
                    .map(|value| SingleFlightOutcome {
                        value,
                        coalesced: !is_leader,
                        shared_waiters: total_waiters,
                    })
                    .map_err(Some);
            }
            if rx.changed().await.is_err() {
                // Sender dropped without a value (e.g., leader task panicked).
                return Err(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::time::{sleep, Duration};

    #[tokio::test]
    async fn coalesces_concurrent_same_key_and_clears_map() {
        let sf: SingleFlight<String, String, String> = SingleFlight::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..20 {
            let sf_c = sf.clone();
            let calls_c = Arc::clone(&calls);
            handles.push(tokio::spawn(async move {
                sf_c.run_shared("tenant-a::k1".to_string(), move || async move {
                    calls_c.fetch_add(1, Ordering::SeqCst);
                    sleep(Duration::from_millis(30)).await;
                    Ok("shared-result".to_string())
                })
                .await
                .unwrap()
            }));
        }
        let mut coalesced = 0usize;
        for h in handles {
            let out = h.await.unwrap();
            assert_eq!(out.value, "shared-result");
            if out.coalesced {
                coalesced += 1;
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(coalesced, 19);
        assert_eq!(sf.stats().inflight_count, 0);
    }

    #[tokio::test]
    async fn leader_cancel_does_not_deadlock_followers() {
        let sf: SingleFlight<String, String, String> = SingleFlight::new();
        let sf_l = sf.clone();
        let leader = tokio::spawn(async move {
            sf_l.run_shared("k-cancel".to_string(), || async {
                sleep(Duration::from_millis(40)).await;
                Ok("ok-after-leader-cancel".to_string())
            })
            .await
        });
        sleep(Duration::from_millis(5)).await;
        let sf_f = sf.clone();
        let follower = tokio::spawn(async move {
            sf_f.run_shared("k-cancel".to_string(), || async {
                unreachable!("follower must not run leader closure")
            })
            .await
        });
        sleep(Duration::from_millis(5)).await;
        leader.abort();
        let res = follower.await.unwrap().unwrap();
        assert_eq!(res.value, "ok-after-leader-cancel");
        assert!(res.coalesced);
        assert_eq!(sf.stats().inflight_count, 0);
    }
}
