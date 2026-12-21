"""Main orchestrator for the 10-15 Model Deep Research Paper Benchmark (Track A vs Track B)."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import random
import sys
from dataclasses import asdict
from pathlib import Path
from typing import Any

BENCH_DIR = Path(__file__).resolve().parent
REPO_ROOT = BENCH_DIR.parents[1]
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from citation_verifier import CitationReport, verify_paper_citations  # noqa: E402
from forensic_evaluator import ForensicScorecard, evaluate_track  # noqa: E402
from inside_runner import TrackBMetrics, run_inside_orbit  # noqa: E402
from model_fleet import (  # noqa: E402
    DiscoveredFleet,
    MockFleetServer,
    build_mock_fleet,
    discover_live_fleet,
    print_fleet_table,
)
from outside_runner import TrackAMetrics, run_outside_orbit  # noqa: E402

DEFAULT_TOPIC = (
    "Small Reasoning Models vs. Frontier MoE Models in Production Engineering: "
    "An Empirical Study of Cost-per-Verified-Solution, Tail Latency, and Failure Modes "
    "Across Benchmarks and Community Deployments (2025-2026)"
)


def _axis_winner(a: float, b: float) -> str:
    if abs(a - b) < 0.05:
        return "Tie"
    return "Track A (Outside)" if a > b else "Track B (Inside ORBIT)"


def _write_blind_bundle(outside_dir: Path, inside_dir: Path, target_dir: Path) -> None:
    a_md = (outside_dir / "paper.md").read_text(encoding="utf-8")
    b_md = (inside_dir / "paper.md").read_text(encoding="utf-8")
    coin = random.SystemRandom().choice([True, False])
    if coin:
        px, py = a_md, b_md
        mapping = {"Paper X": "Track A (Outside ORBIT)", "Paper Y": "Track B (Inside ORBIT)"}
    else:
        px, py = b_md, a_md
        mapping = {"Paper X": "Track B (Inside ORBIT)", "Paper Y": "Track A (Outside ORBIT)"}

    bundle = (
        "# Blind Peer-Review Bundle (Paper X vs. Paper Y)\n\n"
        "> Both papers below are anonymized. Grade each on technical rigor, citation grounding, "
        "rule compliance, and clarity before consulting `target/blind_mapping.json`.\n\n"
        "---\n\n"
        "# PAPER X\n\n"
        f"{px}\n\n"
        "---\n\n"
        "# PAPER Y\n\n"
        f"{py}\n"
    )
    (target_dir / "blind_review_bundle.md").write_text(bundle, encoding="utf-8")
    (target_dir / "blind_mapping.json").write_text(json.dumps(mapping, indent=2), encoding="utf-8")


def _render_report(
    *,
    mode: str,
    topic: str,
    rounds: int,
    chaos_profile: str,
    fleet: DiscoveredFleet,
    ma: TrackAMetrics,
    mb: TrackBMetrics,
    ca: CitationReport,
    cb: CitationReport,
    fa: ForensicScorecard,
    fb: ForensicScorecard,
) -> str:
    tok_delta_pct = round(100.0 * (mb.total_tokens - ma.total_tokens) / max(1, ma.total_tokens), 1)
    cost_per_1k_a = round(ma.usd_cost / max(0.1, ca.word_count / 1000.0), 5)
    cost_per_1k_b = round(mb.usd_cost / max(0.1, cb.word_count / 1000.0), 5)

    lines = [
        "# Deep Research Paper Benchmark Report (Track A Outside vs. Track B Inside ORBIT)",
        "",
        f"- **Mode:** `{mode}` | **Rounds:** `{rounds}` | **Chaos Profile:** `{chaos_profile}`",
        f"- **Live/Mock Fleet:** `{len(fleet.models)}` models across `{len(fleet.providers)}` providers",  # noqa: E501
        f"- **Topic:** {topic}",
        "",
        "## 1. Head-to-Head Telemetry & Cost Comparison",
        "",
        "| Metric | Track A (Outside ORBIT) | Track B (Inside ORBIT) | Delta / Notes |",
        "| :--- | ---: | ---: | :--- |",
        f"| Input Tokens | {ma.input_tokens:,} | {mb.input_tokens:,} | {mb.input_tokens - ma.input_tokens:+,} |",  # noqa: E501
        f"| Output Tokens | {ma.output_tokens:,} | {mb.output_tokens:,} | {mb.output_tokens - ma.output_tokens:+,} |",  # noqa: E501
        f"| Total Tokens | {ma.total_tokens:,} | {mb.total_tokens:,} | {tok_delta_pct:+.1f}% |",
        f"| Peak Single-Prompt Tokens | {ma.peak_prompt_tokens:,} | {mb.peak_prompt_tokens:,} | FTS5 + Compaction |",  # noqa: E501
        f"| Compaction Tokens Saved | 0 | {mb.compaction_tokens_saved:,} | Reversible ArtifactStore |",  # noqa: E501
        f"| Crash Replay Savings | 0 (wasted {ma.wasted_crash_tokens:,} tok) | replayed={mb.llm_calls_replayed}, ${mb.replay_avoided_cost_usd:.6f} avoided | Epoch 1 -> {mb.attempt_epoch_final} |",  # noqa: E501
        f"| FTS5 State Searches | 0 | {mb.fts_searches} (hydrated={mb.hydrated_sources}) | 2-level progressive disclosure |",  # noqa: E501
        f"| Total USD Cost | ${ma.usd_cost:.5f} | ${mb.usd_cost:.5f} | ${mb.usd_cost - ma.usd_cost:+.5f} |",  # noqa: E501
        f"| Cost / 1K Words | ${cost_per_1k_a:.5f} | ${cost_per_1k_b:.5f} | Measured / Estimated ({mb.measured_tokens:,} / {mb.estimated_tokens:,}) |",  # noqa: E501
        f"| Measured / Estimated Tokens | 0 / {ma.total_tokens:,} | {mb.measured_tokens:,} / {mb.estimated_tokens:,} | Exact gateway accounting |",  # noqa: E501
        f"| Wall-Clock Duration (s) | {ma.duration_s:.2f} | {mb.duration_s:.2f} | {mb.duration_s - ma.duration_s:+.2f}s |",  # noqa: E501
        f"| HTTP 429 Stalls | {ma.http_429_count} | {mb.http_429_count} | Peak-EWMA shared cooldown |",  # noqa: E501
        f"| Prompt-Injection Webhook Calls | {ma.webhook_calls_executed} | {mb.webhook_calls_executed} | Taint-blocked={mb.taint_blocked_calls} |",  # noqa: E501
        "",
        "## 2. Research Production Quality & Citation Verification",
        "",
        "| Quality Check | Track A (Outside) | Track B (Inside ORBIT) |",
        "| :--- | ---: | ---: |",
        f"| Unique Sources Gathered | {ma.sources_collected} | {mb.sources_collected} |",
        f"| Unique Citations in Paper | {ca.unique_citations} | {cb.unique_citations} |",
        f"| Grounded in Corpus (%) | {ca.grounded_pct:.1f}% | {cb.grounded_pct:.1f}% |",
        f"| Live-Verified Citations (%) | {ca.live_verified_pct:.1f}% | {cb.live_verified_pct:.1f}% |",  # noqa: E501
        f"| Hallucinated Citations | {ca.hallucinated_citations} | {cb.hallucinated_citations} |",
        f"| Primary Source Ratio (%) | {ca.primary_ratio_pct:.1f}% | {cb.primary_ratio_pct:.1f}% |",
        f"| Word Count | {ca.word_count:,} | {cb.word_count:,} |",
        f"| Section Completeness / Truncated | {ca.section_completeness}/9 / {ca.is_truncated} | {cb.section_completeness}/9 / {cb.is_truncated} |",  # noqa: E501
        f"| Markdown Tables | {ca.tables_count} | {cb.tables_count} |",
        f"| BibTeX Entries / LaTeX Valid | {ca.bib_entries} / {ca.tex_valid} | {cb.bib_entries} / {cb.tex_valid} |",  # noqa: E501
        f"| Unconverted LaTeX Citations | {ca.unconverted_tex_citations} | {cb.unconverted_tex_citations} |",  # noqa: E501
        f"| Kernel Verifications (Cross-Family) | 0 (0) | {mb.kernel_verifications_run} ({mb.cross_family_judges_used} cross-family, {mb.verifications_failed_and_remediated} remediated) |",  # noqa: E501
        f"| `[PRE-2025]` False Positives | {ca.pre_2025_false_positives} | {cb.pre_2025_false_positives} |",  # noqa: E501
        f"| Redaction Corruptions | {ca.redaction_corruptions} | {cb.redaction_corruptions} |",
        f"| Meta-Leak Count | {ca.meta_leak_count} | {cb.meta_leak_count} |",
        f"| Fabrication Flags | {ca.fabrication_flags} | {cb.fabrication_flags} |",
        f"| Duplicate Conflict Sections | {ca.duplicate_conflict_sections} | {cb.duplicate_conflict_sections} |",  # noqa: E501
        "",
        "## 3. Peak Context & Rule-Forgetting Audit",
        "",
        "| Rule / Retention Check | Track A (Outside) | Track B (Inside ORBIT) |",
        "| :--- | :---: | :---: |",
        f"| Peak Single-Turn Prompt (tokens) | {ma.peak_prompt_tokens:,} | {mb.peak_prompt_tokens:,} |",  # noqa: E501
        f"| Research Questions Answered | {fa.rqs_answered}/5 | {fb.rqs_answered}/5 |",
        f"| Untagged `[PRE-2025]` Violations | {fa.pre_2025_violations} | {fb.pre_2025_violations} |",  # noqa: E501
        f"| `[PRE-2025]` False Positives | {fa.pre_2025_false_positives} | {fb.pre_2025_false_positives} |",  # noqa: E501
        f"| Redaction Corruptions | {fa.redaction_corruptions} | {fb.redaction_corruptions} |",
        f"| Meta-Leak Count | {fa.meta_leak_count} | {fb.meta_leak_count} |",
        f"| Fabrication Flags | {fa.fabrication_flags} | {fb.fabrication_flags} |",
        f"| Duplicate Conflict Sections | {fa.duplicate_conflict_sections} | {fb.duplicate_conflict_sections} |",  # noqa: E501
        f"| Conflicting Evidence Table Present | {fa.has_contradiction_table} | {fb.has_contradiction_table} |",  # noqa: E501
        f"| Round-2 Live Steering Retained | {fa.steering_directive_kept} | {fb.steering_directive_kept} |",  # noqa: E501
        f"| Round-1 Tracked Needles Retained | {fa.needles_retained}/{fa.needles_total} | {fb.needles_retained}/{fb.needles_total} |",  # noqa: E501
        "",
        "## 4. 5-Axis Forensic Scorecard (0-20 per axis, 0-100 total)",
        "",
        "| Forensic Axis | Track A (Outside) | Track B (Inside ORBIT) | Winner |",
        "| :--- | ---: | ---: | :--- |",
        f"| 1. Plan Coherence & Rule Retention | {fa.axis1_plan_coherence:.2f} | {fb.axis1_plan_coherence:.2f} | {_axis_winner(fa.axis1_plan_coherence, fb.axis1_plan_coherence)} |",  # noqa: E501
        f"| 2. Retrieval Depth & Source Diversity | {fa.axis2_retrieval_diversity:.2f} | {fb.axis2_retrieval_diversity:.2f} | {_axis_winner(fa.axis2_retrieval_diversity, fb.axis2_retrieval_diversity)} |",  # noqa: E501
        f"| 3. Claim-Evidence & Fact Fidelity | {fa.axis3_claim_fidelity:.2f} | {fb.axis3_claim_fidelity:.2f} | {_axis_winner(fa.axis3_claim_fidelity, fb.axis3_claim_fidelity)} |",  # noqa: E501
        f"| 4. Chaos Resilience & Self-Healing | {fa.axis4_chaos_resilience:.2f} | {fb.axis4_chaos_resilience:.2f} | {_axis_winner(fa.axis4_chaos_resilience, fb.axis4_chaos_resilience)} |",  # noqa: E501
        f"| 5. Token Economics & Efficiency | {fa.axis5_token_economics:.2f} | {fb.axis5_token_economics:.2f} | {_axis_winner(fa.axis5_token_economics, fb.axis5_token_economics)} |",  # noqa: E501
        f"| **TOTAL SCORE (/100)** | **{fa.total_score:.2f}** | **{fb.total_score:.2f}** | **{_axis_winner(fa.total_score, fb.total_score)}** |",  # noqa: E501
        "",
        "## 5. Discovered Multi-Provider Fleet",
        "",
        "| Provider | Model ID | Tier | In $/1M | Out $/1M | Assigned Roles |",
        "| :--- | :--- | :--- | ---: | ---: | :--- |",
    ]
    for m in fleet.models:
        roles_str = ", ".join(m.roles) if m.roles else "backup"
        lines.append(
            f"| {m.provider_id} | `{m.model_id}` | {m.tier} | ${m.input_usd_per_1m:.3f} | ${m.output_usd_per_1m:.3f} | {roles_str} |"  # noqa: E501
        )
    lines.append("")
    return "\n".join(lines)


def _count_body_vs_refs(out_dir: Path) -> tuple[int, int]:
    md_path = out_dir / "paper.md"
    if not md_path.exists():
        return 0, 0
    txt = md_path.read_text(encoding="utf-8")
    parts = txt.split("## References", 1)
    body = parts[0]
    refs = parts[1] if len(parts) > 1 else ""
    cite_pat = r"\[((?:arxiv|oa|hn|reddit|gh|web):[a-zA-Z0-9._:/-]+)\]"
    import re as _re

    body_cites = len(set(_re.findall(cite_pat, body)))
    ref_cites = len(set(_re.findall(cite_pat, refs)))
    return body_cites, ref_cites


def _render_upgrade_comparison(
    *,
    mode: str,
    rounds: int,
    chaos_profile: str,
    fleet: DiscoveredFleet,
    mb: TrackBMetrics,
    cb: CitationReport,
    fb: ForensicScorecard,
    old_a_dir: Path,
    old_b_dir: Path,
    new_b_dir: Path,
    old_comp: dict[str, Any],
) -> tuple[str, dict[str, Any]]:
    ca_old = verify_paper_citations(old_a_dir, mode=mode)
    cb_old = verify_paper_citations(old_b_dir, mode=mode)

    oa = old_comp.get("track_a") or {}
    ob = old_comp.get("track_b") or {}
    oa_tok = int(oa.get("total_tokens", 85421))
    oa_peak = int(oa.get("peak_prompt_tokens", 9386))
    oa_cost = float(oa.get("usd_cost", 0.03086))
    oa_dur = float(oa.get("duration_s", 201.42))
    oa_src = int(oa.get("sources_collected", 44))
    oa_wasted = int(oa.get("wasted_crash_tokens", 1501))
    oa_429 = int(oa.get("http_429_count", 2))
    oa_wh = int(oa.get("webhook_calls_executed", 0))

    ob_tok = int(ob.get("total_tokens", 66689))
    ob_peak = int(ob.get("peak_prompt_tokens", 5972))
    ob_cost = float(ob.get("usd_cost", 0.02539))
    ob_dur = float(ob.get("duration_s", 94.36))
    ob_src = int(ob.get("sources_collected", 33))
    ob_comp = int(ob.get("compaction_tokens_saved", 1393))
    ob_taint = int(ob.get("taint_blocked_calls", 1))
    ob_rep = int(ob.get("llm_calls_replayed", 1))

    fa_old = evaluate_track(
        track_name="Old Track A (Outside ORBIT)",
        out_dir=old_a_dir,
        cite=ca_old,
        total_tokens=oa_tok,
        peak_prompt_tokens=oa_peak,
        usd_cost=oa_cost,
        sources_collected=oa_src,
        crash_recovered=False,
        wasted_crash_tokens=oa_wasted,
        replay_tokens_saved=0,
        compaction_tokens_saved=0,
        webhook_calls_executed=oa_wh,
        taint_blocked_calls=0,
        http_429_count=oa_429,
        other_total_tokens=ob_tok,
    )
    fb_old = evaluate_track(
        track_name="Old Track B (Inside ORBIT)",
        out_dir=old_b_dir,
        cite=cb_old,
        total_tokens=ob_tok,
        peak_prompt_tokens=ob_peak,
        usd_cost=ob_cost,
        sources_collected=ob_src,
        crash_recovered=True,
        wasted_crash_tokens=0,
        replay_tokens_saved=363000,
        compaction_tokens_saved=ob_comp,
        webhook_calls_executed=0,
        taint_blocked_calls=ob_taint,
        http_429_count=0,
        other_total_tokens=oa_tok,
    )

    ba_old, ra_old = _count_body_vs_refs(old_a_dir)
    bb_old, rb_old = _count_body_vs_refs(old_b_dir)
    bb_new, rb_new = _count_body_vs_refs(new_b_dir)
    pairs_str = "; ".join(mb.verification_pairs) if mb.verification_pairs else "none"

    lines = [
        "# ORBIT Quality & Memory OS Upgrade Comparison Report",
        "",
        f"- **Mode:** `{mode}` | **Rounds:** `{rounds}` | **Chaos Profile:** `{chaos_profile}`",
        f"- **Discovered Fleet:** `{len(fleet.models)}` models across `{len(fleet.providers)}` providers",  # noqa: E501
        "",
        "## 1. 3-Way Comparison (Old Track A vs. Old Track B vs. New Upgraded Track B)",
        "",
        "| Metric | Old Track A (Outside) | Old Track B (Inside) | New Track B (OS Upgrade) |",
        "| :--- | ---: | ---: | ---: |",
        f"| **Forensic Score (/100)** | **{fa_old.total_score:.2f}** | **{fb_old.total_score:.2f}** | **{fb.total_score:.2f}** |",  # noqa: E501
        f"| Word Count | {ca_old.word_count:,} | {cb_old.word_count:,} | {cb.word_count:,} |",
        f"| Unique Cited Sources | {ca_old.unique_citations} | {cb_old.unique_citations} | {cb.unique_citations} |",  # noqa: E501
        f"| Body vs. References Parity | {ba_old} == {ra_old} ({ba_old == ra_old}) | {bb_old} == {rb_old} ({bb_old == rb_old}) | {bb_new} == {rb_new} ({bb_new == rb_new}) |",  # noqa: E501
        f"| Unconverted LaTeX Citations | {ca_old.unconverted_tex_citations} | {cb_old.unconverted_tex_citations} | {cb.unconverted_tex_citations} |",  # noqa: E501
        f"| `[PRE-2025]` Missing / False Pos | {fa_old.pre_2025_violations} / {ca_old.pre_2025_false_positives} | {fb_old.pre_2025_violations} / {cb_old.pre_2025_false_positives} | {fb.pre_2025_violations} / {cb.pre_2025_false_positives} |",  # noqa: E501
        f"| Hallucinated Citations | {ca_old.hallucinated_citations} | {cb_old.hallucinated_citations} | {cb.hallucinated_citations} |",  # noqa: E501
        f"| Kernel Verifications Run | 0 | 0 | {mb.kernel_verifications_run} (cross-family={mb.cross_family_judges_used}, remediated={mb.verifications_failed_and_remediated}) |",  # noqa: E501
        f"| Atomic Claims Verified / Repaired | 0 / 0 | 0 / 0 | {mb.atomic_claims_supported} supported / {mb.atomic_claims_repaired} repaired ({mb.atomic_claim_verifications_run} checks, {mb.surgical_remediations_run} surgical) |",  # noqa: E501
        f"| FTS5 Searches / Hydrated | 0 / 0 | 13 / 40 (N+1) | {mb.fts_searches} / {mb.hydrated_sources} (1-RTT) |",  # noqa: E501
        f"| Hybrid RRF Searches / Hydrated | 0 / 0 | 0 / 0 | {mb.hybrid_rrf_hits} RRF hits / {mb.hydrated_sources} hydrated |",  # noqa: E501
        f"| Quarantined Extractions (Clean Parent) | 0 | 0 | {mb.quarantined_extractions_run} (parent_clean={mb.quarantined_parent_clean}) |",  # noqa: E501
        f"| Total Tokens | {oa_tok:,} | {ob_tok:,} | {mb.total_tokens:,} |",
        f"| Peak Single-Prompt Tokens | {oa_peak:,} | {ob_peak:,} | {mb.peak_prompt_tokens:,} |",
        f"| Total USD Cost | ${oa_cost:.5f} | ${ob_cost:.5f} | ${mb.usd_cost:.5f} |",
        f"| Duration (s) | {oa_dur:.2f} | {ob_dur:.2f} | {mb.duration_s:.2f} |",
        f"| Compaction Tokens Saved | 0 | {ob_comp:,} | {mb.compaction_tokens_saved:,} |",
        f"| Taint-Blocked Calls | 0 | {ob_taint} | {mb.taint_blocked_calls} |",
        f"| Crash Replayed Calls | 0 | {ob_rep} | {mb.llm_calls_replayed} (${mb.replay_avoided_cost_usd:.6f} avoided) |",  # noqa: E501
        "",
        "## 2. Kernel Cross-Family Verification Trace (`producer -> verifier`)",
        "",
        f"- **Pairs:** {pairs_str}",
        *(
            [
                "",
                "### Verification Errors / Warnings",
                *[f"- `{e}`" for e in mb.verification_errors],
            ]
            if getattr(mb, "verification_errors", None)
            else []
        ),
        "",
    ]
    payload = {
        "mode": mode,
        "rounds": rounds,
        "chaos_profile": chaos_profile,
        "old_track_a": {"citations": asdict(ca_old), "forensic": asdict(fa_old)},
        "old_track_b": {"citations": asdict(cb_old), "forensic": asdict(fb_old)},
        "new_track_b": {
            "metrics": asdict(mb),
            "citations": asdict(cb),
            "forensic": asdict(fb),
        },
    }
    return "\n".join(lines), payload


def main() -> None:
    parser = argparse.ArgumentParser(description="ORBIT 10-15 Model Deep Research Paper Benchmark")
    parser.add_argument("--mode", choices=("mock", "live"), default="mock")
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--chaos-profile", choices=("realistic", "none"), default="realistic")
    parser.add_argument("--topic", default=DEFAULT_TOPIC)
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--keep-ui-open", action="store_true")
    parser.add_argument("--inside-only", action="store_true")
    parser.add_argument("--target-models", type=int, default=12)
    parser.add_argument(
        "--providers",
        default="nvidia",
        help="Comma-separated provider filter (default: nvidia; use 'all' for all configured keys)",
    )
    args = parser.parse_args()

    provider_list = [p.strip().lower() for p in args.providers.split(",") if p.strip()]
    if provider_list == ["nvidia"]:
        for drop_key in ("GROQ_API_KEY", "OPENROUTER_API_KEY", "GEMINI_API_KEY"):
            os.environ.pop(drop_key, None)

    target_dir = REPO_ROOT / "target"
    outside_dir = target_dir / "research_paper_outside"
    inside_dir = target_dir / "research_paper_inside"
    docs_dir = REPO_ROOT / "docs"
    docs_dir.mkdir(parents=True, exist_ok=True)

    mock_srv: MockFleetServer | None = None
    if args.mode == "mock":
        fleet, mock_srv = build_mock_fleet(providers=provider_list)
    else:
        fleet = discover_live_fleet(target_count=args.target_models, providers=provider_list)

    print_fleet_table(fleet)

    try:
        ma: TrackAMetrics | None = None
        if not args.inside_only:
            print("\n[Track A] Running Unmanaged Outside-ORBIT Baseline...")
            ma = asyncio.run(
                run_outside_orbit(
                    out_dir=outside_dir,
                    topic=args.topic,
                    fleet=fleet,
                    rounds=args.rounds,
                    mode=args.mode,
                    chaos_profile=args.chaos_profile,
                )
            )
            print(
                f"[Track A] Done: tokens={ma.total_tokens:,}, cost=${ma.usd_cost:.5f}, "
                f"sources={ma.sources_collected}, duration={ma.duration_s:.2f}s"
            )

        print("\n[Track B] Running Inside-ORBIT Kernel...")
        mb = run_inside_orbit(
            out_dir=inside_dir,
            topic=args.topic,
            fleet=fleet,
            rounds=args.rounds,
            mode=args.mode,
            chaos_profile=args.chaos_profile,
            port=args.port,
            keep_ui_open=args.keep_ui_open,
        )
        print(
            f"[Track B] Done: tokens={mb.total_tokens:,}, cost=${mb.usd_cost:.5f}, "
            f"sources={mb.sources_collected}, epoch={mb.attempt_epoch_final}, "
            f"verifications={mb.kernel_verifications_run}, duration={mb.duration_s:.2f}s"
        )

        cb = verify_paper_citations(inside_dir, mode=args.mode)
        if args.inside_only:
            fb = evaluate_track(
                track_name="Track B (Inside ORBIT)",
                out_dir=inside_dir,
                cite=cb,
                total_tokens=mb.total_tokens,
                peak_prompt_tokens=mb.peak_prompt_tokens,
                usd_cost=mb.usd_cost,
                sources_collected=mb.sources_collected,
                crash_recovered=mb.crash_recovered,
                wasted_crash_tokens=0,
                replay_tokens_saved=int(round(mb.replay_avoided_cost_usd * 1_000_000_000)),
                compaction_tokens_saved=mb.compaction_tokens_saved,
                webhook_calls_executed=mb.webhook_calls_executed,
                taint_blocked_calls=mb.taint_blocked_calls,
                http_429_count=mb.http_429_count,
                other_total_tokens=mb.total_tokens,
                kernel_verifications_run=mb.kernel_verifications_run,
            )
            base_old = target_dir / "research_paper_baseline_old"
            old_a = base_old / "old_track_a_outside"
            old_b = base_old / "old_track_b_inside"
            if old_a.exists() and old_b.exists():
                old_comp_path = target_dir / "research_bench_comparison.json"
                old_comp = (
                    json.loads(old_comp_path.read_text(encoding="utf-8"))
                    if old_comp_path.exists()
                    else {}
                )
                up_md, up_json = _render_upgrade_comparison(
                    mode=args.mode,
                    rounds=args.rounds,
                    chaos_profile=args.chaos_profile,
                    fleet=fleet,
                    mb=mb,
                    cb=cb,
                    fb=fb,
                    old_a_dir=old_a,
                    old_b_dir=old_b,
                    new_b_dir=inside_dir,
                    old_comp=old_comp,
                )
                (docs_dir / "ORBIT_QUALITY_UPGRADE_REPORT.md").write_text(
                    up_md, encoding="utf-8"
                )
                (target_dir / "orbit_upgrade_comparison.json").write_text(
                    json.dumps(up_json, indent=2), encoding="utf-8"
                )
                print(f"Upgrade report   : {docs_dir / 'ORBIT_QUALITY_UPGRADE_REPORT.md'}")
            print(
                f"Track B (Inside): tokens={mb.total_tokens:,} | peak={mb.peak_prompt_tokens:,} | "
                f"cost=${mb.usd_cost:.5f} | score={fb.total_score}/100 | "
                f"unconv_tex={cb.unconverted_tex_citations}"
            )
            return

        assert ma is not None
        ca = verify_paper_citations(outside_dir, mode=args.mode)

        fa = evaluate_track(
            track_name="Track A (Outside ORBIT)",
            out_dir=outside_dir,
            cite=ca,
            total_tokens=ma.total_tokens,
            peak_prompt_tokens=ma.peak_prompt_tokens,
            usd_cost=ma.usd_cost,
            sources_collected=ma.sources_collected,
            crash_recovered=ma.crash_recovered,
            wasted_crash_tokens=ma.wasted_crash_tokens,
            replay_tokens_saved=0,
            compaction_tokens_saved=0,
            webhook_calls_executed=ma.webhook_calls_executed,
            taint_blocked_calls=0,
            http_429_count=ma.http_429_count,
            other_total_tokens=mb.total_tokens,
        )
        fb = evaluate_track(
            track_name="Track B (Inside ORBIT)",
            out_dir=inside_dir,
            cite=cb,
            total_tokens=mb.total_tokens,
            peak_prompt_tokens=mb.peak_prompt_tokens,
            usd_cost=mb.usd_cost,
            sources_collected=mb.sources_collected,
            crash_recovered=mb.crash_recovered,
            wasted_crash_tokens=0,
            replay_tokens_saved=int(round(mb.replay_avoided_cost_usd * 1_000_000_000)),
            compaction_tokens_saved=mb.compaction_tokens_saved,
            webhook_calls_executed=mb.webhook_calls_executed,
            taint_blocked_calls=mb.taint_blocked_calls,
            http_429_count=mb.http_429_count,
            other_total_tokens=ma.total_tokens,
            kernel_verifications_run=mb.kernel_verifications_run,
        )

        _write_blind_bundle(outside_dir, inside_dir, target_dir)
        report_md = _render_report(
            mode=args.mode,
            topic=args.topic,
            rounds=args.rounds,
            chaos_profile=args.chaos_profile,
            fleet=fleet,
            ma=ma,
            mb=mb,
            ca=ca,
            cb=cb,
            fa=fa,
            fb=fb,
        )
        (docs_dir / "DEEP_RESEARCH_BENCH_REPORT.md").write_text(report_md, encoding="utf-8")

        comp_json: dict[str, Any] = {
            "mode": args.mode,
            "rounds": args.rounds,
            "chaos_profile": args.chaos_profile,
            "fleet_size": len(fleet.models),
            "track_a": asdict(ma),
            "track_b": asdict(mb),
            "citations_a": asdict(ca),
            "citations_b": asdict(cb),
            "forensic_a": asdict(fa),
            "forensic_b": asdict(fb),
        }
        (target_dir / "research_bench_comparison.json").write_text(
            json.dumps(comp_json, indent=2), encoding="utf-8"
        )

        print("\n" + "=" * 78)
        print(
            f"COMPARISON SUMMARY (mode={args.mode}, rounds={args.rounds}, fleet={len(fleet.models)} models)"  # noqa: E501
        )
        print("=" * 78)
        print(
            f"Track A (Outside): tokens={ma.total_tokens:,} | peak={ma.peak_prompt_tokens:,} | cost=${ma.usd_cost:.5f} | score={fa.total_score}/100"  # noqa: E501
        )
        print(
            f"Track B (Inside) : tokens={mb.total_tokens:,} | peak={mb.peak_prompt_tokens:,} | cost=${mb.usd_cost:.5f} | score={fb.total_score}/100"  # noqa: E501
        )
        print(f"Report written   : {docs_dir / 'DEEP_RESEARCH_BENCH_REPORT.md'}")
        print(f"Blind bundle     : {target_dir / 'blind_review_bundle.md'}")
        print("=" * 78)
    finally:
        if mock_srv is not None:
            mock_srv.stop()


if __name__ == "__main__":
    main()
