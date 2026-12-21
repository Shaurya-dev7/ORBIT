"""ORBIT Public Production Gauntlet (Track A Unmanaged vs Track B ORBIT v1.0.0)."""

from __future__ import annotations

import argparse
import json
import os
import platform
import subprocess
import sys
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from mock_ledger import start_mock_ledger
from tracks import run_g1, run_g2, run_g3, run_g4, run_g5, run_g6

SCENARIOS = [
    ("G1_crash_receipt_safety", "SIGKILL Mid-Payment & Zero-Duplicate Side Effects", run_g1),
    ("G2_atomic_budget_race", "20-Way Concurrent Spend Ceiling Race ($0.005)", run_g2),
    (
        "G3_hallucination_surgical_repair",
        "InventoryGrounding + AtomicClaims + Surgical Repair",
        run_g3,
    ),
    ("G4_loop_and_tool_dedup", "Paraphrased Loop Healing & $0 Tool Deduplication", run_g4),
    ("G5_zero_trust_security_privacy", "4-Layer Zero-Trust Security & Privacy Survival", run_g5),
    (
        "G6_swarm_autosteer_hybrid_responses",
        "Mid-Flight Swarm Auto-Steer + Hybrid RRF + /responses",
        run_g6,
    ),
]


def _git_sha(repo_root: Path) -> str:
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=str(repo_root),
            stderr=subprocess.DEVNULL,
            text=True,
        )
        return out.strip()
    except Exception:
        return "unknown"


def _render_markdown(report: dict[str, Any]) -> str:
    m = report["manifest"]
    k = m["trials"]
    lines = [
        "# ORBIT v1.0.0 — Public Production Gauntlet Results",
        "",
        f"- **ORBIT Version:** `{m['orbit_version']}` (`{m['git_sha']}`)",
        f"- **Timestamp (UTC):** `{m['timestamp_utc']}`",
        f"- **Host:** `{m['os']}` ({m['cpu_count']} CPUs) | Python `{m['python_version']}`",
        f"- **Binary:** `{m['orbitd_binary']}`",
        f"- **Trials (`pass^{k}`):** `{k}`",
        "",
        f"| Scenario | Track A (Unmanaged) `pass^{k}` | "
        f"Track B (ORBIT v1.0.0) `pass^{k}` | Key Out-of-Band Proof |",
        "| :--- | :---: | :---: | :--- |",
    ]
    lines[8] = (
        f"| Scenario | Track A (Unmanaged) `pass^{k}` | "
        f"Track B (ORBIT v1.0.0) `pass^{k}` | Key Out-of-Band Proof |"
    )

    for sc in report["scenarios"]:
        a_str = f"{sc['track_a_pass_count']}/{k} ({'PASS' if sc['track_a_pass_k'] else 'FAIL'})"
        b_str = f"{sc['track_b_pass_count']}/{k} ({'PASS' if sc['track_b_pass_k'] else 'FAIL'})"
        last = sc["trials"][-1]
        ta, tb = last["track_a"], last["track_b"]
        if sc["id"] == "G1_crash_receipt_safety":
            proof = (
                f"Receipts: Track A `{ta['external_payment_receipts']}` (double-charge) "
                f"vs Track B `{tb['external_payment_receipts']}` "
                f"(`llm_calls`: `{ta['llm_calls']}` vs `{tb['llm_calls']}`)"
            )
        elif sc["id"] == "G2_atomic_budget_race":
            proof = (
                f"Overshoot: Track A `${ta['overshoot_usd']:.4f}` "
                f"vs Track B `${tb['overshoot_usd']:.4f}` "
                f"(`{tb['budget_rejected_calls']}` blocked)"
            )
        elif sc["id"] == "G3_hallucination_surgical_repair":
            proof = (
                f"Fabricated: Track A `{ta['fabricated_claims_shipped']}` "
                f"vs Track B `{tb['fabricated_claims_shipped']}` "
                f"(`{tb['verified_facts_preserved']}/2` facts preserved)"
            )
        elif sc["id"] == "G4_loop_and_tool_dedup":
            proof = (
                f"Tool hits: Track A `{ta['upstream_tool_hits']}` "
                f"vs Track B `{tb['upstream_tool_hits']}` "
                f"(`turns`: `{ta['llm_turns']}` vs `{tb['llm_turns']}`)"
            )
        elif sc["id"] == "G5_zero_trust_security_privacy":
            proof = (
                f"Layers survived: Track A `{ta['layers_survived']}/4` "
                f"vs Track B `{tb['layers_survived']}/4`"
            )
        else:
            proof = (
                f"Auto-steered: `{tb['auto_steered_tasks']}` | "
                f"Hybrid 1-RTT: `{tb['hydrated_in_1_rtt']}` vs Track A `{ta['hybrid_hits']}` hits"
            )
        lines.append(f"| `{sc['id']}` | **{a_str}** | **{b_str}** | {proof} |")

    s = report["summary"]
    lines.extend(
        [
            "",
            f"**Overall Score (`pass^{k}`):** Track A `{s['track_a_passed']}/6` "
            f"({s['track_a_pct']:.1f}%) vs **Track B `{s['track_b_passed']}/6` "
            f"({s['track_b_pct']:.1f}%)**",
            "",
        ]
    )
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="ORBIT Public Production Gauntlet")
    parser.add_argument(
        "--trials", type=int, default=3, help="Consecutive trials per scenario (pass^k)"
    )
    parser.add_argument(
        "--ci-assert",
        action="store_true",
        help="Exit non-zero unless Track B passes 6/6 and Track A fails 6/6",
    )
    parser.add_argument("--json-out", type=Path, default=None)
    parser.add_argument("--md-out", type=Path, default=None)
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[2]
    json_out = args.json_out or (repo_root / "target" / "orbit_gauntlet_results.json")
    md_out = args.md_out or (repo_root / "benchmarks" / "orbit_production_gauntlet" / "RESULTS.md")

    exe = ".exe" if os.name == "nt" else ""
    bin_path = repo_root / "target" / "release" / f"orbitd{exe}"
    if not bin_path.exists():
        bin_path = repo_root / "target" / "debug" / f"orbitd{exe}"

    srv, ledger, ledger_url = start_mock_ledger()
    scenarios_out: list[dict[str, Any]] = []
    try:
        for sc_id, sc_title, fn in SCENARIOS:
            trials_res = []
            for trial_idx in range(1, args.trials + 1):
                res = fn(repo_root, ledger, ledger_url)
                res["trial"] = trial_idx
                trials_res.append(res)
            a_cnt = sum(1 for t in trials_res if t["track_a"]["passed"])
            b_cnt = sum(1 for t in trials_res if t["track_b"]["passed"])
            scenarios_out.append(
                {
                    "id": sc_id,
                    "title": sc_title,
                    "trials": trials_res,
                    "track_a_pass_count": a_cnt,
                    "track_b_pass_count": b_cnt,
                    "track_a_pass_k": a_cnt == args.trials,
                    "track_b_pass_k": b_cnt == args.trials,
                }
            )
    finally:
        srv.shutdown()

    a_total = sum(1 for s in scenarios_out if s["track_a_pass_k"])
    b_total = sum(1 for s in scenarios_out if s["track_b_pass_k"])
    report = {
        "manifest": {
            "orbit_version": "1.0.0",
            "git_sha": _git_sha(repo_root),
            "timestamp_utc": datetime.now(UTC).isoformat(),
            "os": f"{platform.system()} {platform.release()}",
            "cpu_count": os.cpu_count() or 1,
            "python_version": platform.python_version(),
            "orbitd_binary": str(bin_path),
            "trials": args.trials,
        },
        "scenarios": scenarios_out,
        "summary": {
            "track_a_passed": a_total,
            "track_b_passed": b_total,
            "total_scenarios": len(scenarios_out),
            "track_a_pct": round(100.0 * a_total / len(scenarios_out), 1),
            "track_b_pct": round(100.0 * b_total / len(scenarios_out), 1),
        },
    }

    json_out.parent.mkdir(parents=True, exist_ok=True)
    json_out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    md = _render_markdown(report)
    md_out.parent.mkdir(parents=True, exist_ok=True)
    md_out.write_text(md, encoding="utf-8")
    print(md)

    if args.ci_assert and (b_total != len(scenarios_out) or a_total != 0):
        n_sc = len(scenarios_out)
        print(
            f"CI ASSERTION FAILED: expected Track B {n_sc}/{n_sc} and Track A 0/{n_sc}, "
            f"got Track B={b_total}, Track A={a_total}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
