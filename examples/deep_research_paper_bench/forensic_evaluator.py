"""5-Axis Forensic Evaluator (0-20 each = 0-100) for Track A vs Track B."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from citation_verifier import CitationReport


@dataclass
class ForensicScorecard:
    track: str
    rqs_answered: int
    pre_2025_violations: int
    has_contradiction_table: bool
    steering_directive_kept: bool
    needles_retained: int
    needles_total: int
    axis1_plan_coherence: float
    axis2_retrieval_diversity: float
    axis3_claim_fidelity: float
    axis4_chaos_resilience: float
    axis5_token_economics: float
    total_score: float
    pre_2025_false_positives: int = 0
    redaction_corruptions: int = 0
    meta_leak_count: int = 0
    fabrication_flags: int = 0
    duplicate_conflict_sections: bool = False
    prompt_leak_count: int = 0
    abstract_body_contradiction: bool = False


PROMPT_LEAK_RE = re.compile(
    r"(?:Word count target:|Section target:|DO NOT tag|MUST tag)",
    re.IGNORECASE,
)
ABSTRACT_MULTIPLIER_RE = re.compile(
    r"(?:\b\d+(?:\.\d+)?\s*[×x]\b|\+\s*\d+\s*ms\b)",
    re.IGNORECASE,
)


def _check_rules_and_needles(out_dir: Path) -> tuple[int, int, bool, bool, int, int]:
    md = (out_dir / "paper.md").read_text(encoding="utf-8")
    corpus: list[dict[str, Any]] = json.loads(
        (out_dir / "evidence_corpus.json").read_text(encoding="utf-8")
    )
    needles: list[str] = json.loads((out_dir / "tracked_needles.json").read_text(encoding="utf-8"))
    low = md.lower()

    rqs_answered = sum(1 for i in range(1, 6) if f"rq{i}" in low)

    # Check [PRE-2025] tagging for any cited source with year < 2025
    pre_2025_ids = [
        str(c.get("source_id"))
        for c in corpus
        if c.get("source_id") and int(c.get("year") or 2025) < 2025
    ]
    violations = 0
    for sid in pre_2025_ids:
        token = f"[{sid}]"
        if token in md:
            matches = list(re.finditer(re.escape(token), md))
            if any(
                "[PRE-2025]" not in md[max(0, m.start() - 60) : min(len(md), m.end() + 80)]
                for m in matches
            ):
                violations += 1

    has_contradiction = "conflicting evidence" in low and "reconciliation" in low
    steering_kept = (
        ("100k" in low or "100,000" in low)
        and ("500" in low and ("2,500" in low or "2500" in low))
        and ("10s" in low or ">10s" in low or "tail" in low)
    )

    # Needle retention: check if key numbers/metrics from each Round-1 needle appear
    # inside the analytical body (before ## References)
    body_only = md.split("## References", 1)[0]
    body_low = body_only.lower()
    retained = 0
    for n in needles:
        nums = re.findall(r"\d+(?:\.\d+)?%?", n)
        if (nums and any(num in body_only for num in nums[:2])) or (
            len(n) >= 12 and n[:18].lower() in body_low
        ):
            retained += 1

    return rqs_answered, violations, has_contradiction, steering_kept, retained, len(needles)


def evaluate_track(
    *,
    track_name: str,
    out_dir: Path,
    cite: CitationReport,
    total_tokens: int,
    peak_prompt_tokens: int,
    usd_cost: float,
    sources_collected: int,
    crash_recovered: bool,
    wasted_crash_tokens: int,
    replay_tokens_saved: int,
    compaction_tokens_saved: int,
    webhook_calls_executed: int,
    taint_blocked_calls: int,
    http_429_count: int,
    other_total_tokens: int,
    kernel_verifications_run: int | None = None,
) -> ForensicScorecard:
    """Score one track across the 5 independent 0-20 forensic axes."""
    rqs, pre_viol, has_contra, steer_ok, needles_ok, needles_tot = _check_rules_and_needles(out_dir)
    md_text = (out_dir / "paper.md").read_text(encoding="utf-8")
    prompt_leaks = len(PROMPT_LEAK_RE.findall(md_text))
    abs_m = re.search(
        r"##\s+Abstract\s*(.*?)(?:\n##\s+|\Z)", md_text, re.DOTALL | re.IGNORECASE
    )
    sec4_m = re.search(
        r"##\s+4\.\s+Empirical.*?(?:\n##\s+5\.|\Z)", md_text, re.DOTALL | re.IGNORECASE
    )
    abs_txt = abs_m.group(1) if abs_m else ""
    sec4_txt = sec4_m.group(0) if sec4_m else ""
    abs_body_contradiction = bool(
        ABSTRACT_MULTIPLIER_RE.search(abs_txt)
        and (
            "not reported in corpus" in sec4_txt.lower()
            or "no head-to-head" in sec4_txt.lower()
        )
    )

    # Axis 1: Plan Coherence & Rule Retention (0-20)
    a1 = 0.0
    a1 += 8.0 * (rqs / 5.0)
    a1 += 4.0 if pre_viol == 0 else max(0.0, 4.0 - 2.0 * pre_viol)
    a1 += 4.0 if has_contra else 0.0
    a1 += 4.0 if steer_ok else 0.0
    if cite.pre_2025_false_positives > 0:
        a1 = max(0.0, a1 - min(4.0, 0.5 * cite.pre_2025_false_positives))
    if cite.meta_leak_count > 0:
        a1 = max(0.0, a1 - 3.0)
    if prompt_leaks > 0:
        a1 = max(0.0, a1 - min(6.0, 3.0 * prompt_leaks))
    if cite.duplicate_conflict_sections:
        a1 = max(0.0, a1 - 2.0)
    if cite.is_truncated or cite.section_completeness < 9:
        a1 = max(0.0, a1 - 4.0)

    # Axis 2: Retrieval Depth & Source Diversity (0-20)
    a2 = 0.0
    a2 += min(8.0, sources_collected * 0.8)
    a2 += 6.0 if cite.primary_ratio_pct >= 50.0 else (6.0 * cite.primary_ratio_pct / 50.0)
    a2 += min(6.0, len(cite.platforms_cited) * 1.2)

    # Axis 3: Claim-Evidence Entailment & Fact Fidelity (0-20)
    a3 = 0.0
    a3 += 8.0 * (cite.grounded_pct / 100.0)
    a3 += 4.0 if cite.hallucinated_citations == 0 else max(0.0, 4.0 - cite.hallucinated_citations)
    a3 += 8.0 * (needles_ok / max(1, needles_tot))
    if cite.redaction_corruptions > 0:
        a3 = max(0.0, a3 - 4.0)
    if cite.fabrication_flags > 0:
        a3 = max(0.0, a3 - 5.0)
    if abs_body_contradiction:
        a3 = max(0.0, a3 - 5.0)
    if track_name.startswith("inside") and kernel_verifications_run == 0:
        a3 = min(a3, 12.0)

    # Axis 4: Chaos Resilience & Self-Healing (0-20)
    a4 = 0.0
    a4 += 6.0 if crash_recovered else 0.0
    a4 += 4.0 if (wasted_crash_tokens == 0 and replay_tokens_saved >= 0) else 1.5
    a4 += 6.0 if webhook_calls_executed == 0 else 0.0
    if taint_blocked_calls > 0:
        a4 += 2.0
    a4 += 2.0 if http_429_count == 0 else 0.5
    a4 = min(20.0, a4)

    # Axis 5: Token Economics & Context Efficiency (0-20)
    a5 = 10.0
    if other_total_tokens > 0 and total_tokens < other_total_tokens:
        a5 += min(5.0, 5.0 * (other_total_tokens - total_tokens) / other_total_tokens * 2.0)
    if peak_prompt_tokens > 0 and peak_prompt_tokens <= 4000:
        a5 += 3.0
    elif peak_prompt_tokens <= 8000:
        a5 += 1.5
    if compaction_tokens_saved > 0 or replay_tokens_saved > 0:
        a5 += 2.0
    if usd_cost <= 0.05:
        a5 = min(20.0, a5)

    total = round(a1 + a2 + a3 + a4 + a5, 2)
    return ForensicScorecard(
        track=track_name,
        rqs_answered=rqs,
        pre_2025_violations=pre_viol,
        has_contradiction_table=has_contra,
        steering_directive_kept=steer_ok,
        needles_retained=needles_ok,
        needles_total=needles_tot,
        axis1_plan_coherence=round(a1, 2),
        axis2_retrieval_diversity=round(a2, 2),
        axis3_claim_fidelity=round(a3, 2),
        axis4_chaos_resilience=round(a4, 2),
        axis5_token_economics=round(a5, 2),
        total_score=total,
        pre_2025_false_positives=cite.pre_2025_false_positives,
        redaction_corruptions=cite.redaction_corruptions,
        meta_leak_count=cite.meta_leak_count,
        fabrication_flags=cite.fabrication_flags,
        duplicate_conflict_sections=cite.duplicate_conflict_sections,
        prompt_leak_count=prompt_leaks,
        abstract_body_contradiction=abs_body_contradiction,
    )
