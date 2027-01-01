# Upgrading ORBIT (`v1.0.2` → `v1.1.0`)

`v1.1.0` is **100% backwards-compatible** with `v1.0.2`. All new DTO/config fields use `#[serde(default)]`.

## Additive Database Migrations

Migrations run automatically on `orbitd` startup:

- **SQLite:**
  - `0040_value_provenance.sql` — `value_provenance` table for CaMeL value-level provenance
  - `0041_hotpath_indexes.sql` — composite indexes for SQL `GROUP BY` metrics & hot-path queries
- **PostgreSQL (RLS fail-closed):**
  - `0033_value_provenance.sql` — `value_provenance` table with `ENABLE`/`FORCE ROW LEVEL SECURITY`
  - `0034_hotpath_indexes.sql` — composite indexes for SQL `GROUP BY` metrics & hot-path queries

## Opt-In `v1.1` Features

- **Developer DX (`P0.1`):** `OrbitApp` (`@app.agent` / `@app.step` in Python; `app.agent` / `app.step` / `app.effect` in TypeScript), `OrbitLangGraphSaver`, `OrbitOpenAIAgentsRunner`, `auto_short_circuit_simple`, `auto_inject_parent_context`.
- **Verification Cascade (`P0.2`):** `strict_cross_family`, `small_verifier_model_id`, `strict_numeric_grounding`.
- **Cache-Safe Compaction (`P1.1`):** Indivisible tool-call/tool-result spans, EMA token calibration, bounded LRU prefix affinity.
- **Resilience & Soft Budgets (`P1.2`):** RAII `ProbeLease`, AIMD per-provider concurrency, typed reconnecting `pg_notify` cooldown sync, `soft_downgrade_ratio` / `soft_downgrade_model_id` on `BudgetLimits`.
- **CaMeL Provenance & MCP Quarantine (`P2.1`):** `ProvenanceEnforcementMode::ValueLevel`, `POST /v1/tasks/{task_id}/provenance/declassify`, automatic poisoning quarantine (`403 TOOL_DESCRIPTION_POISONED`).
- **Hardware Sandboxes (`P3.1`):** `SandboxRuntimeBackend::Auto` (`Firecracker` -> `GvisorRunsc` -> hardened `OciDefault`/`Wasm`), `require_hardware_isolation`, `gateway_socket_only`.
- **`SingleFlight` & Offline Guide (`P4.1`–`P4.2`):** Tenant-scoped `SingleFlight` coalescer and embedded `orbit guide [topic]`.
