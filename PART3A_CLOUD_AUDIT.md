# ORBIT Cloud — Part 3A Live Full-Stack Audit Report

> **Date:** 2026-12-27  
> **Target:** Live unified stack at `http://localhost:3000/` (`orbitd` `127.0.0.1:8080` + Wrangler Worker BFF `127.0.0.1:8787` + Vite `127.0.0.1:5173/app/` + Astro `127.0.0.1:4321`)  
> **Auth:** Real Neon Auth session + real Ed25519 JWT + real Worker BFF + real `orbitd` (zero mocked `fetch`)  
> **Secret Hygiene:** `0` raw `orb_proj_...`, `orb_ws_...`, `nvapi-...`, passwords, or JWTs written to this file or rendered in DOM / `localStorage`.

---

## 1. Executive Scorecard

| Area / Flow | Status | Evidence |
| :--- | :--- | :--- |
| **Worker BFF `smoke:e2e` (incl. Check 9)** | **PASS (10/10)** | `SMOKE_WORKER_URL=http://localhost:3000` passed all checks, `0` leaked secrets |
| **Worker `/api/v1/*` Boundary** | **PASS** | `GET /api/v1/health` → `200`, `GET /api/v1/admin/status` → `403`, missing/non-`orb_` token → `401` |
| **Docs & Error Catalog (`site/`)** | **PASS** | `GET /docs/errors/` → `200` (`id="PROVIDER_KEY_MISSING"` present), `GET /docs/errors.json` → `200` |
| **Auth Flow (Login + OTP + Origin CSRF)** | **PASS** | `Origin: http://localhost:3000` → `200` sign-in (`401` on bad creds), `Origin: https://evil.example` → `403`; OTP verification UI added & built |
| **Flow 1 — Cloud Home & Dashboard (`/app/`, `/app/dashboard`)** | **PASS** | `0` console errors, `0` failed API calls, `0` raw secrets, `0px` overflow |
| **Flow 2 — Strict Per-Project API Keys (`/app/api-keys`)** | **PASS** | No legacy `"Tenant API Keys (orb_...)"`, no `"Copy now (shown once)"`, no global `+ Generate API Key` button |
| **Flow 3 — Project Creation & Multi-Key Lifecycle (`p3-ui-probe`)** | **PASS** | `POST /projects` → `201`, auto-minted default key → `201`, `+ Generate New Key` `(1) → (2)`, `Copy Key` → `POST /reveal` `200` (`Cache-Control: no-store`), `Revoke & Generate New` → `201`, `Revoke` `(2) → (1)` |
| **Flow 4 — 3-Tab Quick-Connect Kit & Live `/api/v1` Call** | **PASS** | `Use This Code`, `Use This Prompt`, `Use MCP / IDE Config` show only half-hidden mask (`orb_proj_...••••••••...`) and `http://localhost:3000/api/v1` / `/api/mcp`; live `GET http://localhost:3000/api/v1/models` with revealed key → **`200 OK`** |
| **Flow 5 — Project Logs Tab & Filters** | **PASS** | `Logs` tab + `All` / `Critical Only` / `Warnings` / API Key filter all returned `200 OK` (`0` errors) |
| **Flow 6 — Project Memory & Prompts Tab** | **PASS** | Created `audit_rule` (`201`), confirmed persisted (`count: 1`, `hasAuditRule: true`), deleted (`200`), confirmed gone (`count: 0`) |
| **Flow 7 — All 16 Sidebar Tabs (incl. Provider keys & Live runs)** | **PASS** | All 16 tabs rendered with `hasErrorBanner: false`, `hasRawSecret: false`, `hasOverflowX: false` at `1440×900` |
| **Flow 8 — Teardown, Revocation & Mobile `390×844`** | **PASS** | `DELETE /api/cloud/projects/{id}?force=true` → `200`, `projGone: true`, old key immediately → **`401`**, `0px` horizontal overflow across all 6 core views at `390×844` |

### Note on Account Data Scope
- The live audit ran inside the freshly verified account `shauryadeep700@gmail.com` (`0 Coins`, `0` pre-existing projects, `0` pre-existing BYOK keys). Therefore:
  - Flow 5 (`Logs` tab) verified empty-state rendering and live filter API queries (`200 OK`), not pre-seeded `project EV` rows.
  - Flow 7 (`Provider keys` & `Live runs`) verified clean rendering, `0` leaks, and `200 OK` on `/api/cloud/gateway-runs?limit=50` & `/api/cloud/workflows`, not pre-seeded `run1 -> run2 -> run3` rows or a pre-saved NVIDIA key.

---

## 2. Live HTTP Endpoint Matrix (`http://localhost:3000`)

| Method & URL | Expected | Actual | Result |
| :--- | :--- | :--- | :--- |
| `GET /` | `200` | `200` | PASS |
| `GET /docs/errors/` | `200` | `200` | PASS |
| `GET /docs/errors.json` | `200` | `200` | PASS |
| `GET /app/` | `200` | `200` | PASS |
| `GET /app/login` | `200` | `200` | PASS |
| `GET /app/favicon.svg` | `200` | `200` | PASS |
| `GET /favicon.ico` | `200` | **404 (ERR)** | **FAIL** |
| `GET /sw.js` | `200` | **404 (ERR)** | **FAIL** |
| `GET /api/health` | `200` | `200` | PASS |
| `GET /api/health/live` | `200` | `200` | PASS |
| `GET /api/health/ready` | `200` | `200` | PASS |
| `GET /api/public/status` | `200` | `200` | PASS |
| `GET /api/v1/health` | `200` | `200` | PASS |
| `GET /api/v1/admin/status` | `403` | `403` | PASS |
| `POST /api/v1/chat/completions` (no key) | `401` | `401` | PASS |
| `GET /api/cloud/api-keys` (unauth) | `401` | `401` | PASS |
| `POST /api/cloud/api-keys` (unauth) | `401` | `401` | PASS |

---

## 3. Verified Bugs & Polish Findings (Prioritized)

### Medium — Must Fix Next (Part 3B)

1. **Stale `"Shared Workspace Key (use X-Orbit-Project)"` toggle in `ConsoleView` Section 3**
   - **Where:** `cloud/src/components/ConsoleView.tsx` (Section `3. Connect & Go Live` → `Mint ORBIT Key`)
   - **Repro:** Open `/app/projects` → scroll to `3. Connect & Go Live` → select `Shared Workspace Key (use X-Orbit-Project)` → click `Mint ORBIT Key`.
   - **What is wrong:** `cloud/worker/index.ts` now strictly enforces `400 PROJECT_ID_REQUIRED` on `POST /api/cloud/api-keys` when `project_id` is omitted or `null`. Selecting the shared workspace option in `ConsoleView` will deterministically fail with `400`.
   - **Minimal Fix:** Remove the `"Shared Workspace Key"` radio option from `ConsoleView` Section 3 so the UI matches the Worker's strict per-project `orb_proj_...` contract.

2. **Root `GET /favicon.ico` returns `404`**
   - **Where:** `site/public/` (only contains `favicon.svg`, no `favicon.ico`)
   - **Repro:** `GET http://localhost:3000/favicon.ico` → `404 Not Found`.
   - **Impact:** Browser probes / direct root requests generate `404` logs.
   - **Minimal Fix:** Add a small `site/public/favicon.ico` (or proxy/alias `/favicon.ico` → `favicon.svg` in `site/` / dev proxy).

3. **Root `GET /sw.js` returns `404` on B2B dev site**
   - **Where:** `site/public/` (no `sw.js` exists; browser logs show `[site] 21:11:01 [404] /sw.js 802ms`)
   - **Repro:** Open `http://localhost:3000/` in a browser profile with a legacy service-worker registration → repeated `404`s.
   - **Minimal Fix:** Either remove any stale SW registration reference or ship a tiny self-unregistering `site/public/sw.js` (`self.registration.unregister()`).

---

### Low — Performance, UX & Accessibility Polish

4. **Redundant full-portal refetch storm after every key/project mutation**
   - **Where:** `cloud/src/App.tsx` (handlers passed to `ProjectKeysPanel` / `ProjectDetailView`)
   - **Observed Network Trace:** Every `POST /projects`, `POST /api-keys`, `POST /rotate`, and `POST /revoke` fired `GET /api/cloud/console/summary` **plus** `POST /api/cloud/bootstrap` + `GET /api-keys` + `GET /invoices` + `GET /activation` + `GET /team` + `GET /workspaces` (7 requests per single button click).
   - **Minimal Fix:** Refresh only `loadConsoleSummary()` (and `apiKeys` state) after project/key mutations instead of calling `loadPortal()` (`bootstrap`, `invoices`, `team`, `workspaces`).

5. **Frequent `GET /api/cloud/approvals/pending` fetches on every sidebar tab change**
   - **Where:** `cloud/src/App.tsx`
   - **Observed Network Trace:** Fired repeatedly across tab switches (`#103`, `#106`, `#110`, `#113`, `#171`, `#174`, `#178`, `#208`–`#228`). All returned `200 OK`, no errors, just extra BFF load.
   - **Minimal Fix:** Throttle/dedupe with a short TTL (e.g., 10–15s) or rely on SSE push when connected.

6. **Missing `autocomplete` attributes on password & API key inputs**
   - **Where:**
     - `cloud/src/components/OrbitAuthPage.tsx` (`/app/login` password input → add `autoComplete="current-password"` for sign-in, `"new-password"` for sign-up)
     - `cloud/src/components/ConsoleView.tsx` & `ProviderKeysSection.tsx` (`/app/projects`, `/app/console`, `/app/provider-keys` API key inputs → add `autoComplete="off"` so password managers do not offer to save API keys as login passwords)
     - `AccountLayout` / Security tab (`/app/security` → add `autoComplete="new-password"`)

7. **Missing explicit `aria-label` on `ProjectKeysPanel` inputs**
   - **Where:** `cloud/src/components/ProjectKeysPanel.tsx`
   - **Finding:** Both the `"Key label (e.g. Dev Laptop, Prod API)"` text input and the `"Use $ORBIT_API_KEY env var"` checkbox returned `aria-label: null`.

8. **No semantic `<h1>`/`<h2>` inside `<main>` on `/app/dashboard`**
   - **Where:** `cloud/src/components/DashboardView.tsx`
   - **Finding:** `document.querySelector("main h1, main h2")` returned `null`. Add a visible or `sr-only` `<h1>Dashboard</h1>` for screen readers.

9. **Email input icon clearance check on `/app/login`**
   - **Verified Live:** `padding-left: 41.25px`, `iconRightPx: 899`, `inputLeftPx: 870`, **+13px clearance** between `@` icon and typed text. **PASS (fixed).**

---

## 4. Security & Secret Hygiene Confirmation

- **DOM Secret Scan (all 16 sidebar tabs + `/app/` + `/app/login`):** **`0` raw `orb_proj_...`, `orb_ws_...`, or `nvapi-...` leaks.**
- **`localStorage` Scan:** Contains **only** `orbit_cloud_jwt`. Zero API keys or provider secrets stored.
- **Reveal Endpoint Headers (`POST /api/cloud/api-keys/:id/reveal`):**
  - `cache-control: no-store`
  - `x-robots-tag: noindex, nofollow`
  - `x-frame-options: DENY`
  - `x-content-type-options: nosniff`
- **Post-Delete Key Revocation:** Deleting `p3-ui-probe` returned `200`, removed the project immediately, and its previously active `orb_proj_...` key returned **`401 Unauthorized`** on the very next `GET /api/v1/models` call.
- **Console Errors:** **`0`** unexpected errors during normal browsing and all 16 tab sweeps. *(The single `401` logged at the end of Flow 8 was our intentional post-delete revocation check.)*
- **Note on Request Cancellations:** Rapidly switching across 16 tabs triggered clean `AbortController` cancellations (`net::ERR_ABORTED` on in-flight `/approvals/pending` and `/workflows`), proving stale responses are aborted properly.
- **Password Hygiene Reminder:** Rotate the test password previously shared in chat once Part 3B is complete.
