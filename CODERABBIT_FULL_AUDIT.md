# ORBIT — Full-Repository CodeRabbit Audit Report

**Audit Date:** 2026-12-27  
**Baseline Commit:** `2c8ca87` (`main`, `.coderabbit.yaml` pushed cleanly)  
**Mode:** Strictly Read-Only (zero modifications to application, migration, test, or config code)  
**Config:** [.coderabbit.yaml](file:///d:/Projects/ORBIT/.coderabbit.yaml) (`profile: assertive`, 8 path-instruction scopes)

> [!NOTE]
> All findings below were verified directly against live source files on `main` using 4 parallel read-only audit passes covering every scope in `.coderabbit.yaml`. No guesses, no speculative issues.

---

## Executive Summary

| Severity | Count | Key Themes |
| :--- | :---: | :--- |
| **Critical** | **1** | Cross-tenant project memory read/delete via unscoped `list_shared_state(None, None, now)` matching only `proj:<slug>:` |
| **High** | **5** | Missing `principal.project_id` check on project routes; unrefunded fail-fast credits on streaming `llm_chat_completions` & `llm_responses`; fail-open `isProtectedInternalKeyId()` in Worker BFF; cross-chunk PII & reasoning gaps in `SsePiiScrubber`; missing `FORCE ROW LEVEL SECURITY` on Postgres `goals` table |
| **Medium** | **10** | Unchecked webhook/checkout upstream statuses; `APP_ENV` vs `detectOrbitEnv(env)`; `TenantId::default_tenant()` fallbacks in admin handlers; `llm_responses` passing `0` budget; `SsePiiScrubber` early return dropping same-frame data & non-streaming reasoning scan; raw per-chunk `vault.redact`; OCI container cancel-drop orphan risk; stale `53` error count & kernel error-code drift in `site/` |
| **Low** | **14** | Duplicate header stamp; swallowed BFF/UI errors; missing timeout/`noindex` on `/api/mcp` & `/api/v1/*`; orphaned `EmptyStateCard.tsx`; `StreamBudgetGuard::drop` runtime guard; `.expect()` lock poisoning; error-anchor/doc coverage gaps (`/v1/goals`); `style-src 'unsafe-inline'`; synthetic test secret strings tripping scanners |
| **Total** | **30** | **1 Critical · 5 High · 10 Medium · 14 Low** |

---

## Public Repo Secret Check

- **Tracked + untracked files scanned:** 5,545 files (`git ls-files --cached --others --exclude-standard`) + fast `git grep` across source/config.
- **`.env` / `.dev.vars` files tracked or unignored:** **0** (`ENV_CHECK_CLEAN`).
- **Live credentials found:** **0** (`PUBLIC_REPO_SECRET_CHECK_CLEAN`).
- **Benign synthetic test fixtures flagged by regex (Low hygiene note):**
  - `cloud/tests/resilience.test.ts:131,139` (`sk-proj-should_never_be_stored` — testing SWR secret stripping).
  - `crates/orbit-gateway/src/vault.rs:327-329` (`sk-or-v1-...`, `nvapi-...`, `gsk_...` inside `#[test] fn positive_real_and_registered_keys_redacted_across_delimiters`).

---

## Findings by Severity

### Critical (1)

| ID | Scope | Location | Rule Violated | Evidence | Minimal Safe Fix |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **CR-01** | `orbit-api` | `crates/orbit-api/src/handlers/cloud.rs:2131-2142`, `2318-2324`, `2383-2398`, `2471-2492` | `principal.tenant_id` & project scope isolation | `list_tenant_project_memory_handler`, `delete_tenant_project_memory_key_handler`, `clear_tenant_project_memory_handler`, and `delete_tenant_project_handler` all call `state.store.list_shared_state(None, None, now)` (no tenant filter) and match solely on `proj:<slug>:`. Any two tenants sharing a project slug (e.g., `prod`, `default`) can read and wipe each other's project memory; deleting one tenant's project deletes the other tenant's matching-slug memory. | Scope `list_shared_state` strictly by `tenant_id` (and/or key by `tenant_id:proj:<project_id>:` / `scope_id = proj.project_id`) in all four handlers before reading or deleting rows. |

---

### High (5)

| ID | Scope | Location | Rule Violated | Evidence | Minimal Safe Fix |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **HI-01** | `orbit-api` | `crates/orbit-api/src/handlers/cloud.rs:99-112` (used across `1932-2431`, `3311-3345`) | Project scope isolation (`orb_proj_...` keys) | `authorize_tenant_scope` only validates `principal.tenant_id` and never checks `principal.project_id`. Zero references to `principal.project_id` exist in `cloud.rs`. A project-locked key bound to `proj_A` can read, mutate, clear memory, view logs, or delete `proj_B` within the same tenant. | Add `authorize_project_scope(principal, &proj)` (reject with `403 FORBIDDEN` when `principal.project_id` is `Some(locked)` and matches neither `proj.project_id` nor `proj.slug`) across project-scoped handlers (`update`, `delete`, `memory/*`, `logs`). |
| **HI-02** | `orbit-api` | `crates/orbit-api/src/handlers/gateway.rs:562-574` (`llm_chat_completions` streaming) & `990-1003`, `1080-1091` (`llm_responses`) | Fail-fast 400/403/404 must charge `$0.00` | `enforce_and_debit_credits` runs *before* gateway dispatch (`491`, `933`). Non-streaming `llm_chat_completions` (`727-752`) refunds on `400\|403\|404\|410`, but streaming `llm_chat_completions` and both `llm_responses` paths return `.map_err(\|e\| ApiError::from_gateway(e, rid))?` without refunding `credit_debit` (also missing refund when `state.gateway` is `None` at `518`/`941`). | Extract a shared `refund_on_fail_fast(&state, &principal.tenant_id, &credit_debit, &api_err)` helper and call it on error in streaming `llm_chat_completions`, both `llm_responses` paths, and `state.gateway.is_none()` guards. |
| **HI-03** | `cloud/worker` | `cloud/worker/index.ts:59-80` | Internal portal key protection (`/reveal`, `/rotate`, `PATCH`, `/revoke`) | `isProtectedInternalKeyId()` fails **open**: if `!listRes.ok` or the fetch throws, it returns `false`, allowing `/api/cloud/api-keys/{id}/reveal` (`:1657`), `/rotate` (`:1684`), `PATCH` (`:1713`), and `/revoke` (`:2016`) to proceed against `orbit-cloud-portal-bff` / `cloud-sdk-key` during transient upstream errors. | Fail closed: return `true` (or throw/return `503`) when `!listRes.ok` or inside `catch`. |
| **HI-04** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:6177-6199` | PII redaction across chunk boundaries & reasoning-model extraction | `SsePiiScrubber::process_frame` only buffers `delta.content` via `self.pii_buf.push_chunk(...)`. For `delta.reasoning_content` (`6177-6186`) and `delta.tool_calls[].function.arguments` (`6188-6202`), it runs `orbit_core::scan_and_transform_text(...)` per chunk with no cross-chunk buffering—PII split across two SSE chunks bypasses redaction. It also ignores `delta.reasoning` and `delta.thinking` (unlike `SseTeeAccumulator` at `streaming.rs:125-127`). | Maintain per-stream `PiiStreamBuffer` instances for reasoning text and tool-call arguments (flushed on `finish_reason`/`[DONE]`/EOF), and inspect `reasoning_content`, `reasoning`, and `thinking`. |
| **HI-05** | `orbit-state` | `crates/orbit-state/migrations_pg/0028_smart_goal_runner_and_role_cards.sql:31-42` | Fail-closed Postgres RLS policies | `ALTER TABLE goals ENABLE ROW LEVEL SECURITY;` is missing `ALTER TABLE goals FORCE ROW LEVEL SECURITY;` (contrast `0024_rls_fail_closed_hardening.sql:47` and `0026_gateway_runs_handoff.sql:27`). Without `FORCE`, the table owner role bypasses tenant isolation RLS. Policy is also named `goals_tenant_isolation` instead of `orbit_tenant_isolation`. | Add a follow-up migration executing `ALTER TABLE goals FORCE ROW LEVEL SECURITY;` and standardize the policy name to `orbit_tenant_isolation`. |

---

### Medium (10)

| ID | Scope | Location | Rule Violated | Evidence | Minimal Safe Fix |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **MD-01** | `orbit-api` | `crates/orbit-api/src/handlers/admin.rs:1243`, `1329` | No hardcoded `TenantId::default_tenant()` outside `AuthMode::Local` | `admin_steer_task` and `admin_cancel_task` use `.get_task_tenant(task_id)...unwrap_or_else(TenantId::default_tenant)`, silently attributing steering directives and audit entries to `"default"` if tenant mapping is missing. | Fail closed with `StateError::NotFound` / `500` instead of falling back to `TenantId::default_tenant()`. |
| **MD-02** | `orbit-api` | `crates/orbit-api/src/handlers/admin.rs:1381` | No hardcoded `TenantId::default_tenant()` outside `AuthMode::Local` | `admin_list_providers` calls `state.store.list_providers(Some(&TenantId::default_tenant()))`, hiding non-default tenants' registered providers from the global admin view. | Pass `None` to list across tenants (or accept an optional `?tenant_id=` query param). |
| **MD-03** | `orbit-api` | `crates/orbit-api/src/handlers/gateway.rs:929` | Budget reservation parity (`llm_responses`) | `llm_responses` calls `reserve_project_daily_budget(&principal.tenant_id, &proj.project_id, 0, now)` with `0` instead of `call_cost` (unlike `llm_chat_completions` at `475-485`), bypassing daily project budget tracking for Responses API calls. | Compute `call_cost` via `credit_pricing_snapshot().cost_for(MeteredOperation::GatewayCall)` and pass `call_cost` instead of `0`. |
| **MD-04** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:6169-6175` | Streaming SSE integrity & reasoning extraction | In `SsePiiScrubber::process_frame`, when `delta.content` is buffered (`safe.is_empty() && !has_finish_reason`), it executes `return Ok(())` immediately—dropping any `delta.reasoning_content`, `delta.tool_calls`, or `usage` in the same frame. | Skip only the `delta.content` mutation and continue processing `reasoning*`, `tool_calls`, and `usage`; skip emitting only at the end if nothing remains. |
| **MD-05** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:6026` | Reasoning-model extraction (`content -> reasoning_content -> reasoning -> thinking`) | Non-streaming `scan_completion_for_pii` checks only `["content", "reasoning_content"]`, skipping `"reasoning"` and `"thinking"` (unlike `extract_assistant_text` at `6260`). | Expand the loop to `["content", "reasoning_content", "reasoning", "thinking"]`. |
| **MD-06** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:5245-5252`, `5300-5307` | Secret redaction across chunk boundaries | `gw.vault.redact(&s)` runs independently on each raw `resp.chunk()` slice before SSE frame reassembly (and in the `anth_trans` flush loop). A secret split across two TCP chunks will not be redacted. | Redact after SSE frame reassembly / inside the buffered accumulator (or maintain a sliding overlap window). |
| **MD-07** | `orbit-sandbox` | `crates/orbit-sandbox/src/oci.rs:248-266` | OCI container timeout/cleanup | `cmd.kill_on_drop(true)` kills only the `docker`/`podman` CLI client on future drop/cancellation; `rm -f <container_name>` only runs in the `tokio::time::timeout` `Err(_)` branch (`255-261`). Future cancellation can leak an orphaned container. | Add a `Drop` guard holding `(runtime_bin, container_name)` that disarms on normal exit and best-effort spawns `<runtime_bin> rm -f <container_name>` if dropped while active. |
| **MD-08** | `cloud/worker` | `cloud/worker/webhooks.ts:60` | Webhook replay/timestamp hardening | `checkWebhookTimestamp` only requires a timestamp when `env.APP_ENV === "production"`, instead of `detectOrbitEnv(env)` (`cloud/worker/flags.ts:60`). If `APP_ENV` is unset in a deployed environment, missing timestamps are accepted. | Check `detectOrbitEnv(env) === "production"`. |
| **MD-09** | `cloud/worker` | `cloud/worker/checkout.ts:162-171`, `253-264` | Swallowed upstream billing errors | `handleVerifyRazorpayCheckout` ignores `PATCH /v1/admin/billing/orders/{orderId}` status and returns `{ verified: true }`; `handleCreateDodoSession` ignores `POST /v1/admin/billing/orders` status (unlike `handleCreateRazorpayOrder` at `83-97`). | Check `!patchRes.ok` / `!persistResp.ok` and return `502` (`ORDER_UPDATE_FAILED` / `ORDER_PERSIST_FAILED`). |
| **MD-10** | `site/src` | `site/src/components/DocsAskAiDrawer.astro:68`, `docs-nav.ts:100`, `docs-portal.ts:204`, `docs/index.astro:70` & `site/src/data/errors.ts:231,260,295` | Error catalog parity & stale copy | Four docs files hardcode `53` errors while `errors.ts` defines **60**. Also `errors.ts` uses `MUTATING_TOOL_IN_BATCH` (kernel emits `MUTATING_TOOL_NOT_ALLOWED_IN_BATCH`), `WORKFLOW_BUDGET_EXCEEDED` (kernel emits `BUDGET_EXCEEDED`, `PLAN_BUDGET_EXCEEDED`, `PROJECT_BUDGET_EXHAUSTED`), and omits `CAPABILITY_ESCALATION_DENIED` / `CAPABILITY_CEILING_EXCEEDED`. | Replace hardcoded `53` with `ORBIT_ERRORS.length` and align/alias exact `CoreError::code()` strings. |

---

### Low (14)

| ID | Scope | Location | Summary | Minimal Safe Fix |
| :--- | :--- | :--- | :--- | :--- |
| **LO-01** | `orbit-api` | `crates/orbit-api/src/handlers/gateway.rs:593-599` & `619-624` | `stamp_handoff_headers(...)` called twice on streaming response construction. | Remove the duplicate call. |
| **LO-02** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:5175-5196` | `StreamBudgetGuard::drop` calls `tokio::spawn(...)` without checking `tokio::runtime::Handle::try_current()`. | Guard with `if let Ok(handle) = tokio::runtime::Handle::try_current()`. |
| **LO-03** | `orbit-gateway` | `crates/orbit-gateway/src/proxy.rs:845,2195,3616,4926,5467` (and `breaker.rs`, `health.rs`) | Internal `RwLock` `.expect("... lock poisoned")` calls (no untrusted JSON parsing involved). | Optional: use `.unwrap_or_else(|e| e.into_inner())`. |
| **LO-04** | `cloud/worker` | `cloud/worker/index.ts:116-127`, `951-966` | `ensureTenantAndBffKey` ignores `POST /v1/tenants` status; `bootstrap` ignores starter-grant `POST .../credits/topup` status. | Check `res.ok` and log structured errors on non-2xx (non-409 for starter grant). |
| **LO-05** | `cloud/worker` | `cloud/worker/webhooks.ts:192`, `281` | `recordWebhookDelivery` and `issueInvoiceForPayment` use bare `catch {}` without `console.error`. | Log structured error fields (`provider`, `external_ref`, `err.message`) inside both catches. |
| **LO-06** | `cloud/worker` | `cloud/worker/index.ts:750-776`, `855` | `/api/v1/*` upstream fetch lacks timeout/`try/catch`; `/api/mcp` omits `x-robots-tag: noindex, nofollow`. | Add `AbortSignal.timeout` + `502` error catch on `/api/v1/*` and set `x-robots-tag: noindex, nofollow` on `/api/mcp`. |
| **LO-07** | `cloud/src` | `cloud/src/App.tsx:2345` | `onCreateProject` silently swallows auto-mint `createOrbitApiKey(...)` failure with `catch {}`. | Log or surface a non-fatal toast via `pushToast`. |
| **LO-08** | `cloud/src` | `cloud/src/components/EmptyStateCard.tsx:1` | Orphaned component with zero imports in `cloud/src/**`. | Remove if superseded, or wire into empty states. |
| **LO-09** | `site/src` | `site/src/data/errors.ts` | Live kernel error codes missing from docs (`PLANNER_UNAVAILABLE`, `CONTEXT_BUILDER_UNAVAILABLE`, `VERIFIER_UNAVAILABLE`, `CIRCUIT_BREAKER_TRIPPED`, `ACTION_SIGNATURE_SUPPRESSED`, `PROVIDERS_COOLING_DOWN`, `VELOCITY_WATCHDOG_TRIPPED`, `PII_POLICY_BLOCKED`, `INTERNAL_KEY_PROTECTED`, `API_KEY_REVOKED`, `LEGACY_KEY_NOT_RETRIEVABLE`, `VAULT_MASTER_KEY_MISSING`, `ADMIN_REASON_REQUIRED`, `TASK_TERMINAL`, `INVALID_STEERING_MESSAGE`, `RATE_LIMITED`, `REQUEST_TIMEOUT`). | Add entries for user-facing gateway/goal/key-vault codes first. |
| **LO-10** | `site/src` | `site/src/pages/docs/errors.astro:15-23`, `errors.ts:59`, `llms-full.txt.ts:64` | Mixed anchor conventions (`#PROVIDER_KEY_MISSING` vs `#outcome-unknown`). Both resolve today via dual `id` spans. | Standardize canonical links on lowercase-hyphenated `err.id`. |
| **LO-11** | `site/src` | `site/src/**` | Smart Goal Runner (`/v1/goals`) has zero public docs references yet. | Add a brief `/v1/goals` section in `quickstart.astro` or `capabilities.astro`. |
| **LO-12** | `site/public` | `site/public/_headers:8` | `style-src 'self' 'unsafe-inline'` used for inline `style="..."` attrs (`script-src` is strict `'self'`). | Optional: migrate inline styles to CSS classes and drop `'unsafe-inline'`. |
| **LO-13** | `orbit-gateway` | `crates/orbit-gateway/src/vault.rs:327-329` | Synthetic regex test keys in `#[cfg(test)]` trip automated secret scanners. | Optional: construct test strings via `concat!()` or clearly prefixed dummy markers. |
| **LO-14** | `cloud/tests` | `cloud/tests/resilience.test.ts:131,139` | Synthetic `sk-proj-should_never_be_stored` trips regex secret scanners. | Optional: construct dynamically or add scanner allowlist comment. |

---

## Verified Clean

- **`crates/orbit-core/**`:** Zero I/O dependencies (`Cargo.toml`), zero system-clock calls (`now_utc`/`SystemTime`/`Instant`), zero float money math (`NanoUsd` is strict integer arithmetic), and monotonic `TaintState::join()` (`tool.rs:115-171`).
- **Zero-header drop-in `VelocityWatchdog` (`proxy.rs:2203-2258`, `3528-3542`):** Synthetic drop-in carrier tasks never trip `ZeroProgressStall`/`OscillatingLoop` across normal distinct calls and never pause the carrier task; managed worker tasks keep full `INV-02`/`INV-03`/`INV-06` fencing.
- **`crates/orbit-gateway/**` panics & budget guards:** Zero `.unwrap()`/`.expect()` on untrusted upstream HTTP responses or JSON payloads; `BudgetReservationGuard` & `StreamBudgetGuard` settle/release reservations cleanly on early returns, errors, and disconnects.
- **`crates/orbit-state/**` SQL & migrations:** Zero `format!("SELECT/INSERT/UPDATE/DELETE...")` SQL string interpolation; exact parity between SQLite `0036`/`0037` and Postgres `0027`/`0028` (save `FORCE` RLS noted in **HI-05**); `goals` queries scoped by `tenant_id`.
- **`crates/orbit-sandbox/**`:** OCI hardening flags (`--rm`, `--init`, `--cap-drop=ALL`, `no-new-privileges`, non-root `65532:65532`, `--tmpfs`, `--network=none`, `--read-only`, `--pids-limit`, IMDS blocking, flag-injection checks) and Wasmtime fuel/epoch/memory/output bounds verified intact.
- **`cloud/worker/**` auth & webhooks:** `/api/v1/*` and `/api/mcp` accept `orb_...` without invoking Neon Auth JWT verification; `/api/v1/admin/*` blocked with `403`; `/reveal` & `/rotate` emit `Cache-Control: no-store`; Dodo/Razorpay HMAC uses raw body + constant-time compare + idempotency; `x-orbit-workspace-tenant` fails closed with `403`.
- **`cloud/src/**`:** Zero raw plaintext `orb_proj_`/`orb_ws_` secrets in DOM, banners, or `localStorage`; zero `onClick={() => {}}`, `href="#"`, or `alert(`.
- **`site/src/**` & `_headers`:** Strict `script-src 'self'`, zero `is:inline` or inline event handlers, full security headers, zero placeholder tokens (`TODO`/`TBD`/`FIXME`), valid internal links, dual-case error anchors working.

---

## Recommended Fix Order (Security First)

1. **Ticket 1 — Tenant & Project Isolation (`orbit-api`, `orbit-state`, `cloud/worker`):** Fix **CR-01**, **HI-01**, **HI-03**, **HI-05** (and add regression tests under two non-`default` tenants sharing a project slug + `orb_proj_A` attempting to access `proj_B`).
2. **Ticket 2 — Fail-Fast Credit Refunds & Streaming Safety (`orbit-api`, `orbit-gateway`, `orbit-sandbox`):** Fix **HI-02**, **HI-04**, **MD-03**, **MD-04**, **MD-05**, **MD-06**, **MD-07**.
3. **Ticket 3 — Admin Hygiene & Worker Reliability (`orbit-api`, `cloud/worker`, `cloud/src`):** Fix **MD-01**, **MD-02**, **MD-08**, **MD-09**, **LO-01..LO-08**.
4. **Ticket 4 — Docs Parity & Scanner Hygiene (`site/src`, tests):** Fix **MD-10**, **LO-09..LO-14**.
