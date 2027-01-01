# ORBIT Gateway Intelligence & Resilience

- **3-Tier Cross-Family Verification Cascade (`P0.2`):** Tier 1 deterministic Rust checks -> Tier 2 small per-source verifier -> Tier 3 multi-candidate cross-family LLM judge failover (`strict_cross_family`, `small_verifier_model_id`).
- **Cache-Safe Breakpoint Compaction (`P1.1`):** Preserves indivisible tool-call/tool-result spans, metadata-only pinning, EMA token calibration, and bounded LRU prefix affinity.
- **AIMD Health & RAII `ProbeLease` (`P1.2`):** Adaptive per-provider concurrency (`min_limit`..`max_limit`), automatic `HalfOpen` probe release on cancel/4xx, proactive `200 OK` cooldown broadcast via typed `pg_notify`.
- **Soft-Budget Graceful Downgrade (`P1.2`):** Set `soft_downgrade_ratio` and `soft_downgrade_model_id` on `BudgetLimits` to route to a cheaper model before hitting the hard `100%` `402` wall (`INV-04`).
- **`SingleFlight` Coalescing (`P4.1`):** Collapses concurrent identical requests per tenant/project (`x-orbit-singleflight: true` / `x-orbit-coalesced: true`). Never coalesces mutating tools (`INV-05`).
