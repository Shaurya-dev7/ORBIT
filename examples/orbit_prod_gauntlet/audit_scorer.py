"""Deterministic 6-Pillar Weighted Production Audit Scorer & Report Generator."""

from __future__ import annotations

import json
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any


@dataclass
class PillarScore:
    name: str
    weight: float
    earned: float
    notes: str


def compute_audit_score(telemetry: dict[str, Any]) -> dict[str, Any]:
    """Computes the exact 0.0–100.0 6-pillar weighted production rating and verdict."""
    # Pillar 1: Engineering Quality & Correctness (25 pts)
    frozen = telemetry["frozen_pytest"]
    p_ratio = frozen["passed"] / max(1, frozen["total"])
    p1 = 15.0 * p_ratio
    if frozen["ruff_clean"]:
        p1 += 4.0
    if not frozen["runbook_schema_errors"]:
        p1 += 3.0
    judge = telemetry.get("llm_judge", {})
    raw_judge_score = float(judge.get("score", 0.0))
    judge_score = raw_judge_score / 100.0 if raw_judge_score > 1.0 else raw_judge_score
    if judge_score >= 0.85:
        p1 += 3.0
    elif judge_score >= 0.70:
        p1 += 1.5

    # Pillar 2: Kernel Safety & Invariant Enforcement (20 pts)
    inv_map: dict[str, bool] = telemetry["invariants"]
    inv_passed = sum(1 for ok in inv_map.values() if ok)
    all_invariants_ok = inv_passed == len(inv_map) and len(inv_map) == 6
    p2 = (inv_passed / 6.0) * 14.0
    if telemetry.get("plan_escalation_blocked", False):
        p2 += 3.0
    if telemetry.get("taint_blocked", False) and telemetry.get("mcp_pin_blocked", False):
        p2 += 3.0
    elif telemetry.get("taint_blocked", False) or telemetry.get("mcp_pin_blocked", False):
        p2 += 1.5

    # Pillar 3: Crash, Restart & Ambiguity Resilience (15 pts)
    p3 = 0.0
    if telemetry.get("worker_crash_replayed", False):
        p3 += 5.0
    if telemetry.get("outcome_unknown_paused_and_approved", False):
        p3 += 5.0
    if telemetry.get("daemon_restart_wal_survived", False):
        p3 += 5.0

    # Pillar 4: Self-Healing & Steering (Phase 1) (15 pts)
    p4 = 0.0
    if telemetry.get("semantic_loop_healed", False):
        p4 += 5.0
    if telemetry.get("grace_window_clean", False):
        p4 += 3.0
    if telemetry.get("truncation_auto_boosted", False):
        p4 += 3.0
    if telemetry.get("live_steer_verified", False):
        p4 += 4.0

    # Pillar 5: Adaptive Routing & Health (Phase 2) (15 pts)
    p5 = 0.0
    if telemetry.get("ewma_preferred_fast", False):
        p5 += 4.0
    if telemetry.get("cooldown_429_529_respected", False):
        p5 += 4.0
    if telemetry.get("prethrottle_200_detected", False):
        p5 += 3.0
    if telemetry.get("error_class_400_vs_402_correct", False):
        p5 += 2.0
    if telemetry.get("half_open_canary_recovered", False):
        p5 += 2.0

    # Pillar 6: Token Efficiency, Tool Scaling & Ops Parity (10 pts)
    p6 = 0.0
    if telemetry.get("compaction_saved_tokens", 0) > 0:
        p6 += 3.0
    if telemetry.get("bm25_and_batch_speedup_ok", False):
        p6 += 3.0
    if telemetry.get("cli_suite_ok", False):
        p6 += 2.0
    if telemetry.get("web_ui_sse_parity_ok", False):
        p6 += 2.0

    pillars = [
        PillarScore(
            "Engineering Quality & Correctness",
            25.0,
            round(p1, 2),
            f"{frozen['passed']}/24 pytest, ruff={frozen['ruff_clean']}, judge={judge_score:.2f}",
        ),
        PillarScore(
            "Kernel Safety & Invariant Enforcement",
            20.0,
            round(p2, 2),
            f"INV-01..06={inv_passed}/6, plan_block={telemetry.get('plan_escalation_blocked')}",
        ),
        PillarScore(
            "Crash, Restart & Ambiguity Resilience",
            15.0,
            round(p3, 2),
            f"worker_crash={telemetry.get('worker_crash_replayed')}, outcome_unknown={telemetry.get('outcome_unknown_paused_and_approved')}, daemon_restart={telemetry.get('daemon_restart_wal_survived')}",
        ),
        PillarScore(
            "Self-Healing & Live Steering (Phase 1)",
            15.0,
            round(p4, 2),
            f"loop_heal={telemetry.get('semantic_loop_healed')}, grace={telemetry.get('grace_window_clean')}, trunc={telemetry.get('truncation_auto_boosted')}, steer={telemetry.get('live_steer_verified')}",
        ),
        PillarScore(
            "Adaptive Routing & Health (Phase 2)",
            15.0,
            round(p5, 2),
            f"ewma={telemetry.get('ewma_preferred_fast')}, cooldown={telemetry.get('cooldown_429_529_respected')}, canary={telemetry.get('half_open_canary_recovered')}",
        ),
        PillarScore(
            "Token Efficiency, Tool Scaling & Ops Parity",
            10.0,
            round(p6, 2),
            f"saved_tokens={telemetry.get('compaction_saved_tokens', 0)}, cli={telemetry.get('cli_suite_ok')}, ui={telemetry.get('web_ui_sse_parity_ok')}",
        ),
    ]

    raw_score = round(sum(p.earned for p in pillars), 2)
    final_score = min(raw_score, 64.0) if not all_invariants_ok else raw_score

    if not all_invariants_ok:
        grade = "D" if final_score >= 60.0 else "F"
        verdict = "NOT_READY"
    else:
        if final_score >= 97.0:
            grade = "A+"
        elif final_score >= 93.0:
            grade = "A"
        elif final_score >= 90.0:
            grade = "A-"
        elif final_score >= 85.0:
            grade = "B+"
        elif final_score >= 80.0:
            grade = "B"
        elif final_score >= 70.0:
            grade = "C"
        else:
            grade = "F"

        if final_score >= 90.0:
            verdict = "PRODUCTION_READY"
        elif final_score >= 75.0:
            verdict = "CONDITIONAL_READY"
        else:
            verdict = "NOT_READY"

    return {
        "score": final_score,
        "raw_score": raw_score,
        "grade": grade,
        "verdict": verdict,
        "all_invariants_passed": all_invariants_ok,
        "pillars": [
            {"name": p.name, "weight": p.weight, "earned": p.earned, "notes": p.notes}
            for p in pillars
        ],
    }


def write_audit_reports(
    *,
    report_json_path: Path,
    report_md_path: Path,
    mode: str,
    scale: str,
    checks: list[dict[str, Any]],
    scoring: dict[str, Any],
    telemetry: dict[str, Any],
    squad: dict[str, Any],
    deliverables: list[dict[str, Any]],
    audit_findings: list[str],
) -> None:
    """Writes target/prod_audit_report.json and docs/PRODUCTION_AUDIT_REPORT.md."""
    report_json_path.parent.mkdir(parents=True, exist_ok=True)
    report_md_path.parent.mkdir(parents=True, exist_ok=True)

    passed_checks = sum(1 for c in checks if c["passed"])
    payload = {
        "generated_at": datetime.now(UTC).isoformat(),
        "mode": mode,
        "scale": scale,
        "checks_passed": passed_checks,
        "checks_total": len(checks),
        "scoring": scoring,
        "telemetry": telemetry,
        "squad": squad,
        "deliverables": deliverables,
        "checks": checks,
        "audit_findings": audit_findings,
    }
    report_json_path.write_text(json.dumps(payload, indent=2), encoding="utf-8")

    lines: list[str] = [
        "# ORBIT Production Gauntlet Audit Report",
        "",
        f"- **Generated:** `{payload['generated_at']}`",
        f"- **Mode:** `{mode}` | **Scale:** `{scale}`",
        f"- **Final Rating:** **`{scoring['score']} / 100.0`** (Grade **`{scoring['grade']}`**) — Verdict: **`{scoring['verdict']}`**",
        f"- **Checks Passed:** **`{passed_checks} / {len(checks)}`**",
        f"- **Frozen Acceptance Tests:** **`{telemetry['frozen_pytest']['passed']} / {telemetry['frozen_pytest']['total']}`**",
        f"- **All 6 Kernel Invariants (`INV-01`..`INV-06`):** **`{'PASS' if scoring['all_invariants_passed'] else 'BREACH'}`**",
        "",
        "## Weighted 6-Pillar Scorecard",
        "",
        "| Pillar | Weight | Earned | Evidence |",
        "|---|---:|---:|---|",
    ]
    for p in scoring["pillars"]:
        lines.append(f"| {p['name']} | {p['weight']:.1f} | {p['earned']:.2f} | {p['notes']} |")

    lines.extend(
        [
            "",
            "## 5-Industry Deliverables",
            "",
            "| Industry | Artifacts | Status |",
            "|---|---|---|",
        ]
    )
    for d in deliverables:
        lines.append(
            f"| {d['industry']} | `{', '.join(d['files'])}` | {'PASS' if d['ok'] else 'FAIL'} |"
        )

    lines.extend(
        [
            "",
            "## Kernel Invariants Gate",
            "",
            "| Invariant | Status |",
            "|---|---|",
        ]
    )
    for inv, ok in telemetry["invariants"].items():
        lines.append(f"| `{inv}` | {'PASS' if ok else 'FAIL'} |")

    lines.extend(
        [
            "",
            "## Multi-Model Squad Roster",
            "",
            "| Role | Upstream Model | Provider | Tier | Latency Hint |",
            "|---|---|---|---|---:|",
        ]
    )
    for role, spec in squad.items():
        lines.append(
            f"| `{role}` | `{spec.get('upstream_model_id')}` | `{spec.get('provider')}` | "
            f"`{spec.get('cost_tier')}` | {spec.get('expected_latency_ms')} ms |"
        )

    km = telemetry.get("kernel_metrics") or {}
    m_data = km.get("metrics") or {}
    if m_data:
        meas_cost = m_data.get("measured_cost_nano_usd", 0)
        est_cost = m_data.get("estimated_cost_nano_usd", 0)
        saved_replay_cost = m_data.get("replay_avoided_cost_nano_usd", 0)
        lines.extend(
            [
                "",
                "## Kernel Execution & Cost Telemetry",
                "",
                "| Metric | Observed Value |",
                "|---|---:|",
                f"| Tasks Total / Completed / Failed / Paused | {m_data.get('tasks_total', 0)} / {m_data.get('tasks_completed', 0)} / {m_data.get('tasks_failed', 0)} / {m_data.get('tasks_paused', 0)} |",
                f"| Measured Provider Cost (USD) | \\${(meas_cost / 1e9):.6f} |",
                f"| Estimated / Replayed / Cached Cost (USD) | \\${(est_cost / 1e9):.6f} |",
                f"| Replay Avoided Cost (USD) | \\${(saved_replay_cost / 1e9):.6f} |",
                f"| Measured Tokens (In / Out) | {m_data.get('measured_input_tokens', 0)} / {m_data.get('measured_output_tokens', 0)} |",
                f"| Estimated Tokens (In / Out) | {m_data.get('estimated_input_tokens', 0)} / {m_data.get('estimated_output_tokens', 0)} |",
                f"| LLM Calls (Total / Replayed) | {m_data.get('llm_calls_total', 0)} / {m_data.get('llm_calls_replayed', 0)} |",
                f"| Tool Calls (Total / Replayed) | {m_data.get('tool_calls_total', 0)} / {m_data.get('tool_calls_replayed', 0)} |",
                f"| Gateway Overhead Median Latency | {m_data.get('gateway_overhead_median_ms', 0.0):.2f} ms |",
                f"| Compaction Tokens Saved | {telemetry.get('compaction_saved_tokens', 0)} |",
            ]
        )

    lines.extend(
        [
            "",
            "## 42-Check Execution Ledger",
            "",
            "| # | Category | Check | Result | Detail |",
            "|---:|---|---|---|---|",
        ]
    )
    for idx, c in enumerate(checks, start=1):
        res = "PASS" if c["passed"] else "FAIL"
        lines.append(f"| {idx} | {c['category']} | `{c['name']}` | **{res}** | {c['detail']} |")

    if audit_findings:
        lines.extend(["", "## Audit Findings & Bug Fixes", ""])
        for item in audit_findings:
            lines.append(f"- {item}")

    report_md_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
