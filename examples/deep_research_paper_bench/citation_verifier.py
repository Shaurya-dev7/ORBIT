"""Independent automated citation, grounding, truncation, and LaTeX/BibTeX verifier."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import httpx

CITE_RE = re.compile(r"\[((?:arxiv|oa|hn|reddit|gh|web):[^\]\n;]+)\]")
CITE_GROUP_RE = re.compile(r"\[((?:arxiv|oa|hn|reddit|gh|web):[^\]\n]+)\]")
RAW_ARXIV_RE = re.compile(r"\barXiv:(\d{4}\.\d{4,5})(?:v\d+)?\b", re.IGNORECASE)
RAW_ARXIV_URL_RE = re.compile(r"https?://arxiv\.org/(?:abs|pdf)/(\d{4}\.\d{4,5})(?:v\d+)?")
RAW_DOI_RE = re.compile(r"\bdoi:(10\.\d{4,9}/[^\s\)\],;>]+)", re.IGNORECASE)
TABLE_SEP_RE = re.compile(r"^\|(?:\s*:?-{2,}:?\s*\|)+$", re.MULTILINE)
REDACTION_RE = re.compile(r"\[REDACTED_(?:KEY|SECRET)\]")
META_LEAK_RE = re.compile(
    r"(?:Re-engineered Synthesis|Below is a fully-compliant|Below is a revision"
    r"|see Rule\s+\d+|per the request|###\s+###|####\s+##"
    r"|\bsrc_(?:arxiv|oa|gh|hn|reddit|web)_[a-zA-Z0-9_]+)",
    re.IGNORECASE,
)
FABRICATION_RE = re.compile(
    r"(?:executed on a single V100|single NVIDIA H100|4-node MoE cluster"
    r"|re-run the SLM benchmark|we cloned all)",
    re.IGNORECASE,
)
CONFLICT_HEADING_RE = re.compile(
    r"^#{1,6}\s+(?:\d+(?:\.\d+)?\.?\s+)?conflicting evidence",
    re.IGNORECASE | re.MULTILINE,
)

REQUIRED_SECTIONS = (
    "abstract",
    "introduction",
    "background",
    "methodology",
    "empirical",
    "practitioner",
    "implications",
    "threats to validity",
    "conclusion",
)


@dataclass
class CitationReport:
    total_citations: int = 0
    unique_citations: int = 0
    grounded_in_corpus: int = 0
    grounded_pct: float = 0.0
    live_verified: int = 0
    live_verified_pct: float = 0.0
    hallucinated_citations: int = 0
    primary_citations: int = 0
    primary_ratio_pct: float = 0.0
    platforms_cited: list[str] = field(default_factory=list)
    word_count: int = 0
    section_completeness: int = 0
    tables_count: int = 0
    bib_entries: int = 0
    tex_valid: bool = False
    is_truncated: bool = False
    unverified_keys: list[str] = field(default_factory=list)
    pre_2025_false_positives: int = 0
    redaction_corruptions: int = 0
    meta_leak_count: int = 0
    fabrication_flags: int = 0
    duplicate_conflict_sections: bool = False
    unconverted_tex_citations: int = 0


def _detect_truncation(md: str) -> bool:
    stripped = md.strip()
    if not stripped:
        return True
    lines = [ln.strip() for ln in stripped.splitlines() if ln.strip()]
    if not lines:
        return True
    last = lines[-1]
    # Ends mid-heading
    if re.match(r"^#{1,6}\s+", last):
        return True
    # Ends mid-sentence without terminal punctuation or reference/table closure
    if last[-1] not in ".!?)]|`\"'" and not last.startswith(("http://", "https://", "- ", "* ")):
        return True
    low = stripped.lower()
    return bool("conclusion" not in low or "references" not in low)


def _extract_cited_ids(md: str) -> list[str]:
    out: list[str] = []
    for m in CITE_GROUP_RE.finditer(md):
        for part in m.group(1).split(";"):
            p = part.strip()
            if re.match(r"^(?:arxiv|oa|hn|reddit|gh|web):", p):
                out.append(p)
    return out


def verify_paper_citations(out_dir: Path, *, mode: str = "mock") -> CitationReport:
    """Audit paper.md, paper.tex, references.bib against evidence_corpus.json."""
    rep = CitationReport()
    md_path = out_dir / "paper.md"
    tex_path = out_dir / "paper.tex"
    bib_path = out_dir / "references.bib"
    corpus_path = out_dir / "evidence_corpus.json"

    if not md_path.exists() or not corpus_path.exists():
        rep.is_truncated = True
        return rep

    md = md_path.read_text(encoding="utf-8")
    corpus: list[dict[str, Any]] = json.loads(corpus_path.read_text(encoding="utf-8"))
    corpus_by_id = {str(c.get("source_id", "")): c for c in corpus if c.get("source_id")}
    corpus_dois = {
        str(c.get("doi") or "").lower().removeprefix("https://doi.org/").removeprefix("http://doi.org/")
        for c in corpus
        if c.get("doi")
    }

    cited_all = _extract_cited_ids(md)
    unique_cited = sorted(set(cited_all))
    rep.total_citations = len(cited_all)
    rep.unique_citations = len(unique_cited)

    platforms: set[str] = set()
    grounded_urls: dict[str, str] = {}
    for cid in unique_cited:
        plat = cid.split(":", 1)[0]
        if cid in corpus_by_id:
            rep.grounded_in_corpus += 1
            platforms.add(plat)
            if plat in ("arxiv", "oa", "gh"):
                rep.primary_citations += 1
            u = str(corpus_by_id[cid].get("url") or "")
            if u:
                grounded_urls[cid] = u
        else:
            rep.hallucinated_citations += 1
            rep.unverified_keys.append(cid)

    # Scan prose for unbracketed / raw arXiv IDs, arXiv URLs, and DOIs
    raw_arxiv_ids = set(RAW_ARXIV_RE.findall(md)) | set(RAW_ARXIV_URL_RE.findall(md))
    for aid in sorted(raw_arxiv_ids):
        norm = f"arxiv:{aid}"
        if norm not in corpus_by_id and norm not in rep.unverified_keys:
            rep.hallucinated_citations += 1
            rep.unverified_keys.append(norm)

    for raw_doi in sorted(set(RAW_DOI_RE.findall(md))):
        norm_doi = raw_doi.rstrip(".").lower()
        if norm_doi not in corpus_dois:
            tag = f"doi:{norm_doi}"
            if tag not in rep.unverified_keys:
                rep.hallucinated_citations += 1
                rep.unverified_keys.append(tag)

    # Check [PRE-2025] false positives on >= 2025 sources within 40 chars after citation
    for m in CITE_RE.finditer(md):
        cid = m.group(1)
        src = corpus_by_id.get(cid)
        if not src:
            continue
        yr = int(src.get("year") or 2025)
        if yr >= 2025:
            after = md[m.end() : min(len(md), m.end() + 40)]
            next_cite = CITE_RE.search(after)
            if next_cite:
                after = after[: next_cite.start()]
            if "[PRE-2025]" in after:
                rep.pre_2025_false_positives += 1

    rep.redaction_corruptions = len(REDACTION_RE.findall(md))
    rep.meta_leak_count = len(META_LEAK_RE.findall(md))
    rep.fabrication_flags = len(FABRICATION_RE.findall(md))
    rep.duplicate_conflict_sections = len(CONFLICT_HEADING_RE.findall(md)) > 1

    rep.platforms_cited = sorted(platforms)
    denom = max(1, rep.unique_citations)
    rep.grounded_pct = round(100.0 * rep.grounded_in_corpus / denom, 1)
    rep.primary_ratio_pct = round(100.0 * rep.primary_citations / denom, 1)

    if mode == "mock":
        rep.live_verified = rep.grounded_in_corpus
    else:
        verified = 0
        with httpx.Client(timeout=10.0, follow_redirects=True) as client:
            for cid, url in list(grounded_urls.items())[:20]:
                try:
                    r = client.head(url)
                    if r.status_code < 400 or r.status_code == 405:
                        verified += 1
                    elif cid.startswith(("arxiv:", "oa:", "gh:")):
                        rg = client.get(url)
                        if rg.status_code < 400:
                            verified += 1
                except Exception:
                    pass
        checked = min(20, len(grounded_urls))
        rep.live_verified = verified if checked > 0 else 0
        denom_live = max(1, checked)
        rep.live_verified_pct = round(100.0 * rep.live_verified / denom_live, 1)

    if mode == "mock":
        rep.live_verified_pct = rep.grounded_pct

    rep.word_count = len(re.findall(r"\b\w+\b", md))
    low_md = md.lower()
    rep.section_completeness = sum(1 for sec in REQUIRED_SECTIONS if sec in low_md)
    rep.tables_count = len(TABLE_SEP_RE.findall(md))
    rep.is_truncated = _detect_truncation(md)

    if bib_path.exists():
        bib_txt = bib_path.read_text(encoding="utf-8")
        rep.bib_entries = len(re.findall(r"^@(?:article|misc)\{", bib_txt, flags=re.MULTILINE))
    if tex_path.exists():
        tex_txt = tex_path.read_text(encoding="utf-8")
        rep.tex_valid = (
            r"\documentclass" in tex_txt
            and r"\begin{document}" in tex_txt
            and r"\end{document}" in tex_txt
        )
        unconv = re.findall(r"\[(?:arxiv|oa|hn|reddit|gh|web):[^\]]+\]", tex_txt)
        tt_cite = re.findall(r"\\texttt\{\\cite\{", tex_txt)
        rep.unconverted_tex_citations = len(unconv) + len(tt_cite)
    return rep
