# ORBIT Enterprise Security & Architecture FAQ

Technical answers for CISO, InfoSec, and Procurement teams evaluating **ORBIT `v1.0.0`**.

---

### 1. What is ORBIT's core security model?
ORBIT enforces **6 Kernel Invariants (`INV-01`–`INV-06`)** inside a Rust daemon (`orbitd`):
- **Default-Deny Capabilities (`INV-06`):** Agents start with zero implicit permissions; child tasks cannot escalate beyond parent grants (`child_caps ⊆ parent_caps`), and sensitive tool arguments can be cryptographically parameter-bound (`bound_params`) before untrusted text is read.
- **Mandatory Syscall Boundary (`INV-03`):** Worker processes (`orbit-worker`) and sandboxes (`orbit-sandbox`) never hold raw LLM provider API keys in environment variables, files, or prompts. All inference passes through ORBIT's gateway using scoped, per-task, per-epoch HMAC-SHA256 worker tokens (`ORBIT_TASK_TOKEN`).
- **Fencing (`INV-02`):** Every dispatch increments a monotonic `attempt_epoch`; stale/zombie workers are rejected with `409 STALE_EPOCH`.

### 2. How are tenant LLM API keys (BYOK) encrypted?
Every tenant BYOK key is encrypted at rest using **AES-256-GCM** (`orbit-core` pure-Rust AEAD) with a 256-bit `ORBIT_VAULT_MASTER_KEY` and per-record random nonce. Decryption occurs strictly in-memory inside the gateway at request time.

### 3. How is multi-tenant data isolated in PostgreSQL?
ORBIT uses **PostgreSQL 17 Row-Level Security (`orbit_tenant_isolation`)** across tenant tables (`tasks`, `shared_state`, `tenant_provider_keys`, `tenant_members`, `tenant_invites`, etc.). Every transaction binds `set_config('orbit.tenant_id', ..., true)` before executing tenant queries.

### 4. What can the ORBIT Super-Admin ("God Mode") console see?
ORBIT enforces a **Zero-Knowledge Law**: admin endpoints (`/v1/admin/*`) NEVER decrypt or return raw tenant BYOK keys or plaintext `orb_...` API keys — only safe metadata and masked hints (`sk-...1234`). Every mutating admin action requires an explicit `X-Admin-Reason` header and writes to an immutable **SHA-256 hash-chained `admin_audit_log`**, protected by Neon Auth JWT + Cloudflare Access MFA/Passkey (`REQUIRE_CF_ACCESS=1`).

### 5. How does ORBIT isolate untrusted agent code and untrusted external data?
- **Execution Isolation:** User agent code never runs inside `orbitd`. Tier 1 uses separate OS child processes (`orbit-worker`); Tier 2 supports **Wasmtime/WASI** (fuel & memory limits) and hardened **OCI/Docker containers** (`--cap-drop=ALL`, read-only rootfs, network isolation).
- **Prompt Injection & Taint Defense:** External inputs are tagged `UntrustedExternal` and processed via ORBIT's CaMeL-style `QuarantinedReader` (`Q-LLM`), preventing untrusted text from silently authorizing sensitive tool calls or laundering taint through shared memory.
- **PII Shield:** Gateway streaming and non-streaming responses apply boundary-aware PII redaction (email, phone, card, Aadhaar/PAN/tax ID patterns) configurable per tenant (`strict`, `dpdp`, `off`).

### 6. How does ORBIT handle external side-effect crashes (`OUTCOME_UNKNOWN`)?
Per **`INV-05`**, if a worker crashes or times out while an external side effect is `IN_FLIGHT`, ORBIT marks it `OUTCOME_UNKNOWN` and transitions the task to `PAUSED` rather than blindly retrying. Operators resolve it explicitly (`orbit approve` / `POST /v1/effects/{id}/resolve`). Determinism in ORBIT strictly means **deterministic runtime control and recorded-input replay**, never claiming universal exactly-once external side effects.

### 7. How do you support DPDP Act 2023 (India) and CERT-In readiness?
- **DPDP Rule 3 Consent:** Versioned, itemised consent records (`notice_purposes`, `consent_version`) captured at onboarding.
- **Self-Serve DSAR:** Tenants can download a SHA-256-verified JSON data export (`/v1/tenant/privacy/export`) and trigger workspace deletion (`/v1/tenant/privacy/delete-workspace`), which immediately shreds BYOK keys and revokes API keys while preserving statutory GST tax invoices (`ORB/YY-YY/NNNN`).
- **CERT-In Clock Sync:** Oracle VPS bootstrap enables `chrony` NTP synchronization and appends UTC timestamps to the hash-chained audit log.

### 8. Does Enterprise VPC licensing phone home?
**No.** Commercial builds (`--features commercial`) verify **offline Ed25519-signed `orb_lic_v1` keys** against an embedded public key (`ORBIT_BUILD_LICENSE_PUBKEY_HEX`) and a monotonic SQLite/PostgreSQL anti-clock-rollback watermark (`0012_license_watermark.sql`). Zero outbound license checks occur.
