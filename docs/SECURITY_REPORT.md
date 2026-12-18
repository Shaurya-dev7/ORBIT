# ORBIT Phase 2 Security Report

> **Scope:** Authoritative kernel boundaries, secret isolation, capability attenuation, cryptographic tool pinning, dynamic taint tracking, and zombie epoch fencing.

---

## 1. Verified Security Controls & Automated Proofs

| Security Boundary | Mechanism | Backing Automated Test(s) |
| --- | --- | --- |
| **Worker Env Secret Scrubbing** | `env_clear()` + strict OS-var allowlist; `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` / `GEMINI_API_KEY` never enter worker env | `worker_env_scrubs_raw_provider_api_keys` (`worker_supervision.rs`), `test_e2e_python_kernel.py` |
| **Kernel Secret Vault & Redaction** | Out-of-band bearer header injection + response/error secret scrubbing | `capability_denial_live_revocation_loop_breaker_and_secret_redaction` (`gateway_e2e.rs`) |
| **Default-Deny Capability & Live Revocation** | Explicit `CapabilitySet` checks before LLM/tool dispatch + mid-run revocation | `gateway_e2e.rs`, `unauthorized_tool_denied_and_mcp_rug_pull_quarantine` (`tool_gateway_e2e.rs`) |
| **Capability Attenuation (`INV-06`)** | `child_caps ⊆ parent_caps` and `child_expires_at <= parent_expires_at` | `budget_capability_props.rs` (`prop_delegate_rejects_unsubsumed_or_longer_expiry`) |
| **MCP Rug-Pull Pinning & Quarantine** | SHA-256 pin of `(name, description, inputSchema)`; 1-byte drift auto-quarantines tool (`TOOL_DEFINITION_DRIFT` -> `TOOL_QUARANTINED`) until `approve-pin` | `unauthorized_tool_denied_and_mcp_rug_pull_quarantine` (`tool_gateway_e2e.rs`) |
| **Dynamic Taint Tracking (IFC)** | Monotonic `TaintState` persisted in SQLite (`tasks.taint_state_json`); blocks `Tainted` tasks from `Mutating` or external egress (`Http`/`Mcp`) calls (`TAINT_POLICY_BLOCKED`) | `taint_blocks_mutating_egress_and_persists_across_reopen` (`tool_gateway_e2e.rs`) |
| **Confined Filesystem Traversal Defense** | Rejects `..`, `\`, `%2e`, `%2f`, null bytes, and symlink escapes outside `root_dir` | `artifact_paging_outcome_unknown_and_fs_traversal_defense` (`tool_gateway_e2e.rs`), `prop_traversal_paths_always_rejected` |
| **Zombie Epoch Fencing (`INV-02`)** | Monotonic `attempt_epoch`; stale writes rejected with `STALE_EPOCH` + `ZombieEpochRejected` | `task_fsm_props.rs`, `chaos_100.rs`, `worker_supervision.rs` |
| **OTel Span Privacy** | `capture_content = false` by default; raw prompts/responses excluded from exported spans | `otel_genai_spans_share_trace_id_and_redact_content` (`observability_e2e.rs`) |
