# ADR-001: Intelligent Multi-Model Orchestration with Untrusted Planning LLM

**Status:** Proposed  
**Date:** December 17, 2026  
**Scope:** Phase 3 (`CAP-012` — `orbit-planner`, `orbit-router`, `orbit-verifier`, `ContextBuilder`)

---

## Context

Users increasingly submit high-level goals that require decomposing work across specialized models (e.g., a reasoning model for planning, a coding model for implementation, a fast economy model for triage, and a verifier model for QA). Letting an LLM directly orchestrate tools, spawn unbounded tasks, or forward entire conversation histories across models introduces prompt-injection escalation, runaway spend, context bloat, and non-recoverable failures.

---

## Decision

Introduce **Intelligent Multi-Model Orchestration (`CAP-012`)** with a strict **Proposer / Authority Split**:

1. **Planning Engine (`automatic`, `fixed`, `fallback`):** Calls a configurable Planning LLM *through the Model Gateway* to produce a structured `PlanProposal` (task DAG, capability hints, model requirements, context bindings, verification spec).
2. **Authoritative Rust Kernel Validation:** The Planning LLM is treated as an **untrusted proposer**. `orbitd` deterministically validates JSON schema, DAG acyclicity, `AgentSpec.capability_ceiling`, `BudgetHierarchy` headroom, and optional human approval gates before admitting any task.
3. **Model Router & Artifact-Backed Context Builder:** `ModelRouter` selects registered models by capabilities, live health, context window, `NanoUsd` cost, and policy. `ContextBuilder` constructs bounded `ContextPack` inputs from content-addressed `ArtifactStore` digests rather than forwarding full transcripts.
4. **Orchestrator & Verification Engine:** `VerificationEngine` validates outputs before terminal `COMPLETED`, triggering bounded replanning (`max_replans`) on semantic failures while keeping worker-crash recovery on the existing `attempt_epoch` path.

---

## Alternatives Considered

* **Alternative A (SDK-side planning loop in Python):** Rejected—violates the Authority Boundary (Rust must own state, budgets, DAGs, and recovery) and breaks language neutrality.
* **Alternative B (Forward full conversation history between models):** Rejected—causes quadratic token cost, hits smaller context windows, and leaks irrelevant/private context.

---

## Consequences

* **Positive:** Single-prompt multi-model workflows gain ORBIT's `0.00` budget overshoot, capability attenuation, crash recovery, and full causal traces.
* **Negative / Tradeoff:** Adds a planning latency step and requires strict JSON schema maintenance for `PlanProposal` and `VerificationSpec`.
