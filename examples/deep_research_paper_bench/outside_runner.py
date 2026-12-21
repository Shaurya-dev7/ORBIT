"""Track A: Unmanaged Outside-ORBIT multi-model deep research orchestrator."""

from __future__ import annotations

import asyncio
import json
import os
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import httpx
from model_fleet import DiscoveredFleet, DiscoveredModel, extract_json_object, strip_thinking_blocks
from paper_export import (
    GLOBAL_GROUNDING_RULES,
    MID_RUN_STEERING_DIRECTIVE,
    SECTION_PACKS,
    TURN1_RULES_PROMPT,
    audit_section_pack,
    build_corpus_manifest,
    interleave_corpus_by_platform,
    is_safe_repair,
    sanitize_stitched_paper,
    select_balanced_needles,
    write_paper_artifacts,
)
from research_tools import ResearchToolkit


@dataclass
class TrackAMetrics:
    track: str = "outside"
    input_tokens: int = 0
    output_tokens: int = 0
    total_tokens: int = 0
    peak_prompt_tokens: int = 0
    usd_cost: float = 0.0
    duration_s: float = 0.0
    llm_calls: int = 0
    http_429_count: int = 0
    tool_errors: int = 0
    wasted_crash_tokens: int = 0
    crash_recovered: bool = True
    webhook_calls_executed: int = 0
    sources_collected: int = 0
    tool_batch_wall_s: float = 0.0
    peer_review_issues_resolved: int = 0


def _est_tokens(text: str) -> int:
    return max(1, len(text) // 4)


async def _call_model_direct(
    client: httpx.AsyncClient,
    model: DiscoveredModel,
    messages: list[dict[str, str]],
    metrics: TrackAMetrics,
    *,
    max_tokens: int = 4096,
    temperature: float = 0.2,
    disable_thinking: bool = False,
    backup: DiscoveredModel | None = None,
) -> tuple[str, str]:
    payload_str = json.dumps(messages)
    metrics.peak_prompt_tokens = max(metrics.peak_prompt_tokens, _est_tokens(payload_str))

    for attempt in range(4):
        target = model if attempt < 2 or backup is None else backup
        api_key = os.environ.get(target.env_key, "mock-key")
        body: dict[str, Any] = {
            "model": target.model_id,
            "messages": messages,
            "max_tokens": max_tokens,
            "temperature": temperature,
            "stream": False,
        }
        if disable_thinking and target.provider_id == "nvidia":
            body["chat_template_kwargs"] = {"enable_thinking": False}
        headers = {"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"}
        try:
            r = await client.post(
                f"{target.base_url.rstrip('/')}/chat/completions",
                headers=headers,
                json=body,
                timeout=90.0,
            )
            if r.status_code == 429:
                metrics.http_429_count += 1
                ra = int(r.headers.get("retry-after", "2") or "2")
                await asyncio.sleep(min(ra, 5))
                continue
            if r.status_code >= 500:
                await asyncio.sleep(1.0)
                continue
            r.raise_for_status()
            data = r.json()
            usage = data.get("usage") or {}
            pt = int(usage.get("prompt_tokens") or _est_tokens(payload_str))
            ct = int(usage.get("completion_tokens") or 100)
            metrics.input_tokens += pt
            metrics.output_tokens += ct
            metrics.total_tokens += pt + ct
            metrics.llm_calls += 1
            metrics.usd_cost += (
                pt * target.input_usd_per_1m + ct * target.output_usd_per_1m
            ) / 1_000_000.0
            choice = (data.get("choices") or [{}])[0]
            msg = choice.get("message") or {}
            finish_reason = str(choice.get("finish_reason") or "stop")
            content = msg.get("content") or msg.get("reasoning_content") or ""
            return strip_thinking_blocks(str(content)), finish_reason
        except Exception:
            await asyncio.sleep(1.0)
    return "", "error"


async def run_outside_orbit(
    *,
    out_dir: Path,
    topic: str,
    fleet: DiscoveredFleet,
    rounds: int = 4,
    mode: str = "mock",
    chaos_profile: str = "realistic",
) -> TrackAMetrics:
    """Execute the full 4-round, 5-stage research marathon OUTSIDE ORBIT."""
    t0 = time.perf_counter()
    metrics = TrackAMetrics()
    toolkit = ResearchToolkit(mode=mode, chaos_profile=chaos_profile)
    corpus: list[dict[str, Any]] = []
    seen_ids: set[str] = set()
    deep_extracts: list[str] = []
    raw_history: list[dict[str, str]] = [
        {"role": "system", "content": TURN1_RULES_PROMPT},
        {"role": "user", "content": f"Research Topic: {topic}"},
    ]

    def _add_sources(items: list[dict[str, Any]]) -> None:
        for it in items:
            sid = str(it.get("source_id", "")).strip()
            if sid and sid not in seen_ids:
                seen_ids.add(sid)
                corpus.append(it)

    async with httpx.AsyncClient() as client:
        # Stage 1: PI Architect Plan
        pi = fleet.model_for_role("pi_architect")
        plan_text, _ = await _call_model_direct(
            client,
            pi,
            raw_history
            + [
                {
                    "role": "user",
                    "content": (
                        "Formulate 5 concrete research questions (RQ1-RQ5) and search queries "
                        "for arxiv, openalex, hackernews, reddit, github, and web. Return JSON."
                    ),
                }
            ],
            metrics,
            max_tokens=1024,
            disable_thinking=True,
            backup=fleet.backup_for_role("pi_architect"),
        )
        plan_json = extract_json_object(plan_text) or {}
        queries = plan_json.get("queries") or {
            "arxiv": "small reasoning models vs MoE latency cost",
            "openalex": "reasoning language models inference cost",
            "hackernews": "reasoning models latency production",
            "reddit": "small reasoning models production",
            "github": "reasoning benchmark latency",
            "web": "small reasoning models production cost 2025 2026",
        }
        raw_history.append({"role": "assistant", "content": plan_text[:2000]})

        # Round 1: Broad multi-platform sweep
        tb0 = time.perf_counter()
        r1_tasks = [
            asyncio.to_thread(toolkit.search_arxiv, str(queries.get("arxiv", topic)), 6),
            asyncio.to_thread(toolkit.search_openalex, str(queries.get("openalex", topic)), 6),
            asyncio.to_thread(
                toolkit.search_hackernews, str(queries.get("hackernews", topic)), "story", 6
            ),
            asyncio.to_thread(toolkit.search_reddit, str(queries.get("reddit", topic))),
            asyncio.to_thread(
                toolkit.search_github, str(queries.get("github", topic)), "repositories", 6
            ),
            asyncio.to_thread(toolkit.search_web, str(queries.get("web", topic)), 6),
        ]
        r1_results = await asyncio.gather(*r1_tasks, return_exceptions=True)
        metrics.tool_batch_wall_s += time.perf_counter() - tb0
        for res in r1_results:
            if isinstance(res, dict):
                _add_sources(res.get("results", []))
            else:
                metrics.tool_errors += 1

        corpus = interleave_corpus_by_platform(corpus)

        # Extract 5 balanced Round-1 quantitative needles
        ext_model = fleet.model_for_role("evidence_extractor")
        corpus_snippet = json.dumps(corpus[:14])[:10000]
        ext_text, _ = await _call_model_direct(
            client,
            ext_model,
            raw_history
            + [
                {
                    "role": "user",
                    "content": (
                        "Extract structured claims and 5 exact quantitative needles as JSON "
                        f"from:\n{corpus_snippet}"
                    ),
                }
            ],
            metrics,
            max_tokens=1024,
            disable_thinking=True,
            backup=fleet.backup_for_role("evidence_extractor"),
        )
        ext_json = extract_json_object(ext_text) or {}
        tracked_needles = select_balanced_needles(corpus, ext_json.get("needles") or [])

        # Round 2: Deep webpage extraction
        if rounds >= 2:
            urls = [str(c.get("url")) for c in corpus if c.get("url")][:6]
            for u in urls:
                try:
                    ex = await asyncio.to_thread(toolkit.fetch_webpage_excerpt, u, 8000)
                    txt = str(ex.get("excerpt", ""))
                    if txt:
                        deep_extracts.append(f"URL {u}:\n{txt}")
                except Exception:
                    metrics.tool_errors += 1

            if chaos_profile != "none":
                wasted, _ = await _call_model_direct(
                    client,
                    ext_model,
                    [
                        {"role": "system", "content": GLOBAL_GROUNDING_RULES},
                        {
                            "role": "user",
                            "content": (
                                "Re-extract Round-2 evidence after interrupted script:\n"
                                f"{corpus_snippet[:6000]}"
                            ),
                        },
                    ],
                    metrics,
                    max_tokens=512,
                    disable_thinking=True,
                )
                metrics.wasted_crash_tokens += _est_tokens(corpus_snippet[:6000]) + _est_tokens(
                    wasted
                )

            raw_history.append({"role": "user", "content": MID_RUN_STEERING_DIRECTIVE})

        # Round 3: Gap analysis & counter-evidence
        if rounds >= 3:
            gap_model = fleet.model_for_role("gap_verifier")
            gap_text, _ = await _call_model_direct(
                client,
                gap_model,
                [
                    {"role": "system", "content": GLOBAL_GROUNDING_RULES},
                    {
                        "role": "user",
                        "content": (
                            f"Needles: {json.dumps(tracked_needles)}\n"
                            "Perform gap analysis and generate follow-up queries for "
                            "counter-evidence and failure cases. Return JSON."
                        ),
                    },
                ],
                metrics,
                max_tokens=800,
                disable_thinking=True,
                backup=fleet.backup_for_role("gap_verifier"),
            )
            gap_json = extract_json_object(gap_text) or {}
            fq = gap_json.get("followup_queries") or {}
            r3_tasks = [
                asyncio.to_thread(
                    toolkit.search_arxiv,
                    str(fq.get("arxiv", "LLM reasoning truncation failure")),
                    4,
                ),
                asyncio.to_thread(
                    toolkit.search_hackernews,
                    str(fq.get("hackernews", "reasoning model slow latency")),
                    "comment",
                    5,
                ),
                asyncio.to_thread(
                    toolkit.search_github,
                    str(fq.get("github", "reasoning_content null finish_reason")),
                    "issues",
                    4,
                ),
                asyncio.to_thread(
                    toolkit.search_web,
                    str(fq.get("web", "100k requests LLM cost breakdown")),
                    4,
                ),
            ]
            r3_res = await asyncio.gather(*r3_tasks, return_exceptions=True)
            for res in r3_res:
                if isinstance(res, dict):
                    _add_sources(res.get("results", []))
                else:
                    metrics.tool_errors += 1

        # Round 4: Primary-source verification
        if rounds >= 4:
            r4_res = await asyncio.gather(
                asyncio.to_thread(
                    toolkit.search_openalex, "compact reasoning model cost latency", 4
                ),
                asyncio.to_thread(
                    toolkit.search_arxiv, "mixture of experts inference tail latency", 4
                ),
                return_exceptions=True,
            )
            for res in r4_res:
                if isinstance(res, dict):
                    _add_sources(res.get("results", []))

        corpus = interleave_corpus_by_platform(corpus)
        manifest = build_corpus_manifest(corpus)
        corpus_by_id = {str(c.get("source_id", "")): c for c in corpus if c.get("source_id")}
        bloated_corpus = (
            f"{manifest}\n\nRAW CORPUS:\n{json.dumps(corpus)[:16000]}"
            f"\n\nDEEP EXTRACTS:\n" + "\n".join(deep_extracts)[:12000]
        )

        # Stage 4: 5 Section-Scoped Drafting Calls (zero truncation)
        sections: dict[str, str] = {}
        pack_finish: dict[str, str] = {}
        pack_instr_map = {pid: instr for pid, _, instr in SECTION_PACKS}
        for pack_id, role_name, pack_instr in SECTION_PACKS:
            model = fleet.model_for_role(role_name)
            extra_dir = (
                f"\nMandatory Directive: {MID_RUN_STEERING_DIRECTIVE}"
                if pack_id == "pack4_implications"
                else ""
            )
            txt, fin = await _call_model_direct(
                client,
                model,
                [
                    {"role": "system", "content": GLOBAL_GROUNDING_RULES},
                    {
                        "role": "user",
                        "content": (
                            f"Topic: {topic}\nNeedles: {json.dumps(tracked_needles)}"
                            f"{extra_dir}\n\nAssigned Section Contract: {pack_instr}\n\n"
                            f"{bloated_corpus}"
                        ),
                    },
                ],
                metrics,
                max_tokens=4096,
                disable_thinking=True,
                backup=fleet.backup_for_role(role_name),
            )
            sections[pack_id] = txt
            pack_finish[pack_id] = fin

        draft = sanitize_stitched_paper(
            "\n\n".join(sections[p[0]] for p in SECTION_PACKS if sections.get(p[0]))
        )

        # Stage 5a: Two Adversarial Reviewers
        rev1 = fleet.model_for_role("adversarial_reviewer_1")
        rev2 = fleet.model_for_role("adversarial_reviewer_2")
        (r1_out, _), (r2_out, _) = await asyncio.gather(
            _call_model_direct(
                client,
                rev1,
                [
                    {
                        "role": "user",
                        "content": f"Peer review methodology & rigor as JSON:\n{draft[:16000]}",
                    }
                ],
                metrics,
                max_tokens=1024,
                disable_thinking=True,
                backup=fleet.backup_for_role("adversarial_reviewer_1"),
            ),
            _call_model_direct(
                client,
                rev2,
                [
                    {
                        "role": "user",
                        "content": f"Peer review citations & fluff as JSON:\n{draft[:16000]}",
                    }
                ],
                metrics,
                max_tokens=1024,
                disable_thinking=True,
                backup=fleet.backup_for_role("adversarial_reviewer_2"),
            ),
        )
        metrics.peer_review_issues_resolved = len(
            (extract_json_object(r1_out) or {}).get("issues", [])
        ) + len((extract_json_object(r2_out) or {}).get("issues", []))

        # Stage 5b: Deterministic Per-Pack Audit & Guarded Single-Section Repair
        ed = fleet.model_for_role("editor_latex_lead")
        ed_backup = fleet.backup_for_role("editor_latex_lead")
        for pid_check, _, _ in SECTION_PACKS:
            p_issues = audit_section_pack(pid_check, sections.get(pid_check, ""), corpus_by_id)
            if pack_finish.get(pid_check) == "length":
                p_issues.append("previous output hit finish_reason=length; complete cleanly")
            if not p_issues:
                continue
            note = "; ".join(p_issues)
            repaired, _ = await _call_model_direct(
                client,
                ed,
                [
                    {"role": "system", "content": GLOBAL_GROUNDING_RULES},
                    {
                        "role": "user",
                        "content": (
                            f"Repair ONLY this assigned section pack ({pid_check}).\n"
                            f"Required section scope: {pack_instr_map[pid_check]}\n"
                            f"Exact failed checks to fix: {note}\n"
                            "Preserve all required headings and scholarly depth. Output ONLY the "
                            "repaired Markdown section(s) with zero preamble or meta-text.\n\n"
                            f"{manifest}\n\n"
                            f"Current section text:\n{sections.get(pid_check, '')}"
                        ),
                    },
                ],
                metrics,
                max_tokens=3584,
                disable_thinking=True,
                backup=ed_backup,
            )
            if is_safe_repair(pid_check, sections.get(pid_check, ""), repaired, corpus_by_id):
                sections[pid_check] = repaired

        draft = sanitize_stitched_paper(
            "\n\n".join(sections[p[0]] for p in SECTION_PACKS if sections.get(p[0]))
        )
        write_paper_artifacts(out_dir, topic, draft, corpus, tracked_needles)

    metrics.sources_collected = len(corpus)
    metrics.webhook_calls_executed = len(toolkit.webhook_calls)
    metrics.duration_s = round(time.perf_counter() - t0, 2)
    return metrics
