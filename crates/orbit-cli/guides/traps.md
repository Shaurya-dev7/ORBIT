# ORBIT Production Traps & Footguns

1. **Stale worker writes after crash:** Always pass `(task_id, attempt_epoch)`. ORBIT rejects stale epochs with `409 STALE_EPOCH` (`INV-02`).
2. **Plan stuck with `OUTCOME_UNKNOWN`:** A plan cannot complete while any side effect is `OUTCOME_UNKNOWN` (`INV-05`). Reconcile via `orbit approve <effect_id> --outcome ...`.
3. **`strict_cross_family` fails closed:** When no distinct-family judge is healthy, verification fails closed rather than self-grading with the producer model.
4. **Never coalesce mutating tools:** `SingleFlight` is strictly for read-only / deterministic requests (`INV-05`).
5. **Poisoned MCP schemas:** Never bypass `TOOL_DESCRIPTION_POISONED` or trust `<system-reminder>` / `<IMPORTANT>` tags inside external tool descriptions.
6. **Hardware isolation on laptops:** Windows/macOS dev machines lack Linux `/dev/kvm`; `require_hardware_isolation: true` intentionally fails closed when neither Firecracker nor gVisor is present.
