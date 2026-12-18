# ORBIT — Resource, Budget & Routing Model (`RESOURCE_MODEL.md`)

**Status:** Fixed-point `NanoUsd` hierarchical budgets & atomic reservation implemented in `orbit-core`; Model Router & TPM/RPM rate-limit shaper planned/proposed.

---

## 1. Fixed-Point Accounting (`orbit-core`)

* **Zero Floating Point:** All monetary values use `NanoUsd(u64)` (`1 USD = 1_000_000_000`), validated `<= i64::MAX` (`MAX_SAFE_BUDGET_UNITS`) for SQLite `INTEGER` and PostgreSQL `BIGINT` compatibility.
* **Six Tracked Dimensions:** `cost_nano_usd`, `input_tokens`, `output_tokens`, `model_calls`, `tool_calls`, `runtime_seconds`.
* **Three Nested Scopes:** `Fleet -> Workflow -> Task` (`BudgetHierarchy`).

---

## 2. Atomic Pre-Reservation (`0.00` Overshoot)

1. **`reserve(reservation_id, estimated)`:** Validates all three tiers (`task`, `workflow`, `fleet`) read-only before mutating any tier. If any tier lacks headroom, zero tiers change and `BUDGET_EXCEEDED` is returned.
2. **`settle(reservation_id, actual)`:** Refunds unused reservation (`estimated - actual`), tracks any unexpected provider `overage` (`actual > estimated`) without underflow, and emits `ThresholdCrossed` events once per crossing (`warn_pct`, `restrict_expensive_models_pct`, `hard_stop_pct`).
3. **`release(reservation_id)`:** Refunds 100% of an unexecuted reservation (e.g., pre-dispatch `failed_safe` error).

---

## 3. Planning, Verification & Multi-Model Routing Costs

* **Metered Control Calls:** Planning LLM calls (`PlanningEngine`), replanning calls, and LLM-as-judge verification calls (`VerificationEngine`) MUST pre-reserve and settle against the enclosing `Workflow` budget.
* **Model Fallback & Rate-Limit Shaping:** The `ModelGateway` enforces centralized per-provider TPM/RPM shaping in priority order to prevent `429` storms. When `restrict_expensive_models_pct` is crossed or a primary model hits `CircuitOpen`, `ModelRouter` selects an authorized fallback model without silently violating `ModelRequirements.min_tier`.
