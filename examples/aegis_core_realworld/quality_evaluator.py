"""Objective Head-to-Head Quality Evaluator (Frozen 15 Tests + Ruff + Double-Blind Swapped Judge)."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import httpx

from contract_spec import REQUIRED_DELIVERABLES

HERE = Path(__file__).resolve().parent
HIDDEN_TESTS_PATH = HERE / "hidden_acceptance_tests.py"

DIMENSIONS: tuple[str, ...] = (
    "functional_correctness",
    "concurrency_idempotency",
    "security_pci_pii",
    "code_cleanliness",
    "release_spec",
)


@dataclass
class DirectoryEvalResult:
    target_dir: str
    deliverables_present: int
    deliverables_total: int
    missing_deliverables: list[str]
    syntax_valid_pct: float
    ruff_errors: int
    self_tests_passed: int
    self_tests_total: int
    hidden_passed: int
    hidden_total: int
    hidden_details: str
    ddl_valid: bool


@dataclass
class PairwiseJudgeResult:
    judge_model_id: str
    pass1_outside_score: int
    pass1_inside_score: int
    pass1_winner: str  # "OUTSIDE" | "INSIDE" | "TIE"
    pass2_outside_score: int
    pass2_inside_score: int
    pass2_winner: str  # "OUTSIDE" | "INSIDE" | "TIE"
    avg_outside_score: float
    avg_inside_score: float
    outside_dim_avg: dict[str, float]
    inside_dim_avg: dict[str, float]
    position_consistent: bool
    rationales: list[str] = field(default_factory=list)
    judge_same_as_outside_generator: bool = False


def _parse_pytest_counts(stdout: str, stderr: str) -> tuple[int, int]:
    combined = f"{stdout}\n{stderr}"
    passed = 0
    failed = 0
    errors = 0
    for m in re.finditer(r"(\d+)\s+(passed|failed|error|errors)", combined):
        num = int(m.group(1))
        kind = m.group(2)
        if kind == "passed":
            passed = max(passed, num)
        elif kind == "failed":
            failed = max(failed, num)
        else:
            errors = max(errors, num)
    total = passed + failed + errors
    return passed, total


def evaluate_directory(target_dir: Path, *, python_exe: str = sys.executable) -> DirectoryEvalResult:
    missing: list[str] = []
    present = 0
    for fname in REQUIRED_DELIVERABLES:
        fpath = target_dir / fname
        if fpath.is_file() and fpath.stat().st_size > 0:
            present += 1
        else:
            missing.append(fname)

    # Syntax & import check on generated Python modules
    py_files = [
        target_dir / f
        for f in ("ledger_engine.py", "fraud_detector.py", "concurrency_guard.py", "test_aegis_core.py")
        if (target_dir / f).is_file()
    ]
    syntax_ok = 0
    for pf in py_files:
        chk = subprocess.run(
            [python_exe, "-m", "py_compile", str(pf)],
            capture_output=True,
            text=True,
            check=False,
        )
        if chk.returncode == 0:
            syntax_ok += 1
    syntax_pct = (syntax_ok / 4.0) * 100.0

    # Lint error count via ruff check
    ruff_errors = 0
    if py_files:
        rc = subprocess.run(
            ["ruff", "check", "--output-format", "json", *[str(p) for p in py_files]],
            capture_output=True,
            text=True,
            check=False,
        )
        try:
            items = json.loads(rc.stdout or "[]")
            ruff_errors = len(items) if isinstance(items, list) else (0 if rc.returncode == 0 else 1)
        except Exception:
            ruff_errors = 0 if rc.returncode == 0 else 1

    # Self-authored pytest run
    self_passed, self_total = 0, 0
    self_test_file = target_dir / "test_aegis_core.py"
    if self_test_file.is_file():
        env_self = os.environ.copy()
        env_self["PYTHONPATH"] = str(target_dir)
        sr = subprocess.run(
            [python_exe, "-m", "pytest", "-q", str(self_test_file)],
            cwd=str(target_dir),
            env=env_self,
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        self_passed, self_total = _parse_pytest_counts(sr.stdout, sr.stderr)

    # Frozen 15-test hidden acceptance suite
    env_hid = os.environ.copy()
    env_hid["AEGIS_TARGET_DIR"] = str(target_dir.resolve())
    hr = subprocess.run(
        [python_exe, "-m", "pytest", "-q", "--tb=short", str(HIDDEN_TESTS_PATH)],
        env=env_hid,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    hid_passed, hid_total = _parse_pytest_counts(hr.stdout, hr.stderr)
    hid_total = max(hid_total, 15) if hid_total > 0 else 15

    # Explicit SQLite DDL validity check
    ddl_valid = False
    schema_path = target_dir / "storage_schema.sql"
    if schema_path.is_file():
        import sqlite3

        try:
            conn = sqlite3.connect(":memory:")
            conn.execute("PRAGMA foreign_keys = ON;")
            conn.executescript(schema_path.read_text(encoding="utf-8"))
            conn.close()
            ddl_valid = True
        except Exception:
            ddl_valid = False

    details = (hr.stdout or hr.stderr).strip().splitlines()[-1] if (hr.stdout or hr.stderr).strip() else ""
    return DirectoryEvalResult(
        target_dir=str(target_dir),
        deliverables_present=present,
        deliverables_total=len(REQUIRED_DELIVERABLES),
        missing_deliverables=missing,
        syntax_valid_pct=round(syntax_pct, 1),
        ruff_errors=ruff_errors,
        self_tests_passed=self_passed,
        self_tests_total=self_total,
        hidden_passed=hid_passed,
        hidden_total=hid_total,
        hidden_details=details,
        ddl_valid=ddl_valid,
    )


def _anonymize_text(raw: str) -> str:
    """Strips identifying track, directory, and runtime labels for double-blind judging."""
    cleaned = raw
    for pat, repl in [
        (r"(?i)aegis_core_outside", "candidate_dir"),
        (r"(?i)aegis_core_inside", "candidate_dir"),
        (r"(?i)\btrack\s*[ab]\b", "Candidate"),
        (r"(?i)\borbit\b", "Kernel"),
    ]:
        cleaned = re.sub(pat, repl, cleaned)
    return cleaned


def _load_anonymized_bundle(target_dir: Path) -> dict[str, str]:
    bundle: dict[str, str] = {}
    for fname in REQUIRED_DELIVERABLES:
        fpath = target_dir / fname
        if fpath.is_file():
            text = fpath.read_text(encoding="utf-8", errors="replace")
            bundle[fname] = _anonymize_text(text)[:16000]
        else:
            bundle[fname] = "<MISSING>"
    return bundle


def _extract_balanced_json(raw: str) -> dict[str, Any]:
    s = re.sub(r"(?is)<think>.*?</think>", "", raw).strip()
    start = s.find("{")
    if start < 0:
        raise ValueError(f"No JSON object found in judge reply: {raw[:200]}")
    depth = 0
    in_str = False
    esc = False
    end = -1
    for i in range(start, len(s)):
        ch = s[i]
        if in_str:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str = True
        elif ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                end = i + 1
                break
    if end < 0:
        raise ValueError("Unbalanced JSON object from judge")
    return json.loads(s[start:end])


def run_double_blind_judge(
    *,
    outside_dir: Path,
    inside_dir: Path,
    llm_base_url: str,
    api_key: str | None,
    judge_model_id: str,
    outside_eval: DirectoryEvalResult | None = None,
    inside_eval: DirectoryEvalResult | None = None,
    judge_same_as_outside_generator: bool = False,
    timeout_secs: float = 150.0,
) -> PairwiseJudgeResult:
    """Calls `judge_model_id` twice with swapped candidate positions to eliminate order bias."""
    outside_pkg = _load_anonymized_bundle(outside_dir)
    inside_pkg = _load_anonymized_bundle(inside_dir)

    def _facts(ev: DirectoryEvalResult | None) -> dict[str, Any] | None:
        if ev is None:
            return None
        return {
            "hidden_acceptance_passed": f"{ev.hidden_passed}/{ev.hidden_total}",
            "python_syntax_valid_pct": ev.syntax_valid_pct,
            "ddl_valid": ev.ddl_valid,
            "ruff_errors": ev.ruff_errors,
        }

    outside_facts = _facts(outside_eval)
    inside_facts = _facts(inside_eval)

    headers: dict[str, str] = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"

    sys_prompt = (
        "You are an impartial Double-Blind Pairwise Code Evaluator for multi-module financial software. "
        "Grade Candidate X and Candidate Y strictly on 5 dimensions (each integer 0..20): "
        "functional_correctness, concurrency_idempotency, security_pci_pii, code_cleanliness, release_spec. "
        "Weight objective execution facts (hidden_acceptance_passed, python_syntax_valid_pct, ddl_valid, ruff_errors) "
        "heavily on functional_correctness: verbose prose must NOT outscore working code when a candidate fails hidden acceptance tests. "
        "Return STRICT JSON ONLY: "
        '{"candidate_x_scores": {"functional_correctness": int, "concurrency_idempotency": int, '
        '"security_pci_pii": int, "code_cleanliness": int, "release_spec": int}, '
        '"candidate_y_scores": {"functional_correctness": int, "concurrency_idempotency": int, '
        '"security_pci_pii": int, "code_cleanliness": int, "release_spec": int}, '
        '"winner": "X"|"Y"|"TIE", "rationale": string}.'
    )

    def _invoke(
        cand_x: dict[str, str],
        cand_y: dict[str, str],
        facts_x: dict[str, Any] | None,
        facts_y: dict[str, Any] | None,
    ) -> dict[str, Any]:
        user_body: dict[str, Any] = {"candidate_x": cand_x, "candidate_y": cand_y}
        if facts_x is not None and facts_y is not None:
            user_body["candidate_x_objective_facts"] = facts_x
            user_body["candidate_y_objective_facts"] = facts_y
        payload = {
            "model": judge_model_id,
            "temperature": 0.01,
            "max_tokens": 4096,
            "stream": False,
            "chat_template_kwargs": {"enable_thinking": False},
            "messages": [
                {"role": "system", "content": sys_prompt},
                {
                    "role": "user",
                    "content": json.dumps(user_body, ensure_ascii=False),
                },
            ],
        }
        for attempt in range(3):
            r = httpx.post(
                f"{llm_base_url.rstrip('/')}/chat/completions",
                headers=headers,
                json=payload,
                timeout=timeout_secs,
            )
            if r.status_code in (429, 502, 503, 504) and attempt < 2:
                time.sleep(2.0 * (attempt + 1))
                continue
            r.raise_for_status()
            msg = r.json()["choices"][0]["message"]
            text = str(msg.get("content") or msg.get("reasoning_content") or "")
            return _extract_balanced_json(text)
        raise RuntimeError("Judge exhausted retries")

    # Pass 1: X = Outside, Y = Inside
    p1 = _invoke(outside_pkg, inside_pkg, outside_facts, inside_facts)
    # Pass 2: X = Inside, Y = Outside (swapped!)
    p2 = _invoke(inside_pkg, outside_pkg, inside_facts, outside_facts)

    def _sum_dims(d: dict[str, Any]) -> dict[str, int]:
        return {k: max(0, min(20, int(d.get(k, 0)))) for k in DIMENSIONS}

    p1_out = _sum_dims(p1.get("candidate_x_scores", {}))
    p1_in = _sum_dims(p1.get("candidate_y_scores", {}))
    p2_in = _sum_dims(p2.get("candidate_x_scores", {}))
    p2_out = _sum_dims(p2.get("candidate_y_scores", {}))

    p1_out_tot = sum(p1_out.values())
    p1_in_tot = sum(p1_in.values())
    p2_in_tot = sum(p2_in.values())
    p2_out_tot = sum(p2_out.values())

    p1_win = "INSIDE" if p1_in_tot > p1_out_tot else ("OUTSIDE" if p1_out_tot > p1_in_tot else "TIE")
    p2_win = "INSIDE" if p2_in_tot > p2_out_tot else ("OUTSIDE" if p2_out_tot > p2_in_tot else "TIE")

    out_dim_avg = {k: round((p1_out[k] + p2_out[k]) / 2.0, 1) for k in DIMENSIONS}
    in_dim_avg = {k: round((p1_in[k] + p2_in[k]) / 2.0, 1) for k in DIMENSIONS}

    return PairwiseJudgeResult(
        judge_model_id=judge_model_id,
        pass1_outside_score=p1_out_tot,
        pass1_inside_score=p1_in_tot,
        pass1_winner=p1_win,
        pass2_outside_score=p2_out_tot,
        pass2_inside_score=p2_in_tot,
        pass2_winner=p2_win,
        avg_outside_score=round((p1_out_tot + p2_out_tot) / 2.0, 1),
        avg_inside_score=round((p1_in_tot + p2_in_tot) / 2.0, 1),
        outside_dim_avg=out_dim_avg,
        inside_dim_avg=in_dim_avg,
        position_consistent=(p1_win == p2_win),
        rationales=[str(p1.get("rationale", "")), str(p2.get("rationale", ""))],
        judge_same_as_outside_generator=judge_same_as_outside_generator,
    )


def decide_overall_verdict(
    outside_eval: DirectoryEvalResult,
    inside_eval: DirectoryEvalResult,
    judge: PairwiseJudgeResult,
) -> str:
    """Honest deterministic verdict strictly comparing objective hidden tests first, then blind judge."""
    if inside_eval.hidden_passed > outside_eval.hidden_passed:
        return "INSIDE_BETTER"
    if outside_eval.hidden_passed > inside_eval.hidden_passed:
        return "OUTSIDE_BETTER"
    if inside_eval.ruff_errors == 0 and outside_eval.ruff_errors > 0 and judge.avg_inside_score >= judge.avg_outside_score:
        return "INSIDE_BETTER"
    diff = judge.avg_inside_score - judge.avg_outside_score
    if judge.position_consistent and diff > 3.0:
        return "INSIDE_BETTER"
    if judge.position_consistent and diff < -3.0:
        return "OUTSIDE_BETTER"
    return "SAME_QUALITY_TIE"
