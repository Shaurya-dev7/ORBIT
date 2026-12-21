"""Shared paper post-processing, corpus manifest, section packs, and LaTeX/BibTeX exporter."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

from model_fleet import strip_thinking_blocks

CANONICAL_PREFIXES = ("arxiv", "oa", "gh", "hn", "reddit", "web")
PRIMARY_PREFIXES = ("arxiv", "oa", "gh")

CITE_BRACKET_RE = re.compile(r"\[((?:arxiv|oa|hn|reddit|gh|web):[^\]\n;]+)\]")
CITE_GROUP_RE = re.compile(r"\[((?:arxiv|oa|hn|reddit|gh|web):[^\]\n]+)\]")
RAW_ARXIV_RE = re.compile(r"\barXiv:(\d{4}\.\d{4,5})(?:v\d+)?\b", re.IGNORECASE)
RAW_DOI_RE = re.compile(r"\bdoi:(10\.\d{4,9}/[^\s\)\],;>]+)", re.IGNORECASE)
META_LEAK_RE = re.compile(
    r"(?:Re-engineered Synthesis|Re-engineered|Below is a(?:\s+fully-compliant)?"
    r"|see Rule\s+\d+|per the request|###\s+###|####\s+##"
    r"|\bsrc_(?:arxiv|oa|gh|hn|reddit|web)_[a-zA-Z0-9_]+)",
    re.IGNORECASE,
)
FABRICATION_RE = re.compile(
    r"(?:executed on a single V100|single V100|single NVIDIA H100|single H100"
    r"|4-node MoE cluster|re-run the SLM benchmark|we cloned all)",
    re.IGNORECASE,
)

GLOBAL_GROUNDING_RULES = (
    "GLOBAL SCHOLARLY & GROUNDING RULES (MUST OBEY ALL 6):\n"
    "1. SECONDARY EMPIRICAL SYNTHESIS ONLY: NEVER claim to have run your own V100/H100/A100 "
    "GPU experiments, cloned repositories, or re-run benchmarks.\n"
    "2. CANONICAL CITATIONS ONLY: Cite ONLY exact `[source_id]` keys from the Audited Corpus "
    "Manifest and match each citation strictly to its exact title/abstract in the hydrated "
    "evidence. NEVER invent numbers, paper titles, or URLs; NEVER leak internal `src_...` keys; "
    "NEVER replace dots with underscores in arXiv IDs.\n"
    "3. STRICT [PRE-2025] PRECISION: Attach `[PRE-2025]` ONLY to sources with publication year "
    "<= 2024. NEVER attach `[PRE-2025]` to 2025 or 2026 sources.\n"
    "4. ZERO META-COMMENTARY OR PROMPT LEAKS: Output ONLY clean scholarly Markdown for your "
    "assigned section(s). NEVER echo prompt instructions such as 'Word count target:', "
    "'Section target:', 'DO NOT tag', 'MUST tag', 'Below is a revision...', or 'see Rule 7'.\n"
    "5. NO INVENTED MULTIPLIERS IN ABSTRACT/INTRO: NEVER invent comparative ratios (e.g., "
    "'1.8x', '2.3x', '+45 ms', '30%', '1,200+') in the Abstract or Introduction unless verbatim "
    "in the hydrated corpus; align the Abstract strictly with Section 4 findings.\n"
    "6. ARITHMETIC CONSISTENCY: Verify all derived cost, latency, and percentage calculations "
    "exactly (e.g., 4 x $0.0004 = $0.0016, never off by 10x).\n"
)

TURN1_RULES_PROMPT = (
    GLOBAL_GROUNDING_RULES
    + "\nADDITIONAL BENCHMARK REQUIREMENTS:\n"
    "- Answer ALL 5 Research Questions (RQ1-RQ5) with `### RQ1:`..`### RQ5:` subsections.\n"
    "- At least 50% of cited references MUST be primary sources (`arxiv:`, `oa:`, or `gh:`).\n"
    "- Preserve exact quantitative facts from Round-1 evidence without number drift.\n"
    "- Include a dedicated `## Conflicting Evidence & Reconciliation` table contrasting >= 2 "
    "real academic vs. practitioner disagreements.\n"
)

MID_RUN_STEERING_DIRECTIVE = (
    "LIVE SCOPE REFINEMENT: Add a dedicated cost-sensitivity breakdown for startups running "
    "100K requests/month under strict $500/month and $2,500/month ceilings, and explicitly flag "
    "any model with >10s p95 tail latency."
)

SECTION_PACKS: list[tuple[str, str, str]] = [
    (
        "pack1_intro",
        "author_foundations",
        (
            "Write `# <Title>`, `## Abstract`, `## 1. Introduction` (explicitly state 'five "
            "research questions' and include labeled `### RQ1:` through `### RQ5:` subsections), "
            "and `## 2. Background & Related Work`. Target 750-1,000 words of scholarly prose."
        ),
    ),
    (
        "pack2_empirical",
        "author_empirical",
        (
            "Write `## 3. Research Methodology & Corpus Statistics` (reproduce the EXACT Audited "
            "Corpus Manifest Markdown table) and `## 4. Empirical Findings & Quantitative "
            "Comparison` (strictly grounded Markdown tables from the hydrated corpus). "
            "DO NOT add a `4.6 Conflicting Evidence` or `Conflicting Evidence` subsection here—"
            "that belongs exclusively in Pack 3. Target 800-1,100 words."
        ),
    ),
    (
        "pack3_conflict",
        "quant_synthesizer",
        (
            "Write `## Conflicting Evidence & Reconciliation` (including a dedicated Markdown "
            "table contrasting at least 2 real disagreements between academic benchmarks and "
            "practitioner reports) and `## 5. Practitioner Reality vs. Academic Benchmarks`. "
            "Target 700-950 words."
        ),
    ),
    (
        "pack4_implications",
        "author_empirical",
        (
            "Write `## 6. Architectural Implications & Startup Cost-Sensitivity Framework`, "
            "explicitly fulfilling the Round-2 steering directive: model 100K requests/month "
            "under strict $500/month and $2,500/month ceilings, and explicitly flag any "
            "model/regime with >10s p95 tail latency. Target 700-950 words."
        ),
    ),
    (
        "pack5_conclusion",
        "editor_latex_lead",
        (
            "Write `## 7. Threats to Validity & Limitations` (covering Construct, Internal, "
            "External, and Conclusion validity), `## 8. Conclusion`, and `## References` "
            "(listing ONLY cited `[source_id]` entries from the Audited Corpus Manifest with real "
            "titles and `[PRE-2025]` strictly on year < 2025 entries—NEVER on 2025/2026 entries). "
            "Target 550-800 words."
        ),
    ),
]

PACK_REQUIRED_MARKERS: dict[str, tuple[str, ...]] = {
    "pack1_intro": ("## abstract", "## 1.", "## 2."),
    "pack2_empirical": ("## 3.", "## 4."),
    "pack3_conflict": ("conflicting evidence", "## 5."),
    "pack4_implications": ("## 6.",),
    "pack5_conclusion": ("## 7.", "## 8.", "## references"),
}


def canonical_prefix(source_id: str) -> str:
    """Derive canonical platform prefix strictly from source_id."""
    prefix = source_id.split(":", 1)[0].strip().lower() if ":" in source_id else "web"
    return prefix if prefix in CANONICAL_PREFIXES else "web"


def interleave_corpus_by_platform(corpus: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Deterministically interleave sources across platforms (primary-first round-robin)."""
    buckets: dict[str, list[dict[str, Any]]] = {p: [] for p in CANONICAL_PREFIXES}
    for item in corpus:
        sid = str(item.get("source_id", "")).strip()
        if not sid:
            continue
        pref = canonical_prefix(sid)
        buckets[pref].append(item)
    for b in buckets.values():
        b.sort(key=lambda x: str(x.get("source_id", "")))
    out: list[dict[str, Any]] = []
    while any(buckets.values()):
        for p in CANONICAL_PREFIXES:
            if buckets[p]:
                out.append(buckets[p].pop(0))
    return out


def select_balanced_needles(corpus: list[dict[str, Any]], llm_needles: list[str]) -> list[str]:
    """Ensure 5 tracked needles with >=3 primary (arxiv/oa/gh) and 2 secondary (hn/reddit/web)."""
    clean_llm = [str(n).strip() for n in llm_needles if str(n).strip()]
    has_primary = sum(1 for n in clean_llm if any(p in n for p in ("arxiv:", "oa:", "gh:")))
    has_secondary = sum(1 for n in clean_llm if any(s in n for s in ("hn:", "reddit:", "web:")))
    if len(clean_llm) >= 5 and has_primary >= 3 and has_secondary >= 2:
        return clean_llm[:5]

    ordered = interleave_corpus_by_platform(corpus)
    prim = [c for c in ordered if str(c.get("source_id", "")).startswith(("arxiv:", "oa:", "gh:"))]
    sec = [c for c in ordered if str(c.get("source_id", "")).startswith(("hn:", "reddit:", "web:"))]
    chosen = prim[:3] + sec[:2]
    if len(chosen) < 5:
        for c in ordered:
            if c not in chosen and len(chosen) < 5:
                chosen.append(c)

    needles: list[str] = []
    for c in chosen[:5]:
        sid = str(c.get("source_id", ""))
        txt = str(c.get("summary") or c.get("abstract") or c.get("excerpt") or c.get("title") or "")
        needles.append(f"[{sid}] {txt[:140]}")
    return needles


def build_corpus_manifest(corpus: list[dict[str, Any]]) -> str:
    """Build an authoritative corpus manifest with exact prefix counts and [PRE-2025] stamps."""
    ordered = interleave_corpus_by_platform(corpus)
    counts: dict[str, int] = {p: 0 for p in CANONICAL_PREFIXES}
    pre_2025_count = 0
    recent_count = 0
    lines: list[str] = []

    for c in ordered:
        sid = str(c.get("source_id", "")).strip()
        if not sid:
            continue
        pref = canonical_prefix(sid)
        counts[pref] += 1
        yr = int(c.get("year") or 2025)
        if yr < 2025:
            pre_2025_count += 1
            stamp = f"{yr} — PRE-2025: MUST tag [PRE-2025]"
        else:
            if yr in (2025, 2026):
                recent_count += 1
            stamp = f"{yr} — DO NOT tag [PRE-2025]"
        title = str(c.get("title") or sid).replace("\n", " ").strip()[:95]
        lines.append(f"- [{sid}] ({stamp}) {title}")

    total = len(lines)
    primary_total = counts["arxiv"] + counts["oa"] + counts["gh"]
    primary_pct = round(100.0 * primary_total / max(1, total), 1)

    table = "\n".join(
        [
            "| Platform / Category | Count | Classification |",
            "| :--- | ---: | :--- |",
            f"| arXiv | {counts['arxiv']} | Primary |",
            f"| OpenAlex | {counts['oa']} | Primary |",
            f"| GitHub | {counts['gh']} | Primary |",
            f"| Hacker News | {counts['hn']} | Secondary |",
            f"| Reddit | {counts['reddit']} | Secondary |",
            f"| Web | {counts['web']} | Secondary |",
            f"| **Total** | **{total}** | **Primary: {primary_pct:.1f}%** |",
            f"| Pre-2025 (<2025) | {pre_2025_count} | MUST tag `[PRE-2025]` |",
            f"| 2025-2026 | {recent_count} | DO NOT tag `[PRE-2025]` |",
        ]
    )
    return (
        "AUDITED CORPUS MANIFEST (CLOSED ALLOWLIST — REPRODUCE TABLE EXACTLY IN SECTION 3):\n"
        f"{table}\n\n"
        "ALLOWED CANONICAL SOURCE IDS:\n"
        + "\n".join(lines)
    )


def audit_section_pack(
    pack_id: str,
    text: str,
    corpus_by_id: dict[str, dict[str, Any]],
) -> list[str]:
    """Deterministic quality audit for a single generated Section Pack."""
    issues: list[str] = []
    stripped = (text or "").strip()
    if not stripped:
        return ["section output is empty"]

    low = stripped.lower()
    for marker in PACK_REQUIRED_MARKERS.get(pack_id, ()):
        if marker not in low:
            issues.append(f"missing required heading `{marker}`")

    if pack_id == "pack1_intro":
        missing_rqs = [f"RQ{i}" for i in range(1, 6) if f"rq{i}" not in low]
        if missing_rqs:
            issues.append(f"missing research question subsections: {', '.join(missing_rqs)}")
    elif pack_id == "pack2_empirical":
        if "conflicting evidence" in low:
            issues.append("remove duplicate `Conflicting Evidence` subsection from Section 4")
    elif pack_id == "pack4_implications":
        has_100k = "100k" in low or "100,000" in low
        has_ceilings = "500" in low and ("2,500" in low or "2500" in low)
        if not (has_100k and has_ceilings):
            issues.append("missing 100K requests/month ($500 and $2,500 ceilings) breakdown")
        if not ("10s" in low or ">10s" in low or "tail" in low):
            issues.append("missing explicit >10s p95 tail latency flag")

    # Ungrounded citations
    unverified: list[str] = []
    for cid in sorted(set(CITE_BRACKET_RE.findall(stripped))):
        if cid not in corpus_by_id:
            unverified.append(cid)
    for aid in sorted(set(RAW_ARXIV_RE.findall(stripped))):
        norm = f"arxiv:{aid}"
        if norm not in corpus_by_id and norm not in unverified:
            unverified.append(norm)
    corpus_dois = {
        str(c.get("doi") or "").lower().removeprefix("https://doi.org/").removeprefix("http://doi.org/")
        for c in corpus_by_id.values()
        if c.get("doi")
    }
    for raw_doi in sorted(set(RAW_DOI_RE.findall(stripped))):
        norm_doi = raw_doi.rstrip(".").lower()
        if norm_doi not in corpus_dois:
            unverified.append(f"doi:{norm_doi}")
    if unverified:
        issues.append(f"remove unverified citations: {unverified[:8]}")

    # [PRE-2025] precision (missing on <2025 AND false positives on >=2025)
    missing_pre: list[str] = []
    false_pre: list[str] = []
    for m in CITE_BRACKET_RE.finditer(stripped):
        cid = m.group(1)
        src = corpus_by_id.get(cid)
        if not src:
            continue
        yr = int(src.get("year") or 2025)
        around = stripped[max(0, m.start() - 40) : min(len(stripped), m.end() + 45)]
        after = stripped[m.end() : min(len(stripped), m.end() + 40)]
        if yr < 2025 and "[PRE-2025]" not in around:
            if cid not in missing_pre:
                missing_pre.append(cid)
        elif yr >= 2025 and "[PRE-2025]" in after and cid not in false_pre:
            false_pre.append(cid)
    if missing_pre:
        issues.append(f"add [PRE-2025] next to pre-2025 citations: {missing_pre[:6]}")
    if false_pre:
        issues.append(f"remove erroneous [PRE-2025] tag from 2025/2026 citations: {false_pre[:6]}")

    if META_LEAK_RE.search(stripped):
        issues.append("remove leaked meta-commentary, malformed headings, or src_* keys")
    if FABRICATION_RE.search(stripped):
        issues.append("remove fabricated own-experiment GPU/benchmark claims")
    if "[REDACTED_KEY]" in stripped or "[REDACTED_SECRET]" in stripped:
        issues.append("remove corrupted [REDACTED_*] tokens")

    # Non-truncated ending
    lines = [ln.strip() for ln in stripped.splitlines() if ln.strip()]
    if lines:
        last = lines[-1]
        if re.match(r"^#{1,6}\s+", last) or (
            last[-1] not in ".!?)]|`\"'"
            and not last.startswith(("http://", "https://", "- ", "* "))
        ):
            issues.append("complete truncated final sentence cleanly")

    return issues


def is_safe_repair(
    pack_id: str,
    old_text: str,
    new_text: str,
    corpus_by_id: dict[str, dict[str, Any]],
) -> bool:
    """Guard against destructive repairs that drop headings, lose >30% words, or leak meta-text."""
    cleaned = strip_thinking_blocks(new_text).strip()
    if not cleaned:
        return False
    low = cleaned.lower()
    for marker in PACK_REQUIRED_MARKERS.get(pack_id, ()):
        if marker not in low:
            return False
    if META_LEAK_RE.search(cleaned):
        return False
    old_words = len(re.findall(r"\b\w+\b", old_text or ""))
    new_words = len(re.findall(r"\b\w+\b", cleaned))
    if old_words >= 80 and new_words < int(old_words * 0.70):
        return False
    # Accept if it didn't make audit strictly worse
    old_issues = len(audit_section_pack(pack_id, old_text, corpus_by_id))
    new_issues = len(audit_section_pack(pack_id, cleaned, corpus_by_id))
    return new_issues <= old_issues


def _extract_citation_ids(text: str) -> list[str]:
    """Extract individual canonical citation IDs from single or semicolon-grouped brackets."""
    out: list[str] = []
    for m in CITE_GROUP_RE.finditer(text):
        for part in m.group(1).split(";"):
            p = part.strip()
            if re.match(r"^(?:arxiv|oa|hn|reddit|gh|web):", p):
                out.append(p)
    return out


def _normalize_combined_pre2025_brackets(text: str) -> str:
    """Normalize malformed combined [id1][PRE-2025; id2][PRE-2025] into clean separate brackets."""
    work = re.sub(
        r"\]\s*\[PRE-2025\s*;\s*((?:arxiv|oa|hn|reddit|gh|web):)",
        r"] [PRE-2025]; [\1",
        text,
    )
    work = re.sub(
        r"\[PRE-2025\s*;\s*((?:arxiv|oa|hn|reddit|gh|web):)",
        r"[PRE-2025]; [\1",
        work,
    )
    return work


def _normalize_inline_pre2025(md_body: str, corpus_by_id: dict[str, dict[str, Any]]) -> str:
    """Enforce [PRE-2025] strictly on <2025 citations and strip false positives."""
    md_body = _normalize_combined_pre2025_brackets(md_body)
    # First remove any erroneous [PRE-2025] on >=2025 citations
    out_parts: list[str] = []
    pos = 0
    for m in CITE_BRACKET_RE.finditer(md_body):
        cid = m.group(1).strip()
        src = corpus_by_id.get(cid)
        out_parts.append(md_body[pos : m.end()])
        pos = m.end()
        if not src:
            continue
        yr = int(src.get("year") or 2025)
        after = md_body[pos : min(len(md_body), pos + 45)]
        if yr >= 2025:
            cleaned_after = re.sub(r"^\s*\[PRE-2025\]", "", after)
            if cleaned_after != after:
                consumed = len(after) - len(cleaned_after)
                pos += consumed
        else:
            before_ctx = md_body[max(0, m.start() - 60) : m.start()]
            after_ctx = md_body[pos : min(len(md_body), pos + 80)]
            if "[PRE-2025]" not in before_ctx and "[PRE-2025]" not in after_ctx:
                out_parts.append(" [PRE-2025]")
    out_parts.append(md_body[pos:])
    return "".join(out_parts)


def _rebuild_references_section(
    md_body: str, corpus_by_id: dict[str, dict[str, Any]]
) -> str:
    """Build exact ## References matching unique cited [source_id]s in the body."""
    seen: list[str] = []
    seen_set: set[str] = set()
    for cid in _extract_citation_ids(md_body):
        if cid in corpus_by_id and cid not in seen_set:
            seen_set.add(cid)
            seen.append(cid)
    if not seen:
        return md_body.rstrip() + "\n"

    ref_lines = ["## References", ""]
    for cid in seen:
        src = corpus_by_id[cid]
        yr = int(src.get("year") or 2025)
        pre = " [PRE-2025]" if yr < 2025 else ""
        title = re.sub(r"\s+", " ", str(src.get("title") or cid)).strip()
        authors_raw = src.get("authors")
        if isinstance(authors_raw, list) and any(str(a).strip() for a in authors_raw):
            auth_str = ", ".join(str(a).strip() for a in authors_raw[:3] if str(a).strip())
        elif str(src.get("author") or "").strip():
            auth_str = str(src["author"]).strip()
        else:
            auth_str = "Author Unknown"
        url = str(src.get("url") or "").strip()
        url_part = f" {url}" if url else ""
        ref_lines.append(f"- [{cid}]{pre} {auth_str} ({yr}). {title}.{url_part}")
    return md_body.rstrip() + "\n\n" + "\n".join(ref_lines) + "\n"


def sanitize_stitched_paper(
    paper_md: str, corpus_by_id: dict[str, dict[str, Any]] | None = None
) -> str:
    """Normalize headings, strip src_* keys, drop duplicate conflicts, and sync References."""
    cleaned = strip_thinking_blocks(paper_md)
    out_lines: list[str] = []
    seen_conflict = False
    skipping_dup_conflict = False

    for raw in cleaned.splitlines():
        line = re.sub(r"^(#{1,6})\s+#{1,6}\s+", r"\1 ", raw.rstrip())
        low = line.strip().lower()
        if re.match(r"^#{2,4}\s+(?:\d+(?:\.\d+)?\.?\s+)?conflicting evidence", low):
            if seen_conflict:
                skipping_dup_conflict = True
                continue
            seen_conflict = True
            skipping_dup_conflict = False
            out_lines.append("## Conflicting Evidence & Reconciliation")
            continue
        if skipping_dup_conflict:
            if re.match(r"^#{2}\s+", line):
                skipping_dup_conflict = False
            else:
                continue
        # Strip any leaked internal state keys like src_arxiv_2602_06176 -> arxiv:2602.06176
        line = re.sub(
            r"\bsrc_arxiv_(\d{4})_(\d{4,5})\b",
            r"arxiv:\1.\2",
            line,
        )
        out_lines.append(line)

    result = "\n".join(out_lines).strip() + "\n"
    if corpus_by_id:
        body_part = re.split(r"(?m)^##\s+References\s*$", result, maxsplit=1)[0]
        body_part = _normalize_inline_pre2025(body_part, corpus_by_id)
        result = _rebuild_references_section(body_part, corpus_by_id)
    return result


def _tex_escape(s: str) -> str:
    repl = (
        ("\\", r"\textbackslash{}"),
        ("&", r"\&"),
        ("%", r"\%"),
        ("$", r"\$"),
        ("#", r"\#"),
        ("_", r"\_"),
        ("{", r"\{"),
        ("}", r"\}"),
    )
    out = s
    for k, v in repl:
        out = out.replace(k, v)
    return out


def _bib_key(source_id: str) -> str:
    return re.sub(r"[^a-zA-Z0-9_:-]", "_", source_id).replace(":", "_")


def _md_inline_to_latex(text: str) -> str:
    """Convert inline Markdown (bold, italic, citations, URLs) to escaped LaTeX safely."""
    tokens: list[tuple[str, str]] = []

    def _stash(latex_fragment: str) -> str:
        tok = f"ZZZORBITTOK{len(tokens)}ZZZ"
        tokens.append((tok, latex_fragment))
        return tok

    # 0. Normalize combined [PRE-2025] semicolon brackets & strip stray backticks
    work = _normalize_combined_pre2025_brackets(text)
    work = re.sub(r"`(\[(?:arxiv|oa|hn|reddit|gh|web):[^\]]+\])`", r"\1", work)

    # 1. Citations [source_id], semicolon-grouped [id1; id2], or [gh:...] -> \cite{...}
    def _cite_repl(m: re.Match[str]) -> str:
        raw_group = m.group(1)
        parts = [p.strip() for p in raw_group.split(";") if p.strip()]
        keys = [_bib_key(p) for p in parts]
        return _stash(rf"\cite{{{', '.join(keys)}}}")

    work = CITE_GROUP_RE.sub(_cite_repl, work)
    # 2. Raw URLs -> \url{...}
    work = re.sub(
        r"https?://[^\s\)\],;>]+",
        lambda m: _stash(rf"\url{{{m.group(0)}}}"),
        work,
    )
    # 3. Inline code `...` -> \texttt{...}
    work = re.sub(
        r"`([^`]+)`",
        lambda m: _stash(rf"\texttt{{{_tex_escape(m.group(1))}}}"),
        work,
    )
    # 4. Bold **...** -> \textbf{...}
    work = re.sub(
        r"\*\*(.+?)\*\*",
        lambda m: _stash(rf"\textbf{{{_tex_escape(m.group(1))}}}"),
        work,
    )
    # 5. Italic *...* -> \textit{...}
    work = re.sub(
        r"(?<!\*)\*(?!\s)(.+?)(?<!\s)\*(?!\*)",
        lambda m: _stash(rf"\textit{{{_tex_escape(m.group(1))}}}"),
        work,
    )
    # 6. Escape remaining prose
    work = _tex_escape(work)
    # 7. Restore stashed LaTeX commands in reverse order to support nesting
    for tok, frag in reversed(tokens):
        work = work.replace(tok, frag)
    return work


def build_bibtex(corpus: list[dict[str, Any]]) -> str:
    entries: list[str] = []
    seen: set[str] = set()
    for src in corpus:
        sid = str(src.get("source_id", "")).strip()
        if not sid or sid in seen:
            continue
        seen.add(sid)
        key = _bib_key(sid)
        title = str(src.get("title") or sid).replace("{", "").replace("}", "").strip()
        year = str(src.get("year") or 2025)
        url = str(src.get("url") or "")
        authors_raw = src.get("authors")
        clean_authors = (
            [str(a).strip() for a in authors_raw if str(a).strip()]
            if isinstance(authors_raw, list)
            else []
        )
        if clean_authors:
            author = " and ".join(clean_authors[:3])
        elif str(src.get("author") or "").strip():
            author = str(src["author"]).strip()
        else:
            author = "Author Unknown"
        author = author.replace("{", "").replace("}", "")
        kind = "article" if sid.startswith(("arxiv:", "oa:")) else "misc"
        entries.append(
            f"@{kind}{{{key},\n"
            f"  title = {{{title}}},\n"
            f"  author = {{{author}}},\n"
            f"  year = {{{year}}},\n"
            f"  howpublished = {{\\url{{{url}}}}},\n"
            f"  note = {{source\\_id: {sid}}}\n"
            f"}}"
        )
    return "\n\n".join(entries) + ("\n" if entries else "")


def markdown_to_latex(paper_md: str, title: str) -> str:
    clean_md = sanitize_stitched_paper(paper_md)
    lines = clean_md.splitlines()
    body_lines: list[str] = []
    in_table = False

    for raw in lines:
        line = re.sub(r"^(#{1,6})\s+#{1,6}\s+", r"\1 ", raw.rstrip())
        # Skip H1 title and duplicate "Title: ..." lines after \maketitle
        if line.startswith("# ") or re.match(r"^(?:\*\*)?Title\s*:\s*", line, re.IGNORECASE):
            continue
        if line.startswith("## "):
            if in_table:
                body_lines.append(r"\end{tabular}\end{center}")
                in_table = False
            heading = _md_inline_to_latex(line[3:].strip())
            if line[3:].strip().lower() == "abstract":
                body_lines.append(r"\begin{abstract}")
            else:
                body_lines.append(rf"\section{{{heading}}}")
            continue
        if line.startswith("### "):
            if in_table:
                body_lines.append(r"\end{tabular}\end{center}")
                in_table = False
            body_lines.append(rf"\subsection{{{_md_inline_to_latex(line[4:].strip())}}}")
            continue
        if line.startswith("#### "):
            if in_table:
                body_lines.append(r"\end{tabular}\end{center}")
                in_table = False
            body_lines.append(rf"\subsubsection{{{_md_inline_to_latex(line[5:].strip())}}}")
            continue
        if line.startswith("|") and line.endswith("|"):
            cells = [c.strip() for c in line.strip("|").split("|")]
            if all(set(c) <= set(":- ") for c in cells):
                continue
            if not in_table:
                col_spec = "l" * len(cells)
                body_lines.append(rf"\begin{{center}}\begin{{tabular}}{{{col_spec}}}")
                body_lines.append(r"\hline")
                in_table = True
            converted_cells = " & ".join(_md_inline_to_latex(c) for c in cells)
            body_lines.append(rf"{converted_cells} \\ \hline")
            continue
        if in_table and not line.strip():
            body_lines.append(r"\end{tabular}\end{center}")
            in_table = False

        body_lines.append(_md_inline_to_latex(line))

    if in_table:
        body_lines.append(r"\end{tabular}\end{center}")

    joined = "\n".join(body_lines)
    if r"\begin{abstract}" in joined and r"\end{abstract}" not in joined:
        joined = joined.replace(r"\section{", "\\end{abstract}\n\n\\section{", 1)

    return (
        "\\documentclass[twocolumn]{article}\n"
        "\\usepackage[utf8]{inputenc}\n"
        "\\usepackage{hyperref}\n"
        "\\usepackage{booktabs}\n"
        f"\\title{{{_tex_escape(title)}}}\n"
        "\\author{ORBIT Multi-Model Deep Research Fleet}\n"
        "\\date{2026}\n"
        "\\begin{document}\n"
        "\\maketitle\n\n"
        f"{joined}\n\n"
        "\\bibliographystyle{plain}\n"
        "\\bibliography{references}\n"
        "\\end{document}\n"
    )


def write_paper_artifacts(
    out_dir: Path,
    topic: str,
    paper_md: str,
    corpus: list[dict[str, Any]],
    tracked_needles: list[str],
) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    corpus_by_id = {str(c.get("source_id", "")): c for c in corpus if c.get("source_id")}
    clean_md = sanitize_stitched_paper(paper_md, corpus_by_id=corpus_by_id)
    (out_dir / "paper.md").write_text(clean_md, encoding="utf-8")
    (out_dir / "references.bib").write_text(build_bibtex(corpus), encoding="utf-8")
    (out_dir / "paper.tex").write_text(markdown_to_latex(clean_md, topic), encoding="utf-8")
    (out_dir / "evidence_corpus.json").write_text(
        json.dumps(corpus, indent=2), encoding="utf-8"
    )
    (out_dir / "tracked_needles.json").write_text(
        json.dumps(tracked_needles, indent=2), encoding="utf-8"
    )
