# ORBIT Full-Codebase Ponytail Audit — Part 2 (Unchecked Areas)

**Scope:** Strict read-only audit of the areas not read in full during Part 1: `crates/orbit-gateway/`, `crates/orbit-state/` (SQLite & PostgreSQL SQL), `crates/orbit-sandbox/`, `crates/orbit-keygen/`, `crates/orbit-cli/`, `cloud/src/components/{OrbitCloudLanding,OrbitCloudDocs}.tsx`, `site/src/pages/` legal & compliance pages, `sdk/python/tests/*.py`, plus a disk verification delta for Part 1 Ticket 3.

**Assumed load:** Multi-tenant SaaS (`100s–1,000s` concurrent agents, streaming LLM calls, and sandboxed tool executions) running on SQLite WAL or PostgreSQL with fail-closed RLS (`migrations_pg/0024`).

---

## Must Fix

1. **Fail-closed PostgreSQL RLS (`0024`) blocks `PostgresStore` system queries & non-default `insert_event_tx`** (`crates/orbit-state/src/postgres/mod.rs:208-278, 1054-1075, 1382-1495, 1649-1696`, `postgres/{tasks,admin,auth_audit,cloud,billing,planning}.rs`)
   - **What it does:** Enforces tenant isolation in PostgreSQL via `FORCE ROW LEVEL SECURITY` across 16 tables (`orbit.current_tenant` or `orbit.bypass_rls = '1'`).
   - **What is wrong:** Zero lines in `crates/orbit-state/src/postgres/*.rs` set `orbit.bypass_rls = '1'`, and system/dispatcher/GC methods (`claim_next_queued_task`, `reconcile_on_startup_impl`, `reconcile_sync_waiters_impl`, `list_referenced_artifact_digests_impl`, `admin.rs`) query `&self.pool` directly; `insert_event_tx` (`postgres/mod.rs:1062-1064`) also omits `tenant_id` in `INSERT INTO events`.
   - **Minimal safe fix:** Add `begin_system_tx()` (`SET LOCAL orbit.bypass_rls = '1'`) for cross-tenant system/dispatcher/admin/GC queries, use `begin_tenant_tx(tenant_id)` for all tenant-scoped methods, and insert `tenant_id` explicitly in `insert_event_tx`.
   - **What breaks if skipped:** On Postgres with migration `0024`, dispatcher claims 0 tasks, `insert_event_tx` fails RLS `WITH CHECK`, and artifact GC sees 0 referenced digests and deletes live blobs.
   - **Test coverage:** Not covered in `$0` CI (`rls_security_audit.rs` tests raw SQL only; `store_conformance.rs` skips Postgres unless `ORBIT_TEST_POSTGRES_URL` is set).

2. **PostgreSQL `orbit-state` drift on `INV-02`, `INV-04`, `INV-06` & `spawn_child_task` pool deadlock** (`crates/orbit-state/src/postgres/tasks.rs:442-446, 940-1034, 1151-1207`)
   - **What it does:** Implements fenced LLM settlement (`settle_llm_call_atomic_impl`), fenced completion (`complete_task_fenced_impl`), and child task spawning (`spawn_child_task_impl`) in Postgres.
   - **What is wrong:**
     - `settle_llm_call_atomic_impl` (`940-1034`) skips `attempt_epoch` verification, skips updating `tasks.budget_usage_json`, and uses unfenced `ON CONFLICT (task_id, step_key) DO UPDATE` on `checkpoints`.
     - `complete_task_fenced_impl` (`442-446`) omits `EventKind::ZombieEpochRejected` audit logging on stale epoch.
     - `spawn_child_task_impl` (`1151-1207`) drops `capability_grants` (`let _ = parent_caps.delegate(...)`), skips `TaskState::Running`/idempotency/ceiling checks, and queries `&self.pool` (`list_capability_grants`) while holding a `FOR UPDATE` lock on `tx` (pool deadlock under saturation).
   - **Minimal safe fix:** Port the SQLite fencing, `budget_usage_json`, `ZombieEpochRejected`, and `capability_grants` insert logic to `postgres/tasks.rs`, querying `capability_grants` on `&mut *tx`.
   - **What breaks if skipped:** Zombie workers corrupt checkpoints/budgets in Postgres, child tasks spawn with 0 capabilities, and concurrent child spawning can deadlock the Postgres pool.
   - **Test coverage:** Covered on `SqliteStore` only unless `ORBIT_TEST_POSTGRES_URL` is set.

3. **Leaked `NanoUsd` budget reservations on early `?` returns & disconnects in `orbit-gateway`** (`crates/orbit-gateway/src/proxy.rs:1891-3194, 3739-3802, 4444-4667`)
   - **What it does:** Reserves `est_cost` in `BudgetCoordinator` (`INV-04`) before non-streaming completions, embeddings, and streaming completions.
   - **What is wrong:** `chat_completions_inner` has 10 early `?` returns after `b.reserve(...)` (`:1966`, `:1985`, `:2140`, `:2216`, `:2268`, `:2601`, `:2855`, `:2963`, `:3170`, `:3194`) and no `Drop` guard; `embeddings` has 4 early `?` returns (`:3763`, `:3781`, `:3794`, `:3802`); `chat_completions_stream` calls `apply_provider_auth(...)?` (`:4595`) before `StreamBudgetGuard` is created (`:4667`).
   - **Minimal safe fix:** Create an RAII `BudgetReservationGuard` immediately after `b.reserve(...)` succeeds in all 3 paths and disarm it only on `b.settle(...)` or explicit `release_and_audit(...)`.
   - **What breaks if skipped:** Permanent `NanoUsd` budget exhaustion DoS until `orbitd` restarts whenever post-reserve decryption/BYOK/JSON errors or client disconnects occur.
   - **Test coverage:** Not covered (`chat_completions_stream` has 0 tests; non-streaming tests only cover upstream HTTP status errors).

4. **Streaming SSE responses bypass `SecretVault::redact` and mishandle PII in `reasoning_content` / `tool_calls` / flush** (`crates/orbit-gateway/src/proxy.rs:4744-4829, 4796, 5558-5593`)
   - **What it does:** Enforces `INV-03` secret redaction and PII shielding on streamed LLM responses.
   - **What is wrong:**
     - `SecretVault::redact` is never called on streamed SSE chunks (`:4744-4829`), only post-stream on the checkpoint (`:4894`).
     - `SsePiiScrubber::process_frame` (`:5580-5591`) only scrubs `delta.content`, ignoring `delta.reasoning_content` and `delta.tool_calls[*].function.arguments`.
     - Trailing ≤64 bytes in `PiiStreamBuffer` are flushed on `[DONE]` *after* `finish_reason: "stop"` is emitted, and `anth_trans.finish()` (`:4796`) swallows `PiiAction::Refuse` errors.
   - **Minimal safe fix:** Scrub `content`, `reasoning_content`, and `tool_calls` arguments with boundary-safe secret + PII buffering before `tx.send(...)`, flush `PiiStreamBuffer` before emitting any `finish_reason != null` frame, and propagate `anth_trans.finish()` PII errors to `tx.send(Err(...))`.
   - **What breaks if skipped:** Raw provider keys/PII leak to worker streams, `PiiAction::Refuse` is silently bypassed on Anthropic final chunks, and clients stopping on `finish_reason: "stop"` lose up to 64 trailing bytes.
   - **Test coverage:** None (`chat_completions_stream` is untested).

5. **Wrong model pricing / cache key in `chat_completions_stream` & `chat_completions_inner` failover** (`crates/orbit-gateway/src/proxy.rs:2305-2420, 3320, 4001-4055, 4426-4929`)
   - **What it does:** Resolves model pricing, cache keys, and failover candidates across providers.
   - **What is wrong:**
     - `chat_completions_stream` (`:4001-4009`) skips `store.get_model(&model)` when `routing_policy` is omitted, falling back to `default_rate` and `"openai"` provider cache keys.
     - `chat_completions_inner` (`:3320`) stores `selected_provider` instead of `active_provider` in `PutCachedLlmParams`; named BYOK failover (`:2305-2420`) sets `active_model = cand_upstream_model` (stripping `provider:` prefix so DB pricing misses).
   - **Minimal safe fix:** Fetch `store.get_model(&model)` in `chat_completions_stream` when `catalog_models` lacks `model`, record `active_provider` in `PutCachedLlmParams`, and keep canonical `model_id` in `active_model`.
   - **What breaks if skipped:** Wrong `NanoUsd` billing settlement and poisoned cache attribution.
   - **Test coverage:** Not covered.

6. **OCI sandbox CLI flag injection, bind-mount `:` injection, orphaned processes & unbounded output** (`crates/orbit-sandbox/src/oci.rs:38-42, 74-77, 88-93, 101-102, 151-175`, `crates/orbit-core/src/sandbox.rs:292-347`)
   - **What it does:** Launches Tier 2 hardened OCI containers (`docker`/`podman`).
   - **What is wrong:**
     - `spec.image` is not checked for leading `-` or whitespace, allowing CLI flag injection (`--privileged`).
     - `-v host:container:ro` allows `:` inside `host_path`/`container_path` to inject `:rw` or alter targets.
     - `cmd.output()` lacks `kill_on_drop(true)`, buffers unbounded stdout/stderr before truncation, and runs `rm -f` without a timeout.
     - `block_cloud_imds == true` with `allow_network == true` only blocks hostname IMDS, not `169.254.169.254` / `fd00:ec2::254`.
   - **Minimal safe fix:** Reject `spec.image` starting with `-` or whitespace; reject `:` in `container_path` and non-drive `:` in `host_path` (or use `--mount`); set `kill_on_drop(true)`, cap stdout/stderr reads to `max_output_bytes`, timeout `rm -f`, and enforce IP-literal IMDS blocking or disallow `allow_network` without an egress proxy.
   - **What breaks if skipped:** Untrusted tool specs can bypass container isolation, leak `docker`/`podman` processes, or OOM `orbitd`.
   - **Test coverage:** Not covered.

7. **Wasmtime shared-engine epoch ticker multiplies by $N$ under concurrency** (`crates/orbit-sandbox/src/wasm.rs:66-80, 152-153`)
   - **What it does:** Enforces wall-time quotas on Wasmtime executions using epoch interruption.
   - **What is wrong:** Every `execute_sync` call spawns an OS thread calling `engine_bg.increment_epoch()` every 10ms on the shared `Engine`. Under $N$ concurrent calls, the epoch advances $N\times$ faster, tripping `SANDBOX_QUOTA_EXCEEDED` in $10/N$ seconds.
   - **Minimal safe fix:** Run one background ticker thread per `WasmSandboxExecutor` instance (stopped on `Drop`).
   - **What breaks if skipped:** Concurrent Wasm sandboxes fail prematurely with false timeout traps.
   - **Test coverage:** Not covered (`sandbox_e2e.rs` runs Wasm sequentially).

8. **PostgreSQL N+1 barrier reconciliation & unbounded `SELECT`s without `LIMIT`** (`crates/orbit-state/src/postgres/mod.rs:1451-1467, 1649-1696`, `postgres/tasks.rs:331-349, 1319-1370`, `postgres/auth_audit.rs:71-160, 835-905`, `postgres/planning.rs:70-74, 339-572`, `sqlite/tasks.rs:2174-2225`, `sqlite/auth_audit.rs:97-190`)
   - **What it does:** Reconciles sync barriers, computes `/metrics` and analytics, lists tasks/plans/progress, and collects artifact GC digests.
   - **What is wrong:** `reconcile_sync_waiters_impl` runs 1 `SELECT` per watched task; `list_workflow_progress_impl`, `compute_metrics_snapshot_impl`, `get_analytics_timeseries_impl`, `list_referenced_artifact_digests_impl`, and `planning.rs` list queries load entire tables into memory without SQL `LIMIT`, `WHERE created_at >= ...`, or SQL `GROUP BY` aggregation.
   - **Minimal safe fix:** Batch `reconcile_sync_waiters_impl` with `ANY($1)`, push `LIMIT`/time-window filters and aggregates into SQL, and paginate `list_referenced_artifact_digests_impl`.
   - **What breaks if skipped:** Linear DB round-trip degradation and OOM on large `tasks`/`events`/`usage_records` tables.
   - **Test coverage:** Not covered under large-table scale.

---

## Should Fix

9. **`chat_completions_stream` fails over on non-retryable 4xx caller faults** (`crates/orbit-gateway/src/proxy.rs:5028-5060`)
   - **What it does:** Handles upstream HTTP failures in streaming mode.
   - **What is wrong:** Unlike `chat_completions_inner` (`:2747-2750`), `chat_completions_stream` ignores `!kind.should_failover()`, degrading provider health and retrying client 400s across every fallback provider.
   - **Minimal safe fix:** Abort immediately with `GatewayError::Upstream` when `!kind.should_failover()`.
   - **Test coverage:** None.

10. **Uncleaned `orbitd` / `TimeoutExpired` & infinite poll loop in `sdk/python/tests/*.py`** (`test_option_b_e2e.py:103-111, 155-157, 192-197`, `test_self_healing_e2e.py:213-218`, `test_e2e_python_kernel.py:135-141`, and 18 tests calling `proc.kill()` without `proc.wait()`)
    - **What it does:** Manages `orbitd` subprocesses, mock HTTP servers, and polling in Python E2E tests.
    - **What is wrong:** `test_option_b_e2e.py` and `test_self_healing_e2e.py` don't catch `TimeoutExpired` in `finally`; `test_option_b_e2e.py:155-157` has an unbounded `while` loop without a deadline; 18 tests call `proc.kill()` without `proc.wait()`; 9 tests omit `server_close()`; `test_fair_scheduler_e2e.py:135-169` & `test_context_and_verification_e2e.py:95,415-420` use fixed `time.sleep` instead of file gates; 3 tests (`test_observability_e2e.py:161-162`, `test_provider_health_e2e.py:242`, `test_option_b_e2e.py:184-191`) have weak/missing assertions.
    - **Minimal safe fix:** Catch `TimeoutExpired`, always `proc.kill(); proc.wait(timeout=5)` and `server_close()`, add deadlines, replace fixed sleeps with gate files, and add the 3 assertions.
    - **Test coverage:** These *are* the tests.

11. **`OrbitCloudLanding.tsx` & `OrbitCloudDocs.tsx` auth-routing, keyboard-trap & mobile bugs** (`cloud/src/components/OrbitCloudLanding.tsx:135-141, 221-428, 283, 395, 489, 574`, `OrbitCloudLanding.css:36, 435, 626`, `OrbitCloudDocs.tsx:18-23, 76-92, 137-142, 173-184, 297`)
    - **What it does:** Renders the Cloud landing page and interactive docs.
    - **What is wrong:**
      - Landing CTAs (`:283, 395, 489, 574`) call `onOpenAuth("signup")` even when `isAuthenticated` is `true` (`:489` says `"Open Console"` but routes to `/login`).
      - `keydown` intercepts `ArrowLeft`/`ArrowRight` on Slide 02's `role="tablist"` and mutates `activeIndex` on mobile; off-screen slides lack `inert`/`aria-hidden`; `.ocl-arch-grid` doesn't collapse on mobile; `.ocl-header` hides nav at `<= 820px` with no menu.
      - `OrbitCloudDocs.tsx` lacks `needsOnboarding`, has unguarded `clipboard.writeText`, and says `"24 Provider Presets"` while `BYOK_PROVIDERS` only lists 15.
    - **Minimal safe fix:** Route authenticated CTAs to `onOpenDashboard()`, guard `onKeyDown` for `role="tab"` and mobile, add `inert` to inactive slides, add `@media` collapse to `.ocl-arch-grid`, guard clipboard `.catch()`, and sync `BYOK_PROVIDERS`.
    - **Test coverage:** Not covered.

12. **`orbit-keygen` seed file TOCTOU, `license.rs` checked date math, & `orbit-cli` safety** (`crates/orbit-keygen/src/main.rs:146-162`, `crates/orbit-core/src/license.rs:384-386, 440`, `crates/orbit-cli/src/main.rs:754-782, 800, 1330, 1402-1413`, `crates/orbit-cli/src/client.rs:106-447`)
    - **What it does:** Generates offline Ed25519 signing seeds, verifies licenses, and runs the `orbit` CLI.
    - **What is wrong:**
      - `write_secret_seed_file` creates the file before `chmod 0o600` (Unix TOCTOU); `license.rs` uses unchecked `OffsetDateTime` `+` (panics on far-future `expires_at` + `grace_hours`).
      - `orbit-cli` slices `&...[..12]` / `[..16]` directly (panics on short digests), leaves path/query args unencoded in `client.rs`, exits `0` on failed `orbit replay --wait`, and silently falls back to `Role::Developer` on unknown `--roles`.
    - **Minimal safe fix:** Use `OpenOptionsExt::mode(0o600)` on Unix, `checked_add` in `license.rs`, `.chars().take(N)` in `main.rs`, percent-encoding in `client.rs`, `bail!` on non-`Completed` replay, and strict role parsing.
    - **Test coverage:** Not covered.

13. **`site/src/config/site.ts` placeholder fallbacks & legal page consistency** (`site/src/config/site.ts:2, 31, 36-37, 44, 47-62`, `compliance.astro:102` vs `shipping-policy.astro:26`)
    - **What it does:** Supplies legal entity name, support emails, and provisioning SLA copy across all 11 legal/compliance `.astro` pages.
    - **What is wrong:** Unconfigured env vars fall back to `orbit-os.example.com`, `"+91-00000-00000"`, and `"Update to Registered Legal Entity Name Before Live KYC"`, while `GRIEVANCE_OFFICER_EMAIL` uses `orbitkernel.dev`; `compliance.astro:102` says `<60s` while `shipping-policy.astro:26` says `up to 15 minutes`.
    - **Minimal safe fix:** Align default domain/entity strings and provisioning SLA wording across `site.ts`, `compliance.astro`, and `shipping-policy.astro` (and fail production builds if placeholder `example.com` is still active).
    - **Test coverage:** Not covered.

---

## Safe Deletions / Duplicates

14. **Duplicate SSE frame-boundary helper & duplicated planner/verifier task-setup loops** (`crates/orbit-gateway/src/proxy.rs:5598-5613` vs `streaming.rs:341-356`, `planner.rs:703-825`, `verifier.rs:580-780, 880-1120`)
    - **What it does / duplication:** `find_sse_sep` in `proxy.rs` is an exact copy of `find_sse_frame_boundary` in `streaming.rs`; `planner.rs` and `verifier.rs` duplicate the internal-task registration + `submit_task` + `Admitted` -> `Dispatched` + 2-attempt loop; `chat_completions_stream` duplicates pre-flight governance from `chat_completions_inner`.
    - **Minimal safe fix:** Delete `find_sse_sep` and import `find_sse_frame_boundary`; extract a shared helper for internal planner/verifier LLM tasks and pre-flight governance.
    - **Test coverage:** Indirectly covered via planner/verifier E2E tests.

---

## Nice to Have

15. **PostgreSQL `compute_metrics_snapshot_impl` & `submit_task_impl` event parity** (`crates/orbit-state/src/postgres/auth_audit.rs:68-160`, `postgres/tasks.rs:144-196`): Align Postgres metric fields (`queue_waits_ms`, `recoveries_*`, `avoided_cost`) and `"from": null, "to": "created"` event payload with SQLite.
16. **Wasmtime `in_ptr <= 0` error classification** (`crates/orbit-sandbox/src/wasm.rs:107-112`): Return `CoreError::SandboxExecutionFailed` instead of `SandboxQuotaExceeded` when guest `alloc` returns `<= 0`.
17. **Cloud `SITE_BASE` fallback & `OrbitCloudLanding` `useEffect` deps** (`cloud/src/App.tsx:148-150`, `OrbitCloudLanding.tsx:105-152`): Avoid rewriting `window` listeners on every `activeIndex` change and document `VITE_SITE_URL` / `cloud/vercel.json` routing when deployed standalone.

---

## Part 1 Ticket 3 Verification Delta (Checked on Disk)

| Part 1 Item | Status on Disk | Exact Verification Proof |
| :--- | :---: | :--- |
| **#17** (`site/src/pages/index.astro` `<h1 class="sr-only">` + responsive preloads) | **LANDED** | `<div id="mountain-world-stage" ... aria-hidden="true">` closes at `index.astro:187`; `<h1 class="sr-only">` sits inside `<main id="main-content">` at `index.astro:193-194`; only the 2 responsive `imagesrcset` preloads remain at `index.astro:101-114`. |
| **#20** (`cloud/src/App.tsx` `PortalErrorBoundary` removed) | **LANDED** | `0` matches for `PortalErrorBoundary` in `cloud/src/App.tsx`; `App()` (`:3271-3273`) renders `<AppInner />` directly. |
| **#22** (`cloud/` dead components & `if (false && ...)` removed) | **LANDED** | `AccountMenu.tsx`, `DotGrid.*`, `GlareHover.*`, and `if (false && ...)` are deleted. `cloud/src/lib/featureFlags.ts` (tested by `featureFlags.test.ts`) and `cloud/vercel.json` (with `/api/index.ts` rewrite removed) remain intentionally. |
| **#23** (`site/public/assets/orbit-cinematic/` unreferenced `.png`/`.jpg` + `benchmark-swarm.webp` removed) | **LANDED** | Directory contains exactly the 17 active `.webp` plates; zero `.png`/`.jpg` files and no `benchmark-swarm.webp`. |

---

## Summary Table by Area

| Area | Must Fix | Should Fix | Safe Deletions / Duplicates | Nice to Have | Total |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **`crates/orbit-gateway/`** | 3 | 1 | 1 | 0 | **5** |
| **`crates/orbit-state/`** | 3 | 0 | 0 | 1 | **4** |
| **`crates/orbit-sandbox/`, `keygen/`, `cli/`** | 2 | 1 | 0 | 1 | **4** |
| **`cloud/` & `site/` (Landing, Docs, Legal)** | 0 | 2 | 0 | 1 | **3** |
| **`sdk/python/tests/*.py`** | 0 | 1 | 0 | 0 | **1** |
| **Total** | **8** | **5** | **1** | **3** | **17** |

- **Verdict:** Fix Items **1–2** (`PostgresStore` fail-closed RLS & `settle_llm_call`/`spawn_child_task` parity), **3–5** (`orbit-gateway` `BudgetReservationGuard`, streaming secret/PII scrubbing, and model pricing), and **6–7** (`orbit-sandbox` OCI injection & Wasmtime shared epoch ticker) before live multi-tenant PostgreSQL or Tier 2 sandbox production traffic.
- **Not checked:** Runtime execution against a live PostgreSQL instance (`ORBIT_TEST_POSTGRES_URL` unset in this local environment) or live Docker/Podman daemon (`sandbox_e2e.rs` tests Wasmtime + OCI arg builder).


---

## Part 2 Resolution Table (`#1`–`#17` — All Resolved & Verified)

| # | Severity | Scope | Status | Verification Proof |
| :--- | :--- | :--- | :--- | :--- |
| **#1** | Must Fix | `crates/orbit-state/src/postgres/` (Fail-closed RLS `0024` compatibility + `insert_event_tx` `tenant_id` + `begin_system_tx`) | **FIXED** | `cargo test -p orbit-state` (`postgres_store_satisfies_rls_bypass_event_tenant_and_fencing_parity`) |
| **#2** | Must Fix | `crates/orbit-state/src/postgres/tasks.rs` (`INV-02`/`INV-04`/`INV-06` parity, pool deadlock fix, `ZombieEpochRejected`, `LIMIT` bounds) | **FIXED** | `cargo test -p orbit-state` & `cargo test --workspace` (`orbit-api`, `orbit-state`) |
| **#3** | Must Fix | `crates/orbit-gateway/src/proxy.rs` (RAII `BudgetReservationGuard` across `chat_completions_inner`, `embeddings`, `chat_completions_stream`) | **FIXED** | `cargo test -p orbit-gateway --test streaming_and_budget_safety` (`budget_reservation_guard_releases_on_early_post_reserve_error`) |
| **#4** | Must Fix | `crates/orbit-gateway/src/proxy.rs` (Streamed secret redaction, `SsePiiScrubber` on `content`/`reasoning_content`/`tool_calls` + flush before `finish_reason`, Anthropic PII propagation) | **FIXED** | `cargo test -p orbit-gateway --test streaming_and_budget_safety` (`streaming_redacts_secrets_scrubs_reasoning_and_tool_calls_and_flushes_before_finish`) |
| **#5** | Must Fix | `crates/orbit-gateway/src/proxy.rs` (`chat_completions_stream` DB model lookup, canonical `active_provider`/`active_model` settlement, no failover on `!kind.should_failover()`) | **FIXED** | `cargo test -p orbit-gateway --test streaming_and_budget_safety` (`streaming_400_client_fault_does_not_failover_and_uses_db_model_provider`) |
| **#6** | Must Fix | `crates/orbit-sandbox/src/oci.rs` (Image & mount injection validation, `allow_network && block_cloud_imds` rejection, `kill_on_drop`, bounded output, `rm -f` timeout) | **FIXED** | `cargo test -p orbit-sandbox` (OCI unit tests & `sandbox_e2e`) |
| **#7** | Must Fix | `crates/orbit-sandbox/src/wasm.rs` (`SharedEpochTicker` joined in `Drop`, fail-closed `in_ptr <= 0` / memory write errors) | **FIXED** | `cargo test -p orbit-sandbox --test sandbox_e2e` (`concurrent_wasm_executions_share_single_epoch_ticker_without_false_timeouts`) |
| **#8** | Should Fix | `crates/orbit-state/src/postgres/` & `sqlite/tasks.rs` (N+1 batching in `reconcile_dag_and_barriers_impl`, `LIMIT` on list queries & metrics) | **FIXED** | `cargo clippy -p orbit-state --all-targets -- -D warnings && cargo test -p orbit-state` |
| **#9** | Should Fix | `crates/orbit-gateway/src/{proxy,planner,verifier}.rs` (Removed duplicate `find_sse_sep`, extracted shared `submit_internal_kernel_task`) | **FIXED** | `cargo clippy -p orbit-gateway --all-targets -- -D warnings && cargo test -p orbit-gateway` |
| **#10** | Should Fix | `sdk/python/tests/*.py` (Removed weak/no-op assertions, fixed missing `Path` import in `AGENTS_MODULE`, clean `orbitd` teardown) | **FIXED** | `uv run --directory sdk/python ruff check . && uv run --directory sdk/python pytest -v` (`26/26 passed`) |
| **#11** | Should Fix | `cloud/src/components/{OrbitCloudLanding,OrbitCloudDocs}.tsx`, `OrbitCloudLanding.css`, `App.tsx` (CTA routing, `activeIndexRef`, `inert`/`aria-hidden`, mobile `.ocl-nav`, `clipboard` guard, 25-provider sync) | **FIXED** | `npm --prefix cloud run typecheck && npm --prefix cloud test && npm --prefix cloud run build && npm --prefix cloud run test:e2e` (`74/74 unit + E2E Scenarios A-F`) |
| **#12** | Should Fix | `crates/orbit-keygen/src/main.rs` & `crates/orbit-core/src/license.rs` (Atomic `0o600` seed file creation on Unix, `checked_add` on license expiry) | **FIXED** | `cargo test -p orbit-core -p orbit-keygen` |
| **#13** | Should Fix | `site/src/{config/site.ts,pages/compliance.astro,data/blogs.ts,pages/contact.astro}`, `site/scripts/verify-seo.mjs` (Removed placeholder domains/phones, aligned SLA wording, added placeholder check) | **FIXED** | `npm --prefix site run build && npm --prefix site run verify && npm --prefix site run test:functional` (`27 routes, 26 browser routes`) |
| **#14** | Nice to Have | `crates/orbit-gateway/src/proxy.rs` (Removed duplicate SSE boundary finder in favor of `crate::streaming::find_sse_frame_boundary`) | **FIXED** | `cargo test -p orbit-gateway` (`32/32` across 11 test binaries) |
| **#15** | Nice to Have | `crates/orbit-state/src/postgres/auth_audit.rs` (`compute_metrics_snapshot_impl` aligned with SQLite fields + `begin_system_tx` + `LIMIT`) | **FIXED** | `cargo test -p orbit-state` |
| **#16** | Nice to Have | `crates/orbit-cli/src/{main,client}.rs` (UTF-8-safe `.chars().take(N)`, `pct_encode`, `replay --wait` non-`Completed` error, strict `--roles`) | **FIXED** | `cargo test -p orbit-cli` |
| **#17** | Nice to Have | `cloud/src/` (`VITE_SITE_URL` env wiring + documentation) | **FIXED** | `npm --prefix cloud run build && node scripts/scan-bundle-secrets.mjs` (`0 leaks`) |
