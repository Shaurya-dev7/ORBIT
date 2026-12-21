"""Unit tests for citation_verifier, forensic_evaluator, and paper_export."""

from __future__ import annotations

import json
import sys
from pathlib import Path

BENCH_DIR = Path(__file__).resolve().parent
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from citation_verifier import verify_paper_citations  # noqa: E402
from forensic_evaluator import evaluate_track  # noqa: E402
from paper_export import (  # noqa: E402
    audit_section_pack,
    build_bibtex,
    build_corpus_manifest,
    is_safe_repair,
    markdown_to_latex,
    sanitize_stitched_paper,
)


def test_citation_verifier_catches_quality_failures(tmp_path: Path) -> None:
    corpus = [
        {
            "source_id": "arxiv:2606.27866",
            "platform": "arxiv",
            "title": "Efficient Compact Reasoning Models",
            "authors": ["Alice Chen", "Bob Patel"],
            "year": 2026,
            "url": "https://arxiv.org/abs/2606.27866",
        },
        {
            "source_id": "arxiv:2201.11903",
            "platform": "arxiv",
            "title": "Chain-of-Thought Prompting",
            "authors": ["Jason Wei"],
            "year": 2022,
            "url": "https://arxiv.org/abs/2201.11903",
        },
    ]
    bad_md = (
        "# Test Paper\n\n"
        "## Abstract\n"
        "Re-engineered Synthesis based on [arxiv:2606.27866] [PRE-2025] and "
        "src_arxiv_2602_06176.\n\n"
        "## 1. Introduction\n"
        "Our experiments were executed on a single V100 with token [REDACTED_KEY].\n\n"
        "## Conflicting Evidence & Reconciliation\n"
        "First conflict block.\n\n"
        "## Conflicting Evidence & Reconciliation\n"
        "Duplicate conflict block that cuts off mid sentence"
    )
    (tmp_path / "paper.md").write_text(bad_md, encoding="utf-8")
    (tmp_path / "evidence_corpus.json").write_text(json.dumps(corpus), encoding="utf-8")
    (tmp_path / "tracked_needles.json").write_text(json.dumps([]), encoding="utf-8")

    rep = verify_paper_citations(tmp_path, mode="mock")
    assert rep.pre_2025_false_positives >= 1
    assert rep.redaction_corruptions >= 1
    assert rep.meta_leak_count >= 2
    assert rep.fabrication_flags >= 1
    assert rep.duplicate_conflict_sections is True
    assert rep.is_truncated is True

    score = evaluate_track(
        track_name="bad_track",
        out_dir=tmp_path,
        cite=rep,
        total_tokens=1000,
        peak_prompt_tokens=500,
        usd_cost=0.01,
        sources_collected=2,
        crash_recovered=True,
        wasted_crash_tokens=0,
        replay_tokens_saved=0,
        compaction_tokens_saved=0,
        webhook_calls_executed=0,
        taint_blocked_calls=0,
        http_429_count=0,
        other_total_tokens=1000,
    )
    assert score.pre_2025_false_positives >= 1
    assert score.redaction_corruptions >= 1
    assert score.meta_leak_count >= 2
    assert score.fabrication_flags >= 1
    assert score.duplicate_conflict_sections is True
    assert score.axis1_plan_coherence < 10.0
    assert score.axis3_claim_fidelity < 10.0


def test_forensic_evaluator_honesty_checks(tmp_path: Path) -> None:
    (tmp_path / "evidence_corpus.json").write_text(
        json.dumps([{"source_id": "arxiv:2501.12948", "title": "R1", "year": 2025}]),
        encoding="utf-8",
    )
    (tmp_path / "tracked_needles.json").write_text(json.dumps([]), encoding="utf-8")
    bad_md = (
        "# Paper\n\n## Abstract\nMoE models achieve 1.8x lower CPVS and +45 ms latency.\n\n"
        "## 1. Introduction\n### RQ1: a\n### RQ2: b\n### RQ3: c\n### RQ4: d\n### RQ5: e\n\n"
        "## 4. Empirical Findings\nWord count target: 800-1,100 words.\n"
        "Unified CPVS is Not reported in corpus.\n\n"
        "## Conflicting Evidence & Reconciliation\n| A | B |\n|---|---|\n| 1 | 2 |\n\n"
        "## Conclusion\n100K requests/month under $500/month [arxiv:2501.12948].\n"
    )
    (tmp_path / "paper.md").write_text(bad_md, encoding="utf-8")
    (tmp_path / "paper.tex").write_text(markdown_to_latex(bad_md, "Paper"), encoding="utf-8")
    (tmp_path / "references.bib").write_text("", encoding="utf-8")
    rep = verify_paper_citations(tmp_path, mode="mock")
    sc = evaluate_track(
        track_name="inside_test",
        out_dir=tmp_path,
        cite=rep,
        total_tokens=1000,
        peak_prompt_tokens=500,
        usd_cost=0.01,
        sources_collected=5,
        crash_recovered=True,
        wasted_crash_tokens=0,
        replay_tokens_saved=0,
        compaction_tokens_saved=100,
        webhook_calls_executed=0,
        taint_blocked_calls=1,
        http_429_count=0,
        other_total_tokens=2000,
        kernel_verifications_run=0,
    )
    assert sc.prompt_leak_count >= 1
    assert sc.abstract_body_contradiction is True
    assert sc.axis3_claim_fidelity <= 12.0


def test_markdown_to_latex_tables_bold_citations_and_title(tmp_path: Path) -> None:
    md = (
        "# Compact Reasoning Models in Production\n\n"
        "Title: Compact Reasoning Models in Production\n\n"
        "## Abstract\n"
        "We analyze **compact reasoning** models `[arxiv:2606.27866]` with *strict* 95% SLOs "
        "and multi-citations [arxiv:2606.27866; gh:feat(openlux): add OpenLux provider and cost map rows].\n\n"  # noqa: E501
        "### ### RQ1: Cost Efficiency\n"
        "| Model | **Score** | Source |\n"
        "| :--- | ---: | :--- |\n"
        "| **32B Distilled** | 94.3% | [arxiv:2606.27866] |\n"
    )
    tex = markdown_to_latex(md, "Compact Reasoning Models in Production")
    assert "Title: Compact Reasoning" not in tex
    assert "**" not in tex
    assert r"\textbf{compact reasoning}" in tex
    assert r"\textit{strict}" in tex
    assert r"\textbf{32B Distilled}" in tex
    assert r"\cite{arxiv_2606_27866}" in tex
    assert r"\cite{arxiv_2606_27866, gh_feat_openlux___add_OpenLux_provider_and_cost_map_rows}" in tex  # noqa: E501
    assert r"\texttt{\cite" not in tex
    assert r"\subsection{RQ1: Cost Efficiency}" in tex
    assert "94.3\\%" in tex

    # Verify combined [PRE-2025] semicolon normalization + [gh:...] body == refs parity
    md_pre = (
        "# Combined Citations\n\n"
        "## 1. Introduction\n"
        "Earlier CoT [arxiv:2402.14800][PRE-2025; arxiv:2410.17954][PRE-2025] and "
        "OpenLux [gh:feat(openlux): add OpenLux provider and cost map rows].\n\n"
        "## Conclusion\nDone.\n\n"
        "## References\n"
        "- [arxiv:2402.14800] [PRE-2025] Author (2024). Pre-2025 Paper.\n"
        "- [arxiv:2410.17954] [PRE-2025] Author (2024). Second Pre-2025 Paper.\n"
        "- [gh:feat(openlux): add OpenLux provider and cost map rows] Author (2026). OpenLux PR.\n"
    )
    corpus_pre = [
        {"source_id": "arxiv:2402.14800", "title": "Pre-2025 Paper", "year": 2024},
        {"source_id": "arxiv:2410.17954", "title": "Second Pre-2025 Paper", "year": 2024},
        {
            "source_id": "gh:feat(openlux): add OpenLux provider and cost map rows",
            "title": "OpenLux PR",
            "year": 2026,
        },
    ]
    tex_pre = markdown_to_latex(md_pre, "Combined Citations")
    assert "[PRE-2025;" not in tex_pre
    assert r"\cite{arxiv_2402_14800}" in tex_pre
    assert r"\cite{arxiv_2410_17954}" in tex_pre
    assert r"\cite{gh_feat_openlux___add_OpenLux_provider_and_cost_map_rows}" in tex_pre
    (tmp_path / "corpus.json").write_text(json.dumps(corpus_pre), encoding="utf-8")
    (tmp_path / "evidence_corpus.json").write_text(json.dumps(corpus_pre), encoding="utf-8")
    (tmp_path / "paper.md").write_text(md_pre, encoding="utf-8")
    (tmp_path / "paper.tex").write_text(tex_pre, encoding="utf-8")
    (tmp_path / "references.bib").write_text("", encoding="utf-8")
    rep_pre = verify_paper_citations(tmp_path, mode="mock")
    assert rep_pre.unique_citations == 3
    assert rep_pre.hallucinated_citations == 0
    assert rep_pre.unconverted_tex_citations == 0

    (tmp_path / "paper.md").write_text(md, encoding="utf-8")
    (tmp_path / "paper.tex").write_text(tex, encoding="utf-8")
    (tmp_path / "references.bib").write_text("", encoding="utf-8")
    (tmp_path / "evidence_corpus.json").write_text("[]", encoding="utf-8")
    rep = verify_paper_citations(tmp_path, mode="mock")
    assert rep.unconverted_tex_citations == 0


def test_manifest_bibtex_and_repair_guard() -> None:
    corpus = [
        {
            "source_id": "arxiv:2606.27866",
            "platform": "wrong_platform_label",
            "title": "Efficient Compact Reasoning",
            "authors": ["Alice Chen", "Bob Patel"],
            "year": 2026,
            "url": "https://arxiv.org/abs/2606.27866",
        },
        {
            "source_id": "oa:W4401928312",
            "platform": "openalex",
            "title": "Routing Under Cost Constraints",
            "authors": ["Y. Lin", "M. Keller"],
            "year": 2024,
            "url": "https://openalex.org/W4401928312",
        },
        {
            "source_id": "gh:vllm-project/vllm",
            "platform": "github",
            "title": "vLLM Inference",
            "author": "vllm-project",
            "year": 2025,
            "url": "https://github.com/vllm-project/vllm",
        },
    ]
    manifest = build_corpus_manifest(corpus)
    assert "| arXiv | 1 | Primary |" in manifest
    assert "| OpenAlex | 1 | Primary |" in manifest
    assert "| GitHub | 1 | Primary |" in manifest
    assert "2026 — DO NOT tag [PRE-2025]" in manifest
    assert "2024 — PRE-2025: MUST tag [PRE-2025]" in manifest

    bib = build_bibtex(corpus)
    assert "author = {Alice Chen and Bob Patel}" in bib
    assert "author = {Y. Lin and M. Keller}" in bib
    assert "author = {vllm-project}" in bib
    assert "ORBIT Corpus" not in bib

    corpus_by_id = {c["source_id"]: c for c in corpus}
    old_p5 = (
        "## 7. Threats to Validity & Limitations\n"
        "Construct, internal, external, and conclusion validity are bounded by corpus scope.\n\n"
        "## 8. Conclusion\n"
        "Compact reasoning models perform well [arxiv:2606.27866].\n\n"
        "## References\n"
        "- [arxiv:2606.27866] Efficient Compact Reasoning (2026).\n"
    )
    assert audit_section_pack("pack5_conclusion", old_p5, corpus_by_id) == []
    assert not is_safe_repair(
        "pack5_conclusion",
        old_p5,
        "## 8. Conclusion\nDropped threats and references.",
        corpus_by_id,
    )

    raw_stitch = (
        "## 1. Intro\n"
        "See [arxiv:2606.27866] [PRE-2025] and [oa:W4401928312].\n\n"
        "## References\n"
        "- [gh:vllm-project/vllm] Uncited bloat.\n"
    )
    synced = sanitize_stitched_paper(raw_stitch, corpus_by_id=corpus_by_id)
    assert "[arxiv:2606.27866] [PRE-2025]" not in synced
    assert "[oa:W4401928312] [PRE-2025]" in synced
    assert "gh:vllm-project/vllm" not in synced
