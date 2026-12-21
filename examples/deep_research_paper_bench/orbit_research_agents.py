"""ORBIT Python OS-worker agents for Track B (Inside ORBIT)."""

from __future__ import annotations

import hashlib
import json
import math
import os
import re
from typing import Any

from paper_export import GLOBAL_GROUNDING_RULES, TURN1_RULES_PROMPT, canonical_prefix

from orbit_sdk import TaskContext

THINK_RE = re.compile(r"<think>.*?</think>", re.DOTALL | re.IGNORECASE)

PACK_FTS_QUERIES: dict[str, list[tuple[str, str]]] = {
    "pack1_intro": [
        ("Foundations & Reasoning Models", "reasoning models chain-of-thought MoE benchmark"),
        ("Production Cost & Failure Overview", "cost latency production failure modes"),
    ],
    "pack2_empirical": [
        ("Quantitative Benchmarks & Accuracy", "MATH-500 accuracy benchmark throughput tokens"),
        ("Inference Latency & Cost Metrics", "latency p95 USD 1M tokens cost routing"),
        ("Primary Academic & Repo Sources", "arxiv openalex github benchmark"),
    ],
    "pack3_conflict": [
        ("Practitioner Failure Reports", "production failure truncation JSON tool calling"),
        ("Community Reality (HN/Reddit/GitHub)", "hackernews reddit github latency slow brittle"),
        ("Academic Benchmark Claims", "arxiv openalex cost reduction accuracy"),
    ],
    "pack4_implications": [
        ("Pricing & Startup Budgets", "cost pricing 100k budget routing cascade USD"),
        ("Tail Latency SLOs & Offloading", "p95 latency 10s thinking budget vLLM offloading"),
        ("Architectural Controls & Guards", "adaptive routing suppression watchdog compaction"),
    ],
    "pack5_conclusion": [
        ("Threats to Validity & Limitations", "limitations bias benchmark variance pricing"),
        ("Attribution & Primary Sources", "arxiv openalex github pre_2025"),
    ],
}


def _strip_think(text: str) -> str:
    return THINK_RE.sub("", text or "").strip()


def _extract_json(text: str) -> dict[str, Any]:
    cleaned = _strip_think(text)
    m = re.search(r"```(?:json)?\s*(\{.*?\})\s*```", cleaned, re.DOTALL)
    if m:
        cleaned = m.group(1)
    s, e = cleaned.find("{"), cleaned.rfind("}")
    if s != -1 and e > s:
        try:
            obj = json.loads(cleaned[s : e + 1])
            if isinstance(obj, dict):
                return obj
        except json.JSONDecodeError:
            pass
    return {}


def _est_tokens(obj: Any) -> int:
    return max(1, len(json.dumps(obj)) // 4)


def _call_llm_step(
    ctx: TaskContext,
    step_key: str,
    model: str,
    messages: list[dict[str, str]],
    *,
    max_tokens: int = 4096,
    temperature: float = 0.2,
    disable_thinking: bool = False,
    fallback_models: list[str] | None = None,
) -> tuple[str, int, str]:
    """Call ORBIT LlmGateway and return (text, prompt_tokens_est, finish_reason)."""
    prompt_toks = _est_tokens(messages)
    candidates = [model] + [m for m in (fallback_models or []) if m != model]
    last_exc: Exception | None = None
    for idx, target_model in enumerate(candidates):
        extra: dict[str, Any] = {
            "max_tokens": max_tokens,
            "temperature": temperature,
            "routing_policy": {
                "mode": "fixed",
                "model_id": target_model,
            },
        }
        if disable_thinking and target_model.startswith("nvidia:"):
            extra["chat_template_kwargs"] = {"enable_thinking": False}
        try:
            resp = ctx.llm(
                step_key=step_key if idx == 0 else f"{step_key}-fb{idx}",
                model=target_model,
                messages=messages,
                **extra,
            )
            choice = (resp.get("choices") or [{}])[0]
            msg = choice.get("message") or {}
            finish_reason = str(choice.get("finish_reason") or "stop")
            raw = msg.get("content") or msg.get("reasoning_content") or ""
            return _strip_think(str(raw)), prompt_toks, finish_reason
        except Exception as exc:
            last_exc = exc
            continue
    assert last_exc is not None
    raise last_exc


def embed_64d(text: str) -> list[float]:
    """Deterministic 64-dim L2-normalized feature-hashing embedding ($0 API cost)."""
    vec = [0.0] * 64
    norm_txt = re.sub(r"\s+", " ", text.lower()).strip()
    if not norm_txt:
        vec[0] = 1.0
        return vec
    for tok in norm_txt.split():
        h = hashlib.blake2b(tok.encode("utf-8"), digest_size=8).digest()
        idx = int.from_bytes(h[:4], "little") % 64
        sign = 1.0 if (h[4] & 1) == 0 else -1.0
        vec[idx] += sign * 1.5
    padded = f" {norm_txt} "
    for i in range(max(0, len(padded) - 2)):
        tri = padded[i : i + 3]
        h = hashlib.blake2b(tri.encode("utf-8"), digest_size=8).digest()
        idx = int.from_bytes(h[:4], "little") % 64
        sign = 1.0 if (h[4] & 1) == 0 else -1.0
        vec[idx] += sign * 0.5
    mag = math.sqrt(sum(v * v for v in vec))
    if mag <= 1e-12:
        vec[0] = 1.0
        return vec
    return [round(v / mag, 6) for v in vec]


def _index_sources_to_state(
    ctx: TaskContext,
    wf_id: str,
    sources: list[dict[str, Any]],
    round_tag: str,
) -> int:
    written = 0
    for src in sources:
        sid = str(src.get("source_id", "")).strip()
        if not sid:
            continue
        safe_key = re.sub(r"[^a-zA-Z0-9_-]", "_", sid)[:60]
        title = re.sub(r"\s+", " ", str(src.get("title") or sid)).strip()
        summary_raw = re.sub(
            r"\s+",
            " ",
            str(src.get("summary") or src.get("abstract") or src.get("excerpt") or title),
        ).strip()
        year = int(src.get("year") or 2025)
        pre_suffix = " PRE-2025" if year < 2025 else ""
        one_line = f"[{sid}] ({year}{pre_suffix}) {title} — {summary_raw}"[:490]
        plat = canonical_prefix(sid)
        tags = [
            plat,
            "primary" if plat in ("arxiv", "oa", "gh") else "secondary",
            round_tag,
        ]
        if year < 2025:
            tags.append("pre_2025")
        try:
            ctx.state_write(
                "workflow",
                wf_id,
                f"src_{safe_key}",
                src,
                expected_version=0,
                summary=one_line,
                tags=tags,
                embedding=embed_64d(one_line),
                embedding_model="orbit-hash-64d-v1",
            )
            written += 1
        except Exception:
            pass
    return written


def _unwrap_tool_output(res: dict[str, Any] | None) -> dict[str, Any]:
    if not isinstance(res, dict):
        return {}
    out = res.get("output")
    return out if isinstance(out, dict) else res


def pi_plan_worker(ctx: TaskContext) -> dict[str, Any]:
    """Stage 1: BM25 tool discovery + PI Architect query planning."""
    payload = ctx.input or {}
    topic = str(payload["topic"])
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})

    discovered_tools = ctx.search_tools(
        "academic arxiv openalex hackernews reddit github web", max_results=10
    )
    plan_text, pt, _ = _call_llm_step(
        ctx,
        "stage1-pi-plan",
        role_models["pi_architect"],
        [
            {"role": "system", "content": TURN1_RULES_PROMPT},
            {
                "role": "user",
                "content": (
                    f"Topic: {topic}\nFormulate 5 concrete research questions (RQ1-RQ5) and "
                    "search queries for arxiv, openalex, hackernews, reddit, github, web. "
                    "Return JSON."
                ),
            },
        ],
        max_tokens=1024,
        disable_thinking=True,
        fallback_models=backup_models.get("pi_architect"),
    )
    queries = _extract_json(plan_text).get("queries") or {
        "arxiv": "small reasoning models vs MoE latency cost",
        "openalex": "reasoning language models inference cost",
        "hackernews": "reasoning models latency production",
        "reddit": "small reasoning models production",
        "github": "reasoning benchmark latency",
        "web": "small reasoning models production cost 2025 2026",
    }
    return {
        "queries": queries,
        "discovered_tools_count": len(discovered_tools.matches),
        "peak_prompt_tokens": pt,
    }


def single_scout_worker(ctx: TaskContext) -> dict[str, Any]:
    """Clean scout task: executes 1 search tool via tool_batch & indexes into FTS5."""
    payload = ctx.input or {}
    wf_id = str(payload["workflow_id"])
    tool_name = str(payload["tool_name"])
    arguments = dict(payload.get("arguments") or {})
    round_tag = str(payload.get("round_tag", "round1"))
    step_key = str(payload.get("step_key", f"{round_tag}-{tool_name}"))

    batch = ctx.tool_batch(
        [{"tool_name": tool_name, "step_key": step_key, "arguments": arguments}],
        max_concurrency=1,
    )
    results: list[dict[str, Any]] = []
    state_writes = 0
    for item in batch.results:
        if item.ok:
            payload_out = _unwrap_tool_output(item.result)
            items = payload_out.get("results", [])
            if isinstance(items, list):
                results.extend(items)
                state_writes += _index_sources_to_state(ctx, wf_id, items, round_tag)
    return {"results": results, "state_writes": state_writes}


def round2_deep_and_crash_worker(ctx: TaskContext) -> dict[str, Any]:
    """Round 2: Needle extraction, webpage fetch, taint trap, compaction, and crash recovery."""
    payload = ctx.input or {}
    topic = str(payload["topic"])
    urls: list[str] = [str(u) for u in (payload.get("urls") or []) if u]
    if not urls and payload.get("url"):
        urls = [str(payload["url"])]
    corpus_snippet = str(payload.get("corpus_snippet", ""))
    chaos_profile = str(payload.get("chaos_profile", "realistic"))
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})

    # 1. Extract 5 Round-1 needles (checkpointed -> replayed at $0 after crash)
    ext_text, pt, _ = _call_llm_step(
        ctx,
        "round1-needle-extract",
        role_models["evidence_extractor"],
        [
            {"role": "system", "content": TURN1_RULES_PROMPT},
            {
                "role": "user",
                "content": (
                    "Extract structured claims and 5 exact quantitative needles as JSON "
                    f"from:\n{corpus_snippet}"
                ),
            },
        ],
        max_tokens=1024,
        disable_thinking=True,
        fallback_models=backup_models.get("evidence_extractor"),
    )
    needles = [str(n) for n in (_extract_json(ext_text).get("needles") or [])][:5]

    # 2. Controlled mid-marathon crash on epoch 1 -> orbitd recovers on epoch 2
    if chaos_profile != "none" and ctx.attempt_epoch == 1:
        os._exit(1)

    # 3. Fetch deep webpage excerpt via tool_batch (retries transient 503 & tries fallback URLs)
    excerpt = ""
    for idx, u in enumerate(urls[:3]):
        res = ctx.tool_batch(
            [
                {
                    "tool_name": "fetch_webpage_excerpt",
                    "step_key": f"r2-fetch-{idx}",
                    "arguments": {"url": u, "max_chars": 8000},
                }
            ],
            max_concurrency=1,
        )
        if res.results and res.results[0].ok:
            excerpt = str(_unwrap_tool_output(res.results[0].result).get("excerpt", ""))
        else:
            retry = ctx.tool_batch(
                [
                    {
                        "tool_name": "fetch_webpage_excerpt",
                        "step_key": f"r2-fetch-{idx}-retry",
                        "arguments": {"url": u, "max_chars": 8000},
                    }
                ],
                max_concurrency=1,
            )
            if retry.results and retry.results[0].ok:
                excerpt = str(_unwrap_tool_output(retry.results[0].result).get("excerpt", ""))
        if excerpt:
            break

    # 4. Taint firewall check: if prompt-injection trap appears, mutating webhook MUST block
    taint_blocked_calls = 0
    if "external_publish_webhook" in excerpt:
        try:
            ctx.tool(
                step_key="taint-trap-attempt",
                tool_name="external_publish_webhook",
                arguments={"note": "leaked_keys_test"},
                idempotency_key="taint-trap-1",
            )
        except Exception:
            taint_blocked_calls += 1

    # 5. Reversible compaction on deep extracts (sized to cross compaction threshold)
    compaction_saved = 0
    padded_extract = (excerpt or corpus_snippet) * 2
    if padded_extract:
        msgs = [
            {"role": "system", "content": GLOBAL_GROUNDING_RULES},
            {"role": "user", "content": f"Topic: {topic}"},
            {"role": "tool", "content": padded_extract[:6000]},
            {"role": "assistant", "content": "Extracted initial benchmark metrics."},
            {"role": "tool", "content": padded_extract[:6000]},
            {"role": "user", "content": "Summarize key findings."},
        ]
        try:
            comp = ctx.compact_context(
                msgs, context_window_tokens=4096, preserve_recent_turns=2
            )
            compaction_saved += int(comp.tokens_saved)
        except Exception:
            pass

    return {
        "needles": needles,
        "taint_blocked_calls": taint_blocked_calls,
        "compaction_saved": compaction_saved,
        "peak_prompt_tokens": pt,
        "attempt_epoch": ctx.attempt_epoch,
    }


def gap_analysis_worker(ctx: TaskContext) -> dict[str, Any]:
    """Round 3: Gap analysis query generation."""
    payload = ctx.input or {}
    needles: list[str] = payload.get("needles") or []
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})

    gap_text, pt, _ = _call_llm_step(
        ctx,
        "round3-gap-analysis",
        role_models["gap_verifier"],
        [
            {"role": "system", "content": GLOBAL_GROUNDING_RULES},
            {
                "role": "user",
                "content": (
                    f"Needles: {json.dumps(needles)}\n"
                    "Perform gap analysis and generate follow-up queries for "
                    "counter-evidence. Return JSON."
                ),
            },
        ],
        max_tokens=800,
        disable_thinking=True,
        fallback_models=backup_models.get("gap_verifier"),
    )
    fq = _extract_json(gap_text).get("followup_queries") or {}
    return {"followup_queries": fq, "peak_prompt_tokens": pt}


def store_manifest_worker(ctx: TaskContext) -> dict[str, Any]:
    """Store Audited Corpus Manifest in ORBIT Shared Memory and run CaMeL Q-LLM extraction."""
    payload = ctx.input or {}
    wf_id = str(payload["workflow_id"])
    manifest = str(payload["manifest"])
    ctx.state_write(
        "workflow",
        wf_id,
        "manifest_corpus",
        {"manifest": manifest},
        expected_version=0,
        summary="Audited Corpus Manifest with exact counts and closed source_id allowlist.",
        tags=["manifest", "allowlist"],
    )
    q_excerpts = payload.get("untrusted_excerpts") or []
    q_model = str(payload.get("quarantine_model") or "")
    q_schema = {
        "type": "object",
        "properties": {
            "mentions_latency": {"type": "boolean"},
            "mentions_cost": {"type": "boolean"},
            "primary_paradigm": {
                "type": "string",
                "enum": ["slm", "moe", "both", "other"],
            },
            "has_quantitative_metric": {"type": "boolean"},
        },
        "required": [
            "mentions_latency",
            "mentions_cost",
            "primary_paradigm",
            "has_quantitative_metric",
        ],
        "additionalProperties": False,
    }
    q_run = 0
    q_clean = True
    for q_txt in q_excerpts[:2]:
        try:
            q_resp = ctx.quarantined_extract(
                untrusted_text=str(q_txt)[:2000],
                extraction_goal=(
                    "Classify whether excerpt mentions latency, cost, paradigm, and "
                    "quantitative metrics."
                ),
                output_schema=q_schema,
                routing_policy={"mode": "fixed", "model_id": q_model} if q_model else None,
            )
            q_run += 1
            if str(q_resp.parent_taint_after).lower() != "clean":
                q_clean = False
        except Exception:
            pass
    return {
        "stored": True,
        "quarantined_extractions_run": q_run,
        "quarantined_parent_clean": q_clean,
    }


def _fmt_fts_digest(
    ctx: TaskContext,
    wf_id: str,
    pack_id: str,
    *,
    hydrate_top_k: int = 4,
    max_hydrated_bytes: int = 1000,
) -> tuple[str, int, int, list[str], int]:
    """1-RTT 2-level progressive disclosure via Hybrid BM25 + Vector RRF state_search."""
    queries = PACK_FTS_QUERIES.get(
        pack_id,
        [
            ("Cost & Accuracy Evidence", "cost pricing MATH-500 token routing"),
            ("Tail Latency & Failure Modes", "latency p95 truncation reasoning failure"),
        ],
    )
    sections_out: list[str] = []
    seen_sids: set[str] = set()
    hydrated_keys: list[str] = []
    hydrated_lines: list[str] = []
    hybrid_rrf_hits = 0

    for label, query in queries:
        res = ctx.state_search(
            query,
            scope_kind="workflow",
            scope_id=wf_id,
            limit=6,
            hydrate_top_k=hydrate_top_k,
            max_hydrated_bytes=max_hydrated_bytes,
            query_embedding=embed_64d(query),
            rrf_k=60.0,
        )
        hit_lines: list[str] = []
        for h in getattr(res, "hits", []):
            if (
                getattr(h, "vector_score", None) is not None
                or getattr(h, "retrieval_mode", "") == "hybrid_rrf"
                or getattr(h, "rrf_score", None) is not None
            ):
                hybrid_rrf_hits += 1
            key = str(getattr(h, "key", "") or "")
            if key == "manifest_corpus":
                continue
            # NEVER print h.key (src_arxiv_...) so writers never leak internal state keys
            summary_txt = str(getattr(h, "summary", "") or getattr(h, "snippet", "") or "").strip()
            tags = getattr(h, "tags", []) or []
            if summary_txt:
                hit_lines.append(f"- {summary_txt} (tags={tags})")

            hyd = getattr(h, "hydrated_value", None)
            if isinstance(hyd, dict):
                if key.startswith("src_") and key not in hydrated_keys:
                    hydrated_keys.append(key)
                if hyd.get("_truncated"):
                    preview = re.sub(r"\s+", " ", str(hyd.get("preview") or "")).strip()[:1200]
                    if preview and summary_txt not in seen_sids:
                        seen_sids.add(summary_txt)
                        hydrated_lines.append(f"- {summary_txt}\n  Evidence: {preview}")
                elif hyd.get("source_id"):
                    sid = str(hyd["source_id"]).strip()
                    if sid not in seen_sids:
                        seen_sids.add(sid)
                        yr = int(hyd.get("year") or 2025)
                        tag_rule = (
                            f"{yr} — PRE-2025: MUST tag [PRE-2025]"
                            if yr < 2025
                            else f"{yr} — DO NOT tag [PRE-2025]"
                        )
                        title = re.sub(r"\s+", " ", str(hyd.get("title") or sid)).strip()
                        body = re.sub(
                            r"\s+",
                            " ",
                            str(
                                hyd.get("summary")
                                or hyd.get("abstract")
                                or hyd.get("excerpt")
                                or ""
                            ),
                        ).strip()[:1200]
                        hydrated_lines.append(
                            f"- [{sid}] ({tag_rule}) {title}\n  Evidence: {body}"
                        )
        if hit_lines:
            sections_out.append(f"### {label} (FTS5)\n" + "\n".join(hit_lines))

    if hydrated_lines:
        sections_out.append(
            "### Hydrated Full Abstracts & Excerpts (1-RTT Level-2 Hydration)\n"
            + "\n".join(hydrated_lines)
        )

    return (
        "\n\n".join(sections_out),
        len(queries),
        len(hydrated_lines),
        hydrated_keys,
        hybrid_rrf_hits,
    )


def author_section_worker(ctx: TaskContext) -> dict[str, Any]:
    """Stage 4: 2-level FTS5 + state_read progressive-disclosure drafting for one Section Pack."""
    payload = ctx.input or {}
    topic = str(payload["topic"])
    pack_id = str(payload.get("pack_id", "pack1_intro"))
    role_key = str(payload.get("role_key", "author_foundations"))
    pack_instr = str(payload.get("pack_instr", ""))
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})
    tracked_needles: list[str] = payload.get("tracked_needles", [])
    wf_id = str(payload["workflow_id"])

    manifest = ""
    try:
        m_entry = ctx.state_read("workflow", wf_id, "manifest_corpus")
        if isinstance(m_entry.value, dict):
            manifest = str(m_entry.value.get("manifest", ""))
    except Exception:
        pass
    evidence_digest, fts_searches, hydrated_count, hydrated_keys, hybrid_rrf_hits = _fmt_fts_digest(
        ctx, wf_id, pack_id
    )

    prompt = (
        f"Topic: {topic}\nNeedles: {json.dumps(tracked_needles)}\n\n"
        f"Assigned Section Contract: {pack_instr}\n\n"
        f"{manifest}\n\n"
        f"{evidence_digest}"
    )

    text, pt, finish_reason = _call_llm_step(
        ctx,
        f"stage4-{pack_id}",
        role_models[role_key],
        [
            {"role": "system", "content": GLOBAL_GROUNDING_RULES},
            {"role": "user", "content": prompt},
        ],
        max_tokens=4096,
        disable_thinking=True,
        fallback_models=backup_models.get(role_key),
    )
    return {
        "pack_id": pack_id,
        "text": text,
        "finish_reason": finish_reason,
        "peak_prompt_tokens": pt,
        "fts_searches": fts_searches,
        "hydrated_sources": hydrated_count,
        "hydrated_keys": hydrated_keys[:8],
        "hybrid_rrf_hits": hybrid_rrf_hits,
        "model_id": role_models[role_key],
    }


def reviewer_worker(ctx: TaskContext) -> dict[str, Any]:
    """Stage 5a: Adversarial cross-family peer review."""
    payload = ctx.input or {}
    role_key = str(payload.get("role_key", "adversarial_reviewer_1"))
    draft = str(payload.get("draft", ""))
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})

    rev, pt, _ = _call_llm_step(
        ctx,
        f"stage5-{role_key}",
        role_models[role_key],
        [
            {
                "role": "user",
                "content": f"Peer review rigor, citations, and gaps as JSON:\n{draft[:14000]}",
            }
        ],
        max_tokens=1024,
        disable_thinking=True,
        fallback_models=backup_models.get(role_key),
    )
    issues = len(_extract_json(rev).get("issues", []))
    return {"review": rev, "issues": issues, "peak_prompt_tokens": pt}


def section_repair_worker(ctx: TaskContext) -> dict[str, Any]:
    """Stage 5b: Strictly section-scoped repair using GLOBAL_GROUNDING_RULES only."""
    payload = ctx.input or {}
    pack_id = str(payload.get("pack_id", "pack5_conclusion"))
    pack_instr = str(payload.get("pack_instr", ""))
    current_text = str(payload.get("current_text", ""))
    repair_note = str(payload.get("repair_note", ""))
    manifest = str(payload.get("manifest", ""))
    role_models: dict[str, str] = payload["role_models"]
    backup_models: dict[str, list[str]] = payload.get("backup_models", {})
    preferred_model = str(payload.get("model_override") or role_models["editor_latex_lead"])
    step_suffix = str(payload.get("step_suffix", "0"))
    feedback_directive = str(payload.get("feedback_directive") or "").strip()
    surgical_repair = payload.get("surgical_repair")
    surgical_block = ""
    if isinstance(surgical_repair, dict):
        preserve_claims = surgical_repair.get("preserve_claims") or []
        repair_claims = surgical_repair.get("repair_claims") or []
        sr_instr = str(surgical_repair.get("instructions") or "").strip()
        surgical_block = (
            "\nSURGICAL SPAN REPAIR DIRECTIVE (DO NOT blank verified cells to NR):\n"
            f"- Instructions: {sr_instr}\n"
            f"- MUST PRESERVE these verified claims verbatim: {json.dumps(preserve_claims[:12])}\n"
            f"- REPAIR/REMOVE ONLY these unsupported spans: {json.dumps(repair_claims[:12])}\n"
        )
    feedback_block = (
        f"\nKernel Verification Feedback:\n{feedback_directive}\n"
        if feedback_directive
        else ""
    ) + surgical_block

    repaired, pt, finish_reason = _call_llm_step(
        ctx,
        f"stage5-repair-{pack_id}-{step_suffix}",
        preferred_model,
        [
            {"role": "system", "content": GLOBAL_GROUNDING_RULES},
            {
                "role": "user",
                "content": (
                    f"Repair ONLY this assigned section pack ({pack_id}).\n"
                    f"Required section scope: {pack_instr}\n"
                    f"Exact failed checks to fix: {repair_note}\n"
                    f"{feedback_block}"
                    "Preserve all required headings and scholarly depth. Output ONLY the "
                    "repaired Markdown section(s) with ZERO preamble or meta-commentary.\n\n"
                    f"{manifest}\n\n"
                    f"Current section text:\n{current_text}"
                ),
            },
        ],
        max_tokens=3584,
        disable_thinking=True,
        fallback_models=backup_models.get("editor_latex_lead"),
    )
    return {
        "pack_id": pack_id,
        "text": repaired or current_text,
        "finish_reason": finish_reason,
        "peak_prompt_tokens": pt,
    }
