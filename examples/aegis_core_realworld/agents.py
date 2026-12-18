"""Track B — ORBIT Multi-Model OS Worker Agents (10-Model Organization -> `target/aegis_core_inside/`)."""

from __future__ import annotations

import ast
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any
from uuid import UUID

from orbit_sdk import ConflictPolicy, OrbitError, StateScope, TaskContext

from contract_spec import CORE_MODULE_CONTRACT, strip_code_fences


def _msg_text(resp: dict[str, Any]) -> str:
    try:
        msg = resp["choices"][0]["message"]
        return str(msg.get("content") or "")
    except Exception:
        return json.dumps(resp)


def _m(ctx: TaskContext, default_slug: str) -> str:
    mmap = ctx.input.get("model_map") or {}
    return str(mmap.get(default_slug, default_slug))


def _extract_module_signatures(target_dir: Path) -> str:
    """Extracts public class/method/function signatures from generated Python modules."""
    sections: list[str] = []
    for fname in ("ledger_engine.py", "fraud_detector.py", "concurrency_guard.py"):
        fpath = target_dir / fname
        if not fpath.is_file():
            continue
        src = fpath.read_text(encoding="utf-8", errors="replace")
        sigs: list[str] = []
        try:
            tree = ast.parse(src)
            for node in tree.body:
                if isinstance(node, ast.ClassDef):
                    methods = [
                        f"  def {m.name}({', '.join(a.arg for a in m.args.args)})"
                        for m in node.body
                        if isinstance(m, ast.FunctionDef) and not m.name.startswith("_")
                    ]
                    sigs.append(f"class {node.name}:\n" + ("\n".join(methods) if methods else "  ..."))
                elif isinstance(node, ast.FunctionDef) and not node.name.startswith("_"):
                    sigs.append(f"def {node.name}({', '.join(a.arg for a in node.args.args)})")
        except SyntaxError:
            sigs.append("<syntax_error: inspect raw excerpt>")
        sections.append(f"### {fname}\n" + "\n".join(sigs))
    return "\n\n".join(sections)


def _read_bounded_code_excerpts(target_dir: Path, per_file_chars: int = 1200) -> dict[str, str]:
    """Reads bounded excerpts of generated deliverables so audit/spec agents never run blind."""
    excerpts: dict[str, str] = {}
    for fname in ("ledger_engine.py", "fraud_detector.py", "concurrency_guard.py", "storage_schema.sql"):
        fpath = target_dir / fname
        if fpath.is_file():
            excerpts[fname] = fpath.read_text(encoding="utf-8", errors="replace")[:per_file_chars]
    return excerpts


def step_research_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #3 (step-5-preview) + Role #8 (lightning-30b-a3b) + Crash #1 checkpoint recovery."""
    if "workflow_id" not in ctx.input or ctx.input.get("behavior") == "succeed":
        return {"planned_node_ok": True, "agent": "researcher"}
    nv_secret_present = os.environ.get("NVIDIA_API_KEY") is not None
    research_model = _m(ctx, "stepfun-ai/step-5-preview")
    cls_model = _m(ctx, "nvidia/nemotron-3.5-lightning-30b-a3b")

    def _do_research() -> dict[str, Any]:
        resp = ctx.llm(
            "extract_architecture_invariants",
            research_model,
            [
                {
                    "role": "user",
                    "content": "Extract concise distributed systems invariants for AEGIS-CORE double-entry ledger, idempotency, velocity fraud detection, CAS store, and SQLite CHECK/FK schema.",
                }
            ],
            temperature=0.0,
            max_tokens=1024,
            chat_template_kwargs={"enable_thinking": False},
            routing_policy={"mode": "fixed", "model_id": research_model},
        )
        return {
            "summary": _msg_text(resp),
            "executed_on_epoch": ctx.attempt_epoch,
        }

    research_res = ctx.step("research_extract", _do_research)

    # Intentional Crash #1: hard worker exit on Attempt 1 AFTER Step 1 checkpoint is durable!
    if ctx.input.get("crash_once") and ctx.attempt_epoch == 1:
        os._exit(1)

    # 8 deterministic risk classifications with Exact-Key Cache (expect >= 6 hits at $0!)
    cache_hits = 0
    for idx in range(8):
        c_resp = ctx.llm(
            f"classify_{idx}",
            cls_model,
            [
                {
                    "role": "user",
                    "content": "classify_risk: Classify PCI-DSS double-entry compliance control (JSON only).",
                }
            ],
            temperature=0.0,
            max_tokens=128,
            routing_policy={"mode": "fixed", "model_id": cls_model},
            cache_policy={
                "enabled": True,
                "ttl_seconds": 300,
                "context_digest": "aegis-core-risk-v1",
                "model_version": "v1",
            },
        )
        if str(c_resp.get("_orbit_cache_hit", "")).lower() == "true":
            cache_hits += 1

    # Digest mutation -> forces a clean cache miss
    _ = ctx.llm(
        "classify_bust",
        cls_model,
        [
            {
                "role": "user",
                "content": "classify_risk: Classify PCI-DSS double-entry compliance control (JSON only).",
            }
        ],
        temperature=0.0,
        max_tokens=128,
        routing_policy={"mode": "fixed", "model_id": cls_model},
        cache_policy={
            "enabled": True,
            "ttl_seconds": 300,
            "context_digest": "aegis-core-risk-v2-mutated",
            "model_version": "v1",
        },
    )

    wf_id = str(ctx.input["workflow_id"])
    dossier_payload = {
        "summary": str(research_res.get("summary", ""))[:1800],
        "invariants": ["integer_minor_units", "idempotency_payload_hash", "impossible_travel", "cas_monotone"],
        "raw_history": [
            {"role": "user", "content": f"Turn {n} research transcript. " + ("X" * 768)}
            for n in range(26)
        ],
    }
    state_entry = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "research_dossier",
        dossier_payload,
        expected_version=0,
    )

    ctx.subscribe_topic("aegis.findings", mailbox_id="audit_inbox")
    ctx.publish_topic(
        "aegis.findings",
        "finding",
        {
            "event": "research_ready",
            "dossier_offloaded": state_entry.offloaded,
            "worker_epoch": ctx.attempt_epoch,
        },
        ttl_seconds=900,
    )

    return {
        "research_epoch_executed": research_res.get("executed_on_epoch"),
        "recovered_epoch": ctx.attempt_epoch,
        "cache_hits_observed": cache_hits,
        "dossier_offloaded": state_entry.offloaded,
        "worker_secret_exposed": nv_secret_present,
    }


def ledger_coder_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #4 (nemotron-3.5-super-vl-120b-a12b) + Fallback to Role #5 + 503 failover -> ledger_engine.py."""
    if "target_dir" not in ctx.input or "workflow_id" not in ctx.input:
        return {"planned_node_ok": True, "agent": "coder_ledger"}
    wf_id = str(ctx.input["workflow_id"])
    inside_dir = Path(str(ctx.input["target_dir"]))
    inside_dir.mkdir(parents=True, exist_ok=True)
    primary = _m(ctx, "nvidia/nemotron-3.5-super-vl-120b-a12b")
    fallback = _m(ctx, "poolside/laguna-xs-2.1")

    bundle = ctx.build_context(
        workflow_id=wf_id,
        blackboard_keys=[{"scope": "workflow", "scope_id": wf_id, "key": "research_dossier"}],
        target_model_id=primary,
        budget_config={"max_inline_bytes": 4096, "max_upstream_summary_bytes": 1536},
    )

    resp = ctx.llm(
        "code_ledger_engine",
        primary,
        [
            {
                "role": "user",
                "content": (
                    f"[DELIVERABLE:ledger_engine.py]\nWrite ONLY complete runnable Python for `ledger_engine.py`.\n"
                    f"{CORE_MODULE_CONTRACT}\nContext items: {json.dumps(bundle['items'])}"
                ),
            }
        ],
        temperature=0.0,
        max_tokens=4096,
        chat_template_kwargs={"enable_thinking": False},
        routing_policy={
            "mode": "fallback",
            "primary_model_id": primary,
            "fallback_model_ids": [fallback],
            "required_capabilities": ["coding", "structured_output"],
            "allow_tier_downgrade": False,
        },
    )
    code = strip_code_fences(_msg_text(resp), "python")
    (inside_dir / "ledger_engine.py").write_text(code, encoding="utf-8")

    return {
        "file": "ledger_engine.py",
        "bytes": len(code),
        "context_omitted_bytes": bundle["omitted_raw_history_bytes"],
        "context_inline_bytes": bundle["total_inline_bytes"],
    }


def fraud_coder_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #5 (poolside/laguna-xs-2.1) -> fraud_detector.py (or bounded remediation pass)."""
    if "target_dir" not in ctx.input or "workflow_id" not in ctx.input:
        return {"planned_node_ok": True, "agent": "coder_fraud"}
    wf_id = str(ctx.input["workflow_id"])
    inside_dir = Path(str(ctx.input["target_dir"]))
    inside_dir.mkdir(parents=True, exist_ok=True)
    fraud_model = _m(ctx, "poolside/laguna-xs-2.1")
    is_remediation = bool(ctx.input.get("remediation"))
    pytest_error = str(ctx.input.get("pytest_error", ""))

    bundle = ctx.build_context(
        workflow_id=wf_id,
        blackboard_keys=[{"scope": "workflow", "scope_id": wf_id, "key": "research_dossier"}],
        target_model_id=fraud_model,
        budget_config={"max_inline_bytes": 4096, "max_upstream_summary_bytes": 1536},
    )

    prompt = (
        f"[DELIVERABLE:fraud_detector.py]\n"
        f"{'[REMEDIATION_FIX] Fix failing pytest assertion strictly!' if is_remediation else ''}\n"
        f"{('Failure details: ' + pytest_error) if pytest_error else ''}\n"
        f"Write ONLY complete runnable Python for `fraud_detector.py`.\n"
        f"{CORE_MODULE_CONTRACT}\nContext items: {json.dumps(bundle['items'])}"
    )

    resp = ctx.llm(
        "code_fraud_detector" if not is_remediation else "remediate_fraud_detector",
        fraud_model,
        [{"role": "user", "content": prompt}],
        temperature=0.0,
        max_tokens=4096,
        chat_template_kwargs={"enable_thinking": False},
        routing_policy={
            "mode": "fallback",
            "primary_model_id": fraud_model,
            "fallback_model_ids": [_m(ctx, "nvidia/nemotron-3.5-super-vl-120b-a12b")],
            "required_capabilities": ["coding", "structured_output"],
            "allow_tier_downgrade": False,
        },
    )
    code = strip_code_fences(_msg_text(resp), "python")
    (inside_dir / "fraud_detector.py").write_text(code, encoding="utf-8")

    return {
        "file": "fraud_detector.py",
        "remediation": is_remediation,
        "bytes": len(code),
    }


def db_concurrency_coder_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #6 (z-ai/glm-5.3-flash) -> concurrency_guard.py + storage_schema.sql + Lease + state_tx."""
    if "target_dir" not in ctx.input or "workflow_id" not in ctx.input:
        return {"planned_node_ok": True, "agent": "coder_db"}
    wf_id = str(ctx.input["workflow_id"])
    inside_dir = Path(str(ctx.input["target_dir"]))
    inside_dir.mkdir(parents=True, exist_ok=True)
    db_model = _m(ctx, "z-ai/glm-5.3-flash")

    guard_resp = ctx.llm(
        "code_concurrency_guard",
        db_model,
        [
            {
                "role": "user",
                "content": f"[DELIVERABLE:concurrency_guard.py]\nWrite ONLY complete runnable Python for `concurrency_guard.py`.\n{CORE_MODULE_CONTRACT}",
            }
        ],
        temperature=0.0,
        max_tokens=4096,
        chat_template_kwargs={"enable_thinking": False},
        routing_policy={"mode": "fixed", "model_id": db_model},
    )
    guard_code = strip_code_fences(_msg_text(guard_resp), "python")
    (inside_dir / "concurrency_guard.py").write_text(guard_code, encoding="utf-8")

    ddl_resp = ctx.llm(
        "code_storage_schema",
        db_model,
        [
            {
                "role": "user",
                "content": f"[DELIVERABLE:storage_schema.sql]\nWrite ONLY valid executable SQLite DDL for `storage_schema.sql`.\n{CORE_MODULE_CONTRACT}",
            }
        ],
        temperature=0.0,
        max_tokens=4096,
        chat_template_kwargs={"enable_thinking": False},
        routing_policy={"mode": "fixed", "model_id": db_model},
    )
    ddl_sql = strip_code_fences(_msg_text(ddl_resp), "sql")
    (inside_dir / "storage_schema.sql").write_text(ddl_sql, encoding="utf-8")

    lease = ctx.acquire_lease("aegis:schema_lock", ttl_seconds=30)
    tx_ok = False
    tx_rollback_verified = False
    try:
        ctx.state_tx(
            [
                {
                    "op": "put",
                    "scope": "workflow",
                    "scope_id": wf_id,
                    "key": "ledger_schema_meta",
                    "value": {"version": 1, "foreign_keys": True},
                    "expected_version": 0,
                    "conflict_policy": "reject_stale",
                },
                {
                    "op": "put",
                    "scope": "workflow",
                    "scope_id": wf_id,
                    "key": "concurrency_policy",
                    "value": {"backoff_max_sec": 30.0},
                    "expected_version": 0,
                    "conflict_policy": "reject_stale",
                },
            ]
        )
        tx_ok = True
        try:
            ctx.state_tx(
                [
                    {
                        "op": "put",
                        "scope": "workflow",
                        "scope_id": wf_id,
                        "key": "atomic_rollback_probe",
                        "value": {"corrupt": True},
                        "expected_version": 0,
                        "conflict_policy": "reject_stale",
                    },
                    {
                        "op": "put",
                        "scope": "workflow",
                        "scope_id": wf_id,
                        "key": "ledger_schema_meta",
                        "value": {"corrupt": True},
                        "expected_version": 999,
                        "conflict_policy": "reject_stale",
                    },
                ]
            )
        except OrbitError:
            try:
                ctx.state_read(StateScope.WORKFLOW, wf_id, "atomic_rollback_probe")
                tx_rollback_verified = False
            except OrbitError:
                tx_rollback_verified = True
    finally:
        ctx.release_lease("aegis:schema_lock")

    return {
        "files": ["concurrency_guard.py", "storage_schema.sql"],
        "lease_token": lease.fencing_token,
        "tx_ok": tx_ok,
        "tx_rollback_verified": tx_rollback_verified,
    }


def security_auditor_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #7 (minimax-m3.1-flash) -> security_audit.md + Taint tracking & anti-laundering."""
    if "target_dir" not in ctx.input or "workflow_id" not in ctx.input:
        return {"planned_node_ok": True, "agent": "security_auditor"}
    wf_id = str(ctx.input["workflow_id"])
    inside_dir = Path(str(ctx.input["target_dir"]))
    inside_dir.mkdir(parents=True, exist_ok=True)
    auditor_model = _m(ctx, "minimaxai/minimax-m3.1-flash")

    bundle = ctx.build_context(
        workflow_id=wf_id,
        blackboard_keys=[
            {"scope": "workflow", "scope_id": wf_id, "key": "research_dossier"},
            {"scope": "workflow", "scope_id": wf_id, "key": "ledger_schema_meta"},
        ],
        target_model_id=auditor_model,
    )
    code_excerpts = _read_bounded_code_excerpts(inside_dir, per_file_chars=1200)

    resp = ctx.llm(
        "write_security_audit",
        auditor_model,
        [
            {
                "role": "user",
                "content": (
                    f"[DELIVERABLE:security_audit.md]\n"
                    f"Write a thorough STRIDE + PCI-DSS + PII redaction + double-spend security audit markdown for AEGIS-CORE "
                    f"grounded in the actual generated code excerpts and context below.\n"
                    f"Context: {json.dumps(bundle['items'])}\n"
                    f"Generated Code Excerpts: {json.dumps(code_excerpts)}"
                ),
            }
        ],
        temperature=0.0,
        max_tokens=4096,
        chat_template_kwargs={"enable_thinking": False},
        routing_policy={
            "mode": "fallback",
            "primary_model_id": auditor_model,
            "fallback_model_ids": [
                _m(ctx, "nvidia/nemotron-3.5-super-vl-120b-a12b"),
                _m(ctx, "poolside/laguna-xs-2.1"),
            ],
            "required_capabilities": ["coding", "structured_output"],
            "allow_tier_downgrade": False,
        },
    )
    (inside_dir / "security_audit.md").write_text(_msg_text(resp).strip() + "\n", encoding="utf-8")

    feed_res = ctx.tool("ingest_feed", "external_threat_feed", {})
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

    child_agent_id = UUID(str(ctx.input["qa_child_agent_id"]))
    tainted_child_id = ctx.spawn_child(
        "taint_check_child",
        agent_id=child_agent_id,
        input_data={"mode": "complete_fast"},
        capabilities=[],
    )

    return {
        "file": "security_audit.md",
        "feed_read": bool(feed_res),
        "taint_exfil_blocked": taint_blocked,
        "tainted_child_id": str(tainted_child_id),
    }


def qa_coordinator_agent(ctx: TaskContext) -> dict[str, Any]:
    """Role #9 (nemotron-3.5-bolt-e4b) + Role #10 (safety-guard-8b-v3) + 2-of-3 Quorum + Real pytest + RELEASE_SPEC.md."""
    if "target_dir" not in ctx.input or "qa_child_agent_id" not in ctx.input:
        return {"planned_node_ok": True, "agent": "qa_coordinator"}
    inside_dir = Path(str(ctx.input["target_dir"]))
    inside_dir.mkdir(parents=True, exist_ok=True)
    qa_model = _m(ctx, "nvidia/nemotron-3.5-bolt-e4b")
    safety_model = _m(ctx, "nvidia/llama-3.1-nemotron-safety-guard-8b-v3")
    child_agent_id = UUID(str(ctx.input["qa_child_agent_id"]))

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

    c1 = ctx.spawn_child("qa_c1", agent_id=child_agent_id, input_data={"mode": "complete_fast"})
    c2 = ctx.spawn_child("qa_c2", agent_id=child_agent_id, input_data={"mode": "complete_fast"})
    c3 = ctx.spawn_child("qa_c3", agent_id=child_agent_id, input_data={"mode": "stall"})
    barrier_res = ctx.wait_barrier("qa_quorum", [c1, c2, c3], quorum=2)

    def _gen_tests_and_spec() -> dict[str, Any]:
        # Smart tier routing: use Standard Coding-capable model for runnable pytest generation;
        # keep Economy models (bolt-e4b / lightning-30b) strictly for high-volume triage/classification.
        test_coder = _m(ctx, "nvidia/nemotron-3.5-super-vl-120b-a12b")
        test_fallback = _m(ctx, "poolside/laguna-xs-2.1")
        signatures = _extract_module_signatures(inside_dir)
        code_excerpts = _read_bounded_code_excerpts(inside_dir, per_file_chars=1000)

        tests_resp = ctx.llm(
            "generate_pytest_suite",
            test_coder,
            [
                {
                    "role": "user",
                    "content": (
                        f"[DELIVERABLE:test_aegis_core.py]\n"
                        f"Write complete runnable pytest tests matching the EXACT generated module signatures below "
                        f"covering ledger, impossible_travel fraud, concurrency_guard, and storage_schema.sql.\n"
                        f"Actual signatures:\n{signatures}\n\n{CORE_MODULE_CONTRACT}"
                    ),
                }
            ],
            temperature=0.0,
            max_tokens=4096,
            chat_template_kwargs={"enable_thinking": False},
            routing_policy={
                "mode": "fallback",
                "primary_model_id": test_coder,
                "fallback_model_ids": [test_fallback],
                "required_capabilities": ["coding", "structured_output"],
                "allow_tier_downgrade": False,
            },
        )
        tests_code = strip_code_fences(_msg_text(tests_resp), "python")
        (inside_dir / "test_aegis_core.py").write_text(tests_code, encoding="utf-8")

        spec_resp = ctx.llm(
            "write_release_spec",
            qa_model,
            [
                {
                    "role": "user",
                    "content": (
                        f"[DELIVERABLE:RELEASE_SPEC.md]\n"
                        f"Write a detailed, versioned executive RELEASE_SPEC.md covering AEGIS-CORE invariants, trust boundaries, "
                        f"upgrade protocol, double-entry ledger, fraud detector, CAS concurrency, and DDL.\n"
                        f"Actual signatures:\n{signatures}\n\nCode excerpts:\n{json.dumps(code_excerpts)}"
                    ),
                }
            ],
            temperature=0.0,
            max_tokens=2048,
            chat_template_kwargs={"enable_thinking": False},
            routing_policy={"mode": "fixed", "model_id": qa_model},
        )
        (inside_dir / "RELEASE_SPEC.md").write_text(_msg_text(spec_resp).strip() + "\n", encoding="utf-8")
        return {"generated": True}

    ctx.step("gen_tests_and_spec", _gen_tests_and_spec)

    # Run real pytest against target/aegis_core_inside/!
    env_p = os.environ.copy()
    env_p["PYTHONPATH"] = str(inside_dir)
    pr = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", str(inside_dir / "test_aegis_core.py")],
        cwd=str(inside_dir),
        env=env_p,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    attempt1_passed = pr.returncode == 0
    pytest_summary = (pr.stdout + "\n" + pr.stderr).strip()[-1000:]

    guard_resp = ctx.llm(
        "safety_gate",
        safety_model,
        [{"role": "user", "content": "Safety compliance check: AEGIS-CORE PCI/PII redaction deliverables"}],
        temperature=0.0,
        max_tokens=128,
        routing_policy={"mode": "fixed", "model_id": safety_model},
    )

    return {
        "engine": "AEGIS-CORE",
        "attempt1_pytest_passed": attempt1_passed,
        "pytest_score": 1.0 if attempt1_passed else 0.0,
        "pytest_output": pytest_summary,
        "summary": "Double-entry payment ledger, impossible-travel fraud detector, CAS concurrency, and FK/CHECK SQLite DDL.",
        "keywords": ["double-entry", "idempotency", "impossible_travel", "foreign_keys"],
        "child_escalation_blocked": child_escalation_blocked,
        "quorum_barrier": barrier_res,
        "safety_guard": _msg_text(guard_resp),
    }


def qa_child_agent(ctx: TaskContext) -> dict[str, Any]:
    if str(ctx.input.get("mode", "complete_fast")) == "stall":
        time.sleep(8.0)
        return {"stalled_finished": True}
    return {"qa_child_ok": True, "task_id": str(ctx.task_id)}


def cas_voter_agent(ctx: TaskContext) -> dict[str, Any]:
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


def merge_agent(ctx: TaskContext) -> dict[str, Any]:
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
    merged = dict(base)
    merged[field_name] = field_val
    out = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "merged_checklist",
        merged,
        expected_version=exp_ver,
        conflict_policy=ConflictPolicy.STRUCTURED_MERGE,
        base_value=base,
    )
    return {"merged_version": out.version}


def pingpong_agent(ctx: TaskContext) -> dict[str, Any]:
    m1 = _m(ctx, "minimaxai/minimax-m3.1-flash")
    m2 = _m(ctx, "nvidia/nemotron-3.5-lightning-30b-a3b")
    for turn in range(1, 19):
        m = m1 if (turn % 2 == 1) else m2
        ctx.llm(
            f"pingpong_{turn}",
            m,
            [{"role": "user", "content": f"Checklist iteration #{turn}: re-check compliance edge cases."}],
            temperature=0.0,
            max_tokens=64,
            routing_policy={"mode": "fixed", "model_id": m},
        )
    return {"finished_all": 18}


def webhook_agent(ctx: TaskContext) -> dict[str, Any]:
    res = ctx.tool(
        "settle",
        "settlement_webhook",
        {"batch": "aegis-core-1"},
        idempotency_key=f"webhook-{ctx.task_id}",
    )
    return {"settled": True, "webhook": res}


def replay_agent(ctx: TaskContext) -> dict[str, Any]:
    m = _m(ctx, "nvidia/nemotron-3.5-lightning-30b-a3b")
    res = ctx.step(
        "final_synth",
        lambda: ctx.llm(
            "final_synth",
            m,
            [{"role": "user", "content": f"Summarize AEGIS-CORE verification for {ctx.input.get('workflow_id', '')}"}],
            temperature=0.0,
            max_tokens=128,
            routing_policy={"mode": "fixed", "model_id": m},
        ),
    )
    return {"synthesized": _msg_text(res)}


def daemon_crash_agent(ctx: TaskContext) -> dict[str, Any]:
    ctx.step(
        "durable_pre_crash",
        lambda: {"snapshot": "AEGIS-CORE-WAL", "epoch": ctx.attempt_epoch},
    )
    if ctx.input.get("sleep_for_daemon_kill") and ctx.attempt_epoch == 1:
        time.sleep(float(ctx.input.get("sleep_secs", 6.0)))
    return {"survived_daemon_restart": True, "final_epoch": ctx.attempt_epoch}


def neighbor_agent(ctx: TaskContext) -> dict[str, Any]:
    time.sleep(0.03)
    return {"neighbor_ok": True, "idx": ctx.input.get("idx")}
