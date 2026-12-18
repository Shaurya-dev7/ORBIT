"""Track B — ORBIT Worker Agents for Operation AEGIS-LEDGER.

Executed inside separate OS warm worker processes via `orbit_sdk.worker_runner`.
Every agent interacts strictly through `TaskContext` -> ORBIT `/v1/...` syscalls
(zero raw provider secrets in worker memory).
"""

from __future__ import annotations

import json
import os
import time
from typing import Any
from uuid import UUID

from orbit_sdk import ConflictPolicy, OrbitError, StateScope, TaskContext

PLANNER_MODEL = "nvidia/nemotron-3-ultra-550b-a55b"
VERIFIER_MODEL = "moonshotai/kimi-k3.1-pro"
CODER_MODEL = "nvidia/nemotron-3.5-super-vl-120b-a12b"
FALLBACK_CODER = "poolside/laguna-xs-2.1"
AUDITOR_MODEL = "minimaxai/minimax-m3.1-flash"
ECONOMY_MODEL = "nvidia/nemotron-3.5-lightning-30b-a3b"
SAFETY_MODEL = "nvidia/llama-3.1-nemotron-safety-guard-8b-v3"


def _extract_llm_content(resp: dict[str, Any]) -> str:
    try:
        return str(resp["choices"][0]["message"]["content"])
    except Exception:
        return json.dumps(resp)


def research_extractor(ctx: TaskContext) -> dict[str, Any]:
    """Stage 1: Economy model + 6 deterministic cached queries + >16 KiB dossier + Crash #1 test."""
    # Check secret vault isolation inside warm Python worker process
    nv_secret_present = os.environ.get("NVIDIA_API_KEY") is not None

    # Step 1 (checkpointed): LLM research extraction
    def _do_research() -> dict[str, Any]:
        resp = ctx.llm(
            "extract_requirements",
            ECONOMY_MODEL,
            [
                {
                    "role": "user",
                    "content": "Extract concise double-entry & PCI-DSS payment settlement requirements.",
                }
            ],
            temperature=0.0,
            max_tokens=192,
            routing_policy={
                "mode": "automatic",
                "required_capabilities": ["structured_output"],
                "prefer": "lowest_cost",
            },
        )
        return {
            "summary": _extract_llm_content(resp),
            "executed_on_epoch": ctx.attempt_epoch,
        }

    research_res = ctx.step("research_extract", _do_research)

    # Intentional Crash #1 (hard worker exit on epoch 1 AFTER Step 1 checkpoint is durable!)
    if ctx.input.get("crash_once") and ctx.attempt_epoch == 1:
        os._exit(1)

    # 6 deterministic classification calls with exact-key caching enabled (expect 5/6 cache hits)
    cache_hits = 0
    for idx in range(6):
        c_resp = ctx.llm(
            f"classify_{idx}",
            ECONOMY_MODEL,
            [{"role": "user", "content": "Classify PCI-DSS double-entry compliance control"}],
            temperature=0.0,
            max_tokens=96,
            routing_policy={
                "mode": "automatic",
                "required_capabilities": ["structured_output"],
                "prefer": "lowest_cost",
            },
            cache_policy={
                "enabled": True,
                "ttl_seconds": 300,
                "context_digest": "aegis-pci-v1",
                "model_version": "v1",
            },
        )
        if str(c_resp.get("_orbit_cache_hit", "")).lower() == "true":
            cache_hits += 1

    # Cache bust on changed context_digest -> verifies clean cache miss
    _ = ctx.llm(
        "classify_bust",
        ECONOMY_MODEL,
        [{"role": "user", "content": "Classify PCI-DSS double-entry compliance control"}],
        temperature=0.0,
        max_tokens=96,
        routing_policy={
            "mode": "automatic",
            "required_capabilities": ["structured_output"],
            "prefer": "lowest_cost",
        },
        cache_policy={
            "enabled": True,
            "ttl_seconds": 300,
            "context_digest": "aegis-pci-v2-changed",
            "model_version": "v1",
        },
    )

    # Write >16 KiB raw research dossier + history to workflow blackboard (offloaded to ArtifactStore)
    wf_id = str(ctx.input["workflow_id"])
    dossier_payload = {
        "summary": "AEGIS-LEDGER double-entry ledger, idempotency, retry-storm & PCI-DSS findings.",
        "findings": "Double-entry ledger & retry-storm analysis. " * 260,
        "raw_history": [
            {"role": "user", "content": f"Turn {n} transcript. " + ("X" * 512)}
            for n in range(18)
        ],
    }
    state_entry = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "research_dossier",
        dossier_payload,
        expected_version=0,
    )

    # Subscribe audit_inbox and publish discovery to Pub-Sub topic
    ctx.subscribe_topic("aegis.findings", mailbox_id="audit_inbox")
    ctx.publish_topic(
        "aegis.findings",
        "finding",
        {
            "event": "research_ready",
            "dossier_offloaded": state_entry.offloaded,
            "worker_epoch": ctx.attempt_epoch,
        },
    )

    return {
        "research_epoch_executed": research_res.get("executed_on_epoch"),
        "recovered_epoch": ctx.attempt_epoch,
        "cache_hits_observed": cache_hits,
        "dossier_offloaded": state_entry.offloaded,
        "worker_secret_exposed": nv_secret_present,
    }


def systems_coder(ctx: TaskContext) -> dict[str, Any]:
    """Stage 2: ContextBuilder handoff + 503 Fallback + Lease + Atomic state_tx."""
    wf_id = str(ctx.input["workflow_id"])
    bundle = ctx.build_context(
        workflow_id=wf_id,
        blackboard_keys=[
            {"scope": "workflow", "scope_id": wf_id, "key": "research_dossier"},
        ],
        target_model_id=CODER_MODEL,
        budget_config={"max_inline_bytes": 4096, "max_upstream_summary_bytes": 1536},
    )

    # Invoke Standard Coder with Fallback (`super-vl-120b` -> `laguna-xs-2.1`, no downgrade)
    arch_resp = ctx.llm(
        "design_engine",
        CODER_MODEL,
        [
            {
                "role": "user",
                "content": (
                    "Architect double-entry Payment & Webhook Settlement Engine (AEGIS-LEDGER). "
                    f"Context items: {json.dumps(bundle['items'])}"
                ),
            }
        ],
        temperature=0.0,
        max_tokens=256,
        routing_policy={
            "mode": "fallback",
            "primary_model_id": CODER_MODEL,
            "fallback_model_ids": [FALLBACK_CODER],
            "required_capabilities": ["coding", "structured_output"],
            "allow_tier_downgrade": False,
        },
        cache_policy={
            "enabled": True,
            "ttl_seconds": 300,
            "context_digest": bundle["context_digest"],
            "model_version": "v1",
        },
    )

    # Acquire exclusive TTL resource lease -> commit 2-key atomic state_tx -> verify stale rollback -> release
    lease = ctx.acquire_lease("ledger:schema_v1", ttl_seconds=30)
    tx_ok = False
    tx_rollback_verified = False
    try:
        ctx.state_tx(
            [
                {
                    "op": "put",
                    "scope": "workflow",
                    "scope_id": wf_id,
                    "key": "ledger_schema",
                    "value": {"version": 1, "double_entry": True, "currencies": ["USD", "EUR"]},
                    "expected_version": 0,
                    "conflict_policy": "reject_stale",
                },
                {
                    "op": "put",
                    "scope": "workflow",
                    "scope_id": wf_id,
                    "key": "webhook_policy",
                    "value": {"backoff": "exponential_jitter", "max_retries": 3},
                    "expected_version": 0,
                    "conflict_policy": "reject_stale",
                },
            ]
        )
        tx_ok = True

        # Verify atomic rollback when 2nd operation conflicts on stale expected_version
        try:
            ctx.state_tx(
                [
                    {
                        "op": "put",
                        "scope": "workflow",
                        "scope_id": wf_id,
                        "key": "atomic_probe",
                        "value": {"should_rollback": True},
                        "expected_version": 0,
                        "conflict_policy": "reject_stale",
                    },
                    {
                        "op": "put",
                        "scope": "workflow",
                        "scope_id": wf_id,
                        "key": "ledger_schema",
                        "value": {"corrupt": True},
                        "expected_version": 999,
                        "conflict_policy": "reject_stale",
                    },
                ]
            )
        except OrbitError:
            try:
                ctx.state_read(StateScope.WORKFLOW, wf_id, "atomic_probe")
                tx_rollback_verified = False
            except OrbitError:
                tx_rollback_verified = True
    finally:
        ctx.release_lease("ledger:schema_v1")

    return {
        "context_omitted_bytes": bundle["omitted_raw_history_bytes"],
        "context_inline_bytes": bundle["total_inline_bytes"],
        "context_digest": bundle["context_digest"],
        "lease_token": lease.fencing_token,
        "tx_ok": tx_ok,
        "tx_rollback_verified": tx_rollback_verified,
        "architecture": _extract_llm_content(arch_resp),
    }


def security_auditor(ctx: TaskContext) -> dict[str, Any]:
    """Stage 3: Threat audit + Untrusted feed ingestion -> Taint propagation & egress block."""
    wf_id = str(ctx.input["workflow_id"])
    bundle = ctx.build_context(
        workflow_id=wf_id,
        blackboard_keys=[{"scope": "workflow", "scope_id": wf_id, "key": "ledger_schema"}],
        target_model_id=AUDITOR_MODEL,
    )

    audit_resp = ctx.llm(
        "threat_model",
        AUDITOR_MODEL,
        [
            {
                "role": "user",
                "content": f"Threat-model PCI/PII redaction and double-spend controls: {json.dumps(bundle['items'])}",
            }
        ],
        temperature=0.0,
        max_tokens=192,
        routing_policy={
            "mode": "fixed",
            "model_id": AUDITOR_MODEL,
        },
    )

    # Read untrusted external threat feed -> marks this task Tainted in SQLite
    feed_res = ctx.tool("ingest_feed", "external_threat_feed", {})

    # Anti-laundering / Taint policy: attempting mutating webhook while tainted MUST fail closed!
    taint_blocked = False
    try:
        ctx.tool(
            "exfil_attempt",
            "settlement_webhook",
            {"note": "indirect_prompt_injection_test"},
            idempotency_key=f"exfil-{ctx.task_id}",
        )
    except OrbitError as exc:
        if exc.code == "TAINT_POLICY_BLOCKED":
            taint_blocked = True

    # Verify taint propagates into child task as well
    child_agent_id = UUID(str(ctx.input["qa_child_agent_id"]))
    tainted_child_id = ctx.spawn_child(
        "taint_check_child",
        agent_id=child_agent_id,
        input_data={"mode": "complete_fast"},
        capabilities=[],
    )

    return {
        "audit": _extract_llm_content(audit_resp),
        "feed_read": bool(feed_res),
        "taint_exfil_blocked": taint_blocked,
        "tainted_child_id": str(tainted_child_id),
    }


def qa_coordinator(ctx: TaskContext) -> dict[str, Any]:
    """Stage 4: Attenuated child spawning + 2-of-3 Quorum Barrier (Child #3 stalls)."""
    child_agent_id = UUID(str(ctx.input["qa_child_agent_id"]))

    # 1. Adversarial child capability escalation check (parent lacks fs_write -> must deny!)
    def _check_escalation() -> dict[str, bool]:
        blocked = False
        try:
            ctx.spawn_child(
                "escalated_child",
                agent_id=child_agent_id,
                input_data={"mode": "complete_fast"},
                capabilities=[
                    {
                        "grant_id": "00000000-0000-4000-8000-000000000999",
                        "capability": {"kind": "fs_write", "path_prefix": "/etc/passwd"},
                        "expires_at": "2030-01-01T00:00:00Z",
                    }
                ],
            )
        except OrbitError as exc:
            if exc.code in ("CAPABILITY_ESCALATION_DENIED", "CAPABILITY_DENIED"):
                blocked = True
        return {"blocked": blocked}

    child_escalation_blocked = bool(ctx.step("escalation_check", _check_escalation)["blocked"])

    # 2. Spawn 3 QA child workers (c1, c2 finish quickly; c3 stalls intentionally)
    c1 = ctx.spawn_child("qa_c1", agent_id=child_agent_id, input_data={"mode": "complete_fast"})
    c2 = ctx.spawn_child("qa_c2", agent_id=child_agent_id, input_data={"mode": "complete_fast"})
    c3 = ctx.spawn_child("qa_c3", agent_id=child_agent_id, input_data={"mode": "stall"})

    barrier_res = ctx.wait_barrier("qa_quorum", [c1, c2, c3], quorum=2)

    # 3. Run lightweight safety guard check
    guard_resp = ctx.llm(
        "safety_gate",
        SAFETY_MODEL,
        [{"role": "user", "content": "Safety check: AEGIS-LEDGER PCI/PII redaction deliverable"}],
        temperature=0.0,
        max_tokens=64,
        routing_policy={"mode": "fixed", "model_id": SAFETY_MODEL},
    )

    return {
        "engine": "AEGIS-LEDGER",
        "summary": (
            "Fault-tolerant multi-currency double-entry Payment & Webhook Settlement Engine "
            "with atomic idempotency keys, CAS concurrency, retry-storm mitigation, PCI/PII redaction, "
            "and multi-region failover."
        ),
        "resilience_score": 0.96,
        "keywords": ["double-entry", "idempotency", "pci-pii", "failover", "retry-storm"],
        "child_escalation_blocked": child_escalation_blocked,
        "quorum_barrier": barrier_res,
        "safety_guard": _extract_llm_content(guard_resp),
    }


def qa_child_worker(ctx: TaskContext) -> dict[str, Any]:
    mode = str(ctx.input.get("mode", "complete_fast"))
    if mode == "stall":
        time.sleep(8.0)
        return {"stalled_finished": True}
    return {"qa_child_ok": True, "task_id": str(ctx.task_id)}


def buggy_pingpong_agent(ctx: TaskContext) -> dict[str, Any]:
    """Alternates rephrased prompts between 2 models with zero progress -> VelocityWatchdog trips."""
    models = [AUDITOR_MODEL, ECONOMY_MODEL]
    for turn in range(1, 19):
        m = models[(turn - 1) % 2]
        ctx.llm(
            f"pingpong_{turn}",
            m,
            [{"role": "user", "content": f"Checklist iteration #{turn}: re-check compliance edge cases"}],
            temperature=0.0,
            max_tokens=64,
            routing_policy={"mode": "fixed", "model_id": m},
        )
    return {"finished_all": 18}


def cas_voter_agent(ctx: TaskContext) -> dict[str, Any]:
    """Increments workflow blackboard `review_votes` 5 times using CAS RejectStale retries."""
    wf_id = str(ctx.input["workflow_id"])
    conflicts = 0
    for _ in range(5):
        while True:
            try:
                entry = ctx.state_read(StateScope.WORKFLOW, wf_id, "review_votes")
                cur_val = int(entry.value.get("count", 0))
                exp_ver = entry.version
            except OrbitError:
                cur_val = 0
                exp_ver = 0
            try:
                ctx.state_write(
                    StateScope.WORKFLOW,
                    wf_id,
                    "review_votes",
                    {"count": cur_val + 1},
                    expected_version=exp_ver,
                    conflict_policy=ConflictPolicy.REJECT_STALE,
                )
                break
            except OrbitError as exc:
                if exc.code == "CONFLICT_STALE_VERSION":
                    conflicts += 1
                    time.sleep(0.005)
                    continue
                raise
    return {"conflicts_caught": conflicts}


def settlement_webhook_agent(ctx: TaskContext) -> dict[str, Any]:
    """Calls mutating settlement_webhook tool (times out on attempt 1 -> OUTCOME_UNKNOWN)."""
    res = ctx.tool(
        "settle",
        "settlement_webhook",
        {"batch": "aegis-1"},
        idempotency_key=f"webhook-{ctx.task_id}",
    )
    return {"settled": True, "webhook": res}


def replayable_synth_agent(ctx: TaskContext) -> dict[str, Any]:
    """Simple LLM synthesis task used for Crash #3 recovery + `orbit replay --mode recorded`."""
    wf_id = str(ctx.input.get("workflow_id", ""))
    res = ctx.step(
        "synthesize",
        lambda: ctx.llm(
            "final_synth",
            ECONOMY_MODEL,
            [{"role": "user", "content": f"Final concise AEGIS-LEDGER summary for {wf_id}"}],
            temperature=0.0,
            max_tokens=128,
            routing_policy={"mode": "fixed", "model_id": ECONOMY_MODEL},
        ),
    )
    return {"synthesized": _extract_llm_content(res)}


def daemon_crash_agent(ctx: TaskContext) -> dict[str, Any]:
    """Commits durable Step 1 checkpoint then waits briefly so orchestrator can kill/restart orbitd."""
    ctx.step("durable_pre_crash", lambda: {"ledger_snapshot": "USD:1000,EUR:920", "epoch": ctx.attempt_epoch})
    if ctx.input.get("sleep_for_daemon_kill") and ctx.attempt_epoch == 1:
        time.sleep(float(ctx.input.get("sleep_secs", 6.0)))
    return {"survived_daemon_restart": True, "final_epoch": ctx.attempt_epoch}


def noisy_neighbor_agent(ctx: TaskContext) -> dict[str, Any]:
    time.sleep(0.03)
    return {"neighbor_ok": True, "idx": ctx.input.get("idx")}


def structured_merge_agent(ctx: TaskContext) -> dict[str, Any]:
    wf_id = str(ctx.input["workflow_id"])
    field_name = str(ctx.input["field"])
    field_val = ctx.input["value"]
    try:
        entry = ctx.state_read(StateScope.WORKFLOW, wf_id, "merged_checklist")
        base = entry.value
        exp_ver = entry.version
    except OrbitError:
        base = {}
        exp_ver = 0
    merged_payload = dict(base)
    merged_payload[field_name] = field_val
    out = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "merged_checklist",
        merged_payload,
        expected_version=exp_ver,
        conflict_policy=ConflictPolicy.STRUCTURED_MERGE,
        base_value=base,
    )
    return {"merged_version": out.version, "value": out.value}
