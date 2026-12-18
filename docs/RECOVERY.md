# ORBIT — Crash Recovery & Side-Effect Safety (`RECOVERY.md`)

**Status:** Core FSM, `AttemptEpoch` fencing, `CheckpointRecord` validation, and `EffectRecord` (`OUTCOME_UNKNOWN`) FSM implemented in `orbit-core`; runtime supervisor & `SIGKILL` chaos suite planned in Phase 2.

---

## 1. Recovery Guarantees (Honest Contract)

* **Guaranteed:** Deterministic runtime control, monotonic `attempt_epoch` fencing against zombie workers, `$0` replay of already-committed `CheckpointRecord` steps/LLM responses, and `0` silent duplicate retries on `OUTCOME_UNKNOWN` external effects.
* **Not Claimed:** Bit-identical fresh live LLM outputs or universal rollback of arbitrary third-party APIs.

---

## 2. Worker Crash vs. Semantic Task Failure vs. Replanning

| Failure Type | Detection | Kernel Action |
| :--- | :--- | :--- |
| **Worker Crash (`SIGKILL` / Freeze / OOM)** | Heartbeat lease expires or process exits | `Running -> Recovering -> Queued` (no replanning). Next dispatch increments `attempt_epoch += 1`. Zombie writes with `epoch < current` are rejected (`STALE_EPOCH`). |
| **Mid-Effect Crash (`IN_FLIGHT`)** | Worker lost while effect is `in_flight` | Effect transitions to `outcome_unknown`. Kernel invokes read-only `ProviderReconciler` or pauses task (`PAUSED`) for `orbit approve`. `BlindRetryForbidden` blocks direct re-execution. |
| **Corrupt / Incompatible Checkpoint** | `validate_for_resume()` fails | Non-retryable `CHECKPOINT_CORRUPT` or `CHECKPOINT_INCOMPATIBLE`; task transitions to `FAILED`. |
| **Semantic / Model Failure (Phase 3)** | Task fails terminally or `VerificationEngine` returns `REPLAN` | `Orchestrator` preserves completed upstream `Artifact` digests and invokes `PlanningEngine` (up to `max_replans`) to generate a revised downstream DAG. |

---

## 3. Runtime Restart Recovery

On `orbitd` restart, the kernel reloads all non-terminal tasks (`created`, `queued`, `running`, `waiting_sync`, `paused`, `recovering`), active `PlanProposal` DAGs, `BudgetHierarchy` reservations, and `EffectRecord` ledgers from SQLite WAL (`>= 3.51.3`) / PostgreSQL, transitioning interrupted `running` tasks to `recovering`.
