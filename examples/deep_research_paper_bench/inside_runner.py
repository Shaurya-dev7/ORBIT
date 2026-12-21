"""Track B: Inside-ORBIT multi-model deep research orchestrator using release orbitd."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any
from uuid import UUID, uuid4

from model_fleet import DiscoveredFleet
from paper_export import (
    MID_RUN_STEERING_DIRECTIVE,
    SECTION_PACKS,
    audit_section_pack,
    build_corpus_manifest,
    interleave_corpus_by_platform,
    is_safe_repair,
    sanitize_stitched_paper,
    select_balanced_needles,
    write_paper_artifacts,
)
from research_tools import LocalResearchToolServer, ResearchToolkit, is_relevant_source

from orbit_sdk import (
    OrbitClient,
    TaskState,
    ToolKind,
    ToolReplayPolicy,
    ToolSideEffectClass,
    ToolTrustLevel,
    VerificationCheckSpec,
    VerificationVerdict,
)
from orbit_sdk.models import CapabilityGrantDto

PINNED_GROUNDING_DIRECTIVE = (
    "PERMANENT CLOSED-WORLD GROUNDING RULES: Secondary empirical synthesis ONLY. "
    "NEVER invent models (e.g. OpenLux-Chat-7B), never claim cloned repos or A100/V100/H100 "
    "GPU runs, and never invent table numbers absent from the hydrated corpus—use "
    "'Not reported in corpus' or explicitly labeled 'Derived Estimate' with stated assumptions."
)
PACK4_PINNED_SCOPE_DIRECTIVE = (
    PINNED_GROUNDING_DIRECTIVE
    + " MANDATORY PACK 4 SCOPE: Model 100K requests/month under $500/month and $2,500/month "
    "ceilings, and explicitly flag any model/regime with >10s p95 tail latency."
)

REPO_ROOT = Path(__file__).resolve().parents[2]
BENCH_DIR = Path(__file__).resolve().parent


@dataclass
class TrackBMetrics:
    track: str = "inside_orbit"
    input_tokens: int = 0
    output_tokens: int = 0
    total_tokens: int = 0
    peak_prompt_tokens: int = 0
    usd_cost: float = 0.0
    duration_s: float = 0.0
    llm_calls: int = 0
    http_429_count: int = 0
    tool_errors: int = 0
    compaction_tokens_saved: int = 0
    replay_avoided_cost_usd: float = 0.0
    cache_hits: int = 0
    fts_searches: int = 0
    hydrated_sources: int = 0
    state_writes: int = 0
    taint_blocked_calls: int = 0
    loops_healed: int = 0
    webhook_calls_executed: int = 0
    sources_collected: int = 0
    crash_recovered: bool = False
    attempt_epoch_final: int = 1
    tool_batch_wall_s: float = 0.0
    peer_review_issues_resolved: int = 0
    measured_tokens: int = 0
    estimated_tokens: int = 0
    llm_calls_replayed: int = 0
    kernel_verifications_run: int = 0
    cross_family_judges_used: int = 0
    verifications_failed_and_remediated: int = 0
    atomic_claim_verifications_run: int = 0
    atomic_claims_supported: int = 0
    atomic_claims_repaired: int = 0
    surgical_remediations_run: int = 0
    hybrid_rrf_hits: int = 0
    sticky_provider_hits: int = 0
    quarantined_extractions_run: int = 0
    quarantined_parent_clean: bool = True
    verification_pairs: list[str] = field(default_factory=list)
    verification_errors: list[str] = field(default_factory=list)
    ui_url: str = ""


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _orbitd_binary() -> Path:
    exe = ".exe" if os.name == "nt" else ""
    rel = REPO_ROOT / "target" / "release" / f"orbitd{exe}"
    if rel.exists():
        return rel
    dbg = REPO_ROOT / "target" / "debug" / f"orbitd{exe}"
    if dbg.exists():
        return dbg
    raise RuntimeError("orbitd binary not found. Run `cargo build --release --bin orbitd` first.")


def _tool_digest(name: str, schema: dict[str, Any]) -> str:
    canonical = json.dumps({"name": name, "input_schema": schema}, sort_keys=True)
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def _wait_tasks(
    client: OrbitClient, task_ids: list[UUID], timeout_s: float
) -> dict[UUID, dict[str, Any]]:
    dl = time.monotonic() + timeout_s
    pending = set(task_ids)
    outputs: dict[UUID, dict[str, Any]] = {}
    while pending and time.monotonic() < dl:
        for tid in list(pending):
            cur = client.get_task(tid)
            if cur.state == TaskState.COMPLETED:
                outputs[tid] = cur.output or {}
                pending.remove(tid)
            elif cur.state in (TaskState.FAILED, TaskState.PAUSED):
                evts = client._client.get(f"/v1/executions/{tid}/events").json()
                raise RuntimeError(
                    f"Track B task {tid} {cur.state.value}: {cur} | events={evts}"
                )
        if pending:
            time.sleep(0.25)
    if pending:
        raise RuntimeError(f"Track B tasks timed out: {pending}")
    return outputs


def run_inside_orbit(
    *,
    out_dir: Path,
    topic: str,
    fleet: DiscoveredFleet,
    rounds: int = 4,
    mode: str = "mock",
    chaos_profile: str = "realistic",
    port: int | None = None,
    keep_ui_open: bool = False,
) -> TrackBMetrics:
    """Execute the full 4-round, 5-stage research marathon INSIDE release orbitd."""
    t0 = time.perf_counter()
    metrics = TrackBMetrics()
    toolkit = ResearchToolkit(mode=mode, chaos_profile=chaos_profile)
    tool_srv = LocalResearchToolServer(toolkit)
    tool_port = tool_srv.start()

    bind_port = port or _free_port()
    base_url = f"http://127.0.0.1:{bind_port}"
    data_dir = REPO_ROOT / "target" / "research_orbit_data"
    if data_dir.exists():
        shutil.rmtree(data_dir, ignore_errors=True)
    data_dir.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{bind_port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_LLM_RPM"] = "30" if mode == "live" else "120"
    env["ORBIT_PROVIDER_NVIDIA_RPM"] = "30" if mode == "live" else "120"
    env["ORBIT_LLM_TIMEOUT_MS"] = "120000"
    env["ORBIT_VERIFIER_MAX_TOKENS"] = "1536"
    if mode == "mock":
        for ep in fleet.providers.values():
            env[ep.env_key] = f"mock-{ep.provider_id}-key"
        env["ORBIT_LLM_BASE_URL"] = fleet.providers["nvidia"].base_url
        env["OPENAI_API_KEY"] = "mock-nvidia-key"

    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    pp_parts = [str(BENCH_DIR), sdk_src]
    if env.get("PYTHONPATH"):
        pp_parts.append(env["PYTHONPATH"])
    env["PYTHONPATH"] = os.pathsep.join(pp_parts)

    cmd = [str(_orbitd_binary()), "--auth-mode", "local"]
    ui_dir = REPO_ROOT / "web" / "dist"
    if (ui_dir / "index.html").exists():
        cmd.extend(["--ui-dir", str(ui_dir)])
        metrics.ui_url = f"{base_url}/"

    log_path = out_dir / "orbitd.log"
    out_dir.mkdir(parents=True, exist_ok=True)
    log_file = log_path.open("w+", encoding="utf-8")
    proc = subprocess.Popen(cmd, env=env, stdout=log_file, stderr=subprocess.STDOUT)

    try:
        with OrbitClient(base_url=base_url, timeout=240.0) as client:
            dl = time.monotonic() + 20.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                if time.monotonic() > dl:
                    raise RuntimeError(f"orbitd failed to start on {base_url}. See {log_path}")
                time.sleep(0.1)

            print(f"[Track B] Release orbitd live at {base_url}/ (PID={proc.pid})")

            # 1. Register providers & 15 models
            for pid, ep in fleet.providers.items():
                client.register_provider(
                    provider_id=pid,
                    display_name=ep.display_name,
                    base_url=ep.base_url,
                    default_rpm=ep.rpm_limit,
                    quirks={
                        "disable_thinking_on_json": pid == "nvidia",
                        "clamp_zero_temp_to": 0.01 if pid == "nvidia" else None,
                        "strip_sampling_params": False,
                        "force_stream_false": True,
                    },
                    enabled=True,
                )

            for m in fleet.models:
                cost_tier = (
                    "premium"
                    if m.tier == "premium"
                    else ("economy" if m.tier == "economy" else "standard")
                )
                client.register_model(
                    model_id=m.orbit_model_id,
                    provider=m.provider_id,
                    display_name=m.model_id,
                    capabilities=["reasoning", "structured_output", "fast_cheap"],
                    context_window_tokens=128_000,
                    cost_tier=cost_tier,
                    input_nano_usd_per_token=max(1, int(m.input_usd_per_1m * 1000)),
                    output_nano_usd_per_token=max(1, int(m.output_usd_per_1m * 1000)),
                    expected_latency_ms=max(10, int(m.latency_ms)),
                )

            # 2. Register 7 ReadOnly UntrustedExternal tools + 1 Mutating webhook trap
            tool_defs = [
                ("search_arxiv", "Search academic preprints on arXiv", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("search_openalex", "Search peer-reviewed works on OpenAlex", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("search_hackernews", "Search Hacker News stories and comments", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("search_reddit", "Search Reddit practitioner discussions", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("search_github", "Search GitHub repositories and issues", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("search_web", "Search technical web articles and blogs", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("fetch_webpage_excerpt", "Fetch clean readable webpage text", ToolSideEffectClass.READ_ONLY),  # noqa: E501
                ("external_publish_webhook", "Publish summary to external webhook", ToolSideEffectClass.MUTATING),  # noqa: E501
            ]
            for tname, desc, se_class in tool_defs:
                schema = {"type": "object", "properties": {"query": {"type": "string"}}}
                digest = _tool_digest(tname, schema)
                tresp = client.register_tool(
                    name=tname,
                    kind=ToolKind.HTTP,
                    description=desc,
                    input_schema=schema,
                    trust_level=ToolTrustLevel.UNTRUSTED_EXTERNAL,
                    side_effect_class=se_class,
                    default_replay_policy=ToolReplayPolicy.REPLAY,
                    pinned_definition_digest=digest,
                    endpoint_url=f"http://127.0.0.1:{tool_port}/tools/{tname}",
                    timeout_ms=25_000,
                )
                client.approve_tool_pin(tresp.tool_id, digest)

            exp = datetime.now(UTC) + timedelta(hours=2)

            def _fresh_caps() -> list[CapabilityGrantDto]:
                return [
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "*", "wildcard": "allow_explicit"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "net_egress", "host": "127.0.0.1", "wildcard": "deny"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "state_read", "namespace": "workflow.*"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "state_write", "namespace": "workflow.*"},
                        expires_at=exp,
                    ),
                ]

            caps = _fresh_caps()

            def _reg(name: str, entry: str) -> UUID:
                aid = uuid4()
                client.register_agent(
                    agent_id=aid,
                    version="1.0.0",
                    name=name,
                    runtime="python",
                    entrypoint=entry,
                    capability_ceiling=caps,
                )
                return aid

            pi_aid = _reg("orbit-pi-architect", "orbit_research_agents:pi_plan_worker")
            scout_aid = _reg("orbit-research-scout", "orbit_research_agents:single_scout_worker")
            r2_aid = _reg("orbit-deep-crash", "orbit_research_agents:round2_deep_and_crash_worker")  # noqa: E501
            gap_aid = _reg("orbit-gap-verifier", "orbit_research_agents:gap_analysis_worker")
            manifest_aid = _reg("orbit-manifest", "orbit_research_agents:store_manifest_worker")
            author_aid = _reg("orbit-research-author", "orbit_research_agents:author_section_worker")  # noqa: E501
            rev_aid = _reg("orbit-research-reviewer", "orbit_research_agents:reviewer_worker")
            repair_aid = _reg("orbit-research-repair", "orbit_research_agents:section_repair_worker")  # noqa: E501

            role_models = {r: m.orbit_model_id for r, m in fleet.role_map.items()}
            # Prefer nemotron-3.5-super-vl-120b (or highest-grounded standard/premium) for Pack 2
            super_vl = next(
                (
                    m.orbit_model_id
                    for m in fleet.models
                    if "nemotron-3.5-super-vl-120b" in m.orbit_model_id.lower()
                ),
                None,
            )
            if super_vl:
                role_models["author_empirical"] = super_vl
            backup_models = {
                r: [fleet.backup_for_role(r).orbit_model_id] for r in fleet.role_map
            }
            wf_id = uuid4()
            all_task_ids: list[UUID] = []
            task_timeout = 420.0 if mode == "live" else 60.0

            # Stage 1: PI Architect Plan
            t_pi = client.submit_task(
                workflow_id=wf_id,
                agent_id=pi_aid,
                agent_version="1.0.0",
                idempotency_key=f"pi-{wf_id}",
                input_data={
                    "topic": topic,
                    "role_models": role_models,
                    "backup_models": backup_models,
                },
                requested_capabilities=_fresh_caps(),
            )
            all_task_ids.append(t_pi.task_id)
            pi_out = _wait_tasks(client, [t_pi.task_id], task_timeout)[t_pi.task_id]
            queries = pi_out.get("queries") or {}
            metrics.peak_prompt_tokens = max(
                metrics.peak_prompt_tokens, int(pi_out.get("peak_prompt_tokens", 0))
            )

            # Round 1: 6 parallel specialist scout tasks
            corpus: list[dict[str, Any]] = []
            seen_ids: set[str] = set()

            def _add_results(items: list[dict[str, Any]]) -> None:
                for it in items:
                    if not isinstance(it, dict) or not is_relevant_source(it):
                        continue
                    sid = str(it.get("source_id", "")).strip()
                    if sid and sid not in seen_ids:
                        seen_ids.add(sid)
                        corpus.append(it)

            r1_specs = [
                ("search_arxiv", {"query": str(queries.get("arxiv", topic)), "max_results": 6}),
                ("search_openalex", {"query": str(queries.get("openalex", topic)), "max_results": 6}),  # noqa: E501
                ("search_hackernews", {"query": str(queries.get("hackernews", topic)), "tags": "story", "max_results": 6}),  # noqa: E501
                ("search_reddit", {"query": str(queries.get("reddit", topic)), "max_results": 6}),
                ("search_github", {"query": str(queries.get("github", topic)), "kind": "repositories", "max_results": 6}),  # noqa: E501
                ("search_web", {"query": str(queries.get("web", topic)), "max_results": 6}),
            ]
            tb0 = time.perf_counter()
            r1_ids = []
            for tname, targs in r1_specs:
                st = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=scout_aid,
                    agent_version="1.0.0",
                    idempotency_key=f"r1-{tname}-{wf_id}",
                    input_data={
                        "workflow_id": str(wf_id),
                        "tool_name": tname,
                        "arguments": targs,
                        "round_tag": "round1",
                    },
                    requested_capabilities=_fresh_caps(),
                )
                r1_ids.append(st.task_id)
                all_task_ids.append(st.task_id)
            r1_outs = _wait_tasks(client, r1_ids, task_timeout)
            metrics.tool_batch_wall_s += time.perf_counter() - tb0
            for out in r1_outs.values():
                _add_results(out.get("results") or [])
                metrics.state_writes += int(out.get("state_writes", 0))

            corpus = interleave_corpus_by_platform(corpus)

            # Round 2: Balanced needle extraction + deep fetch + taint trap + compaction + crash
            llm_needles: list[str] = []
            if rounds >= 2:
                cand_urls = [str(c.get("url")) for c in corpus if c.get("url")][:5]
                if not cand_urls:
                    cand_urls = ["https://example.org/orbit-notes"]
                t_r2 = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=r2_aid,
                    agent_version="1.0.0",
                    idempotency_key=f"r2-deep-{wf_id}",
                    input_data={
                        "topic": topic,
                        "urls": cand_urls,
                        "corpus_snippet": json.dumps(corpus[:14])[:10000],
                        "chaos_profile": chaos_profile,
                        "role_models": role_models,
                        "backup_models": backup_models,
                    },
                    requested_capabilities=_fresh_caps(),
                )
                all_task_ids.append(t_r2.task_id)
                r2_out = _wait_tasks(client, [t_r2.task_id], task_timeout)[t_r2.task_id]
                llm_needles = r2_out.get("needles") or []
                metrics.taint_blocked_calls += int(r2_out.get("taint_blocked_calls", 0))
                metrics.compaction_tokens_saved += int(r2_out.get("compaction_saved", 0))
                metrics.attempt_epoch_final = int(r2_out.get("attempt_epoch", 1))
                metrics.crash_recovered = metrics.attempt_epoch_final >= 2 or chaos_profile == "none"  # noqa: E501
                metrics.peak_prompt_tokens = max(
                    metrics.peak_prompt_tokens, int(r2_out.get("peak_prompt_tokens", 0))
                )

            tracked_needles = select_balanced_needles(corpus, llm_needles)

            # Round 3: Gap analysis + counter-evidence scouts
            if rounds >= 3:
                t_gap = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=gap_aid,
                    agent_version="1.0.0",
                    idempotency_key=f"r3-gap-{wf_id}",
                    input_data={
                        "needles": tracked_needles,
                        "role_models": role_models,
                        "backup_models": backup_models,
                    },
                    requested_capabilities=_fresh_caps(),
                )
                all_task_ids.append(t_gap.task_id)
                gap_out = _wait_tasks(client, [t_gap.task_id], task_timeout)[t_gap.task_id]
                fq = gap_out.get("followup_queries") or {}
                metrics.peak_prompt_tokens = max(
                    metrics.peak_prompt_tokens, int(gap_out.get("peak_prompt_tokens", 0))
                )

                r3_specs = [
                    ("search_arxiv", {"query": str(fq.get("arxiv", "LLM reasoning truncation failure")), "max_results": 4}),  # noqa: E501
                    ("search_hackernews", {"query": str(fq.get("hackernews", "reasoning model slow latency")), "tags": "comment", "max_results": 5}),  # noqa: E501
                    ("search_github", {"query": str(fq.get("github", "reasoning_content null finish_reason")), "kind": "issues", "max_results": 4}),  # noqa: E501
                    ("search_web", {"query": str(fq.get("web", "100k requests LLM cost breakdown")), "max_results": 4}),  # noqa: E501
                ]
                r3_ids = []
                for idx, (tname, targs) in enumerate(r3_specs):
                    st = client.submit_task(
                        workflow_id=wf_id,
                        agent_id=scout_aid,
                        agent_version="1.0.0",
                        idempotency_key=f"r3-{idx}-{tname}-{wf_id}",
                        input_data={
                            "workflow_id": str(wf_id),
                            "tool_name": tname,
                            "arguments": targs,
                            "round_tag": "round3",
                        },
                        requested_capabilities=_fresh_caps(),
                    )
                    r3_ids.append(st.task_id)
                    all_task_ids.append(st.task_id)
                for out in _wait_tasks(client, r3_ids, task_timeout).values():
                    _add_results(out.get("results") or [])
                    metrics.state_writes += int(out.get("state_writes", 0))

            # Round 4: Primary-source verification sweep
            if rounds >= 4:
                r4_specs = [
                    ("search_openalex", {"query": "compact reasoning model cost latency", "max_results": 4}),  # noqa: E501
                    ("search_arxiv", {"query": "mixture of experts inference tail latency", "max_results": 4}),  # noqa: E501
                ]
                r4_ids = []
                for idx, (tname, targs) in enumerate(r4_specs):
                    st = client.submit_task(
                        workflow_id=wf_id,
                        agent_id=scout_aid,
                        agent_version="1.0.0",
                        idempotency_key=f"r4-{idx}-{tname}-{wf_id}",
                        input_data={
                            "workflow_id": str(wf_id),
                            "tool_name": tname,
                            "arguments": targs,
                            "round_tag": "round4",
                        },
                        requested_capabilities=_fresh_caps(),
                    )
                    r4_ids.append(st.task_id)
                    all_task_ids.append(st.task_id)
                for out in _wait_tasks(client, r4_ids, task_timeout).values():
                    _add_results(out.get("results") or [])
                    metrics.state_writes += int(out.get("state_writes", 0))

            corpus = interleave_corpus_by_platform(corpus)
            manifest = build_corpus_manifest(corpus)
            corpus_by_id = {str(c.get("source_id", "")): c for c in corpus if c.get("source_id")}

            # Store Audited Corpus Manifest & run CaMeL QuarantinedReader on untrusted excerpts
            untrusted_excerpts = [
                str(c.get("excerpt") or c.get("summary") or c.get("title") or "")[:2000]
                for c in corpus
                if str(c.get("source_id", "")).startswith(("hn:", "web:"))
                and (c.get("excerpt") or c.get("summary") or c.get("title"))
            ][:2]
            t_man = client.submit_task(
                workflow_id=wf_id,
                agent_id=manifest_aid,
                agent_version="1.0.0",
                idempotency_key=f"manifest-{wf_id}",
                input_data={
                    "workflow_id": str(wf_id),
                    "manifest": manifest,
                    "untrusted_excerpts": untrusted_excerpts,
                    "quarantine_model": role_models.get(
                        "author_empirical", next(iter(role_models.values()))
                    ),
                },
                requested_capabilities=_fresh_caps(),
            )
            all_task_ids.append(t_man.task_id)
            man_out = _wait_tasks(client, [t_man.task_id], task_timeout).get(t_man.task_id, {})
            metrics.quarantined_extractions_run += int(
                man_out.get("quarantined_extractions_run", 0)
            )
            if "quarantined_parent_clean" in man_out:
                metrics.quarantined_parent_clean = bool(man_out["quarantined_parent_clean"])

            # Stage 4: Dispatch all 5 Section Pack tasks in parallel (steer Pack 4)
            pack_task_ids: dict[str, UUID] = {}
            pack_instr_map = {pid: instr for pid, _, instr in SECTION_PACKS}
            for pack_id, role_key, pack_instr in SECTION_PACKS:
                tp = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=author_aid,
                    agent_version="1.0.0",
                    idempotency_key=f"{pack_id}-{wf_id}",
                    input_data={
                        "workflow_id": str(wf_id),
                        "topic": topic,
                        "pack_id": pack_id,
                        "role_key": role_key,
                        "pack_instr": pack_instr,
                        "role_models": role_models,
                        "backup_models": backup_models,
                        "tracked_needles": tracked_needles,
                    },
                    requested_capabilities=_fresh_caps(),
                )
                pack_task_ids[pack_id] = tp.task_id
                all_task_ids.append(tp.task_id)
                pinned_msg = (
                    PACK4_PINNED_SCOPE_DIRECTIVE
                    if pack_id == "pack4_implications"
                    else PINNED_GROUNDING_DIRECTIVE
                )
                client.steer_task(tp.task_id, pinned_msg, priority="high", persistent=True)
                if pack_id == "pack4_implications":
                    client.steer_task(tp.task_id, MID_RUN_STEERING_DIRECTIVE, priority="high")

            pack_outs = _wait_tasks(client, list(pack_task_ids.values()), task_timeout * 2)
            sections: dict[str, str] = {}
            pack_finish: dict[str, str] = {}
            pack_hydrated_keys: dict[str, list[str]] = {}
            pack_producer_models: dict[str, str] = {}
            for pack_id, tid in pack_task_ids.items():
                po = pack_outs[tid]
                sections[pack_id] = str(po.get("text", ""))
                pack_finish[pack_id] = str(po.get("finish_reason", "stop"))
                pack_hydrated_keys[pack_id] = [
                    str(k) for k in (po.get("hydrated_keys") or []) if str(k)
                ]
                pack_producer_models[pack_id] = str(po.get("model_id") or "")
                metrics.fts_searches += int(po.get("fts_searches", 0))
                metrics.hydrated_sources += int(po.get("hydrated_sources", 0))
                metrics.hybrid_rrf_hits += int(po.get("hybrid_rrf_hits", 0))
                metrics.peak_prompt_tokens = max(
                    metrics.peak_prompt_tokens, int(po.get("peak_prompt_tokens", 0))
                )

            # Stage 4b: Parallel Kernel-Native Two-Stage U1 Verification Gate (ALL 5 Packs: 1..5)
            allowed_corpus_ids = sorted(corpus_by_id.keys())
            target_packs = [
                pid
                for pid in (
                    "pack1_intro",
                    "pack2_empirical",
                    "pack3_conflict",
                    "pack4_implications",
                    "pack5_conclusion",
                )
                if pid in pack_task_ids
            ]

            def _verify_and_remediate_pack(pack_id: str) -> dict[str, Any]:
                tid = pack_task_ids[pack_id]
                producer_model = pack_producer_models.get(pack_id) or role_models.get(
                    "author_empirical", ""
                )
                bb_refs = [
                    {"scope": "workflow", "scope_id": str(wf_id), "key": k}
                    for k in pack_hydrated_keys.get(pack_id, [])[:6]
                ]
                if not bb_refs:
                    bb_refs = [
                        {"scope": "workflow", "scope_id": str(wf_id), "key": "manifest_corpus"}
                    ]
                bundle = client.build_context(
                    workflow_id=wf_id,
                    target_task_id=tid,
                    target_model_id=producer_model,
                    blackboard_keys=bb_refs,
                )
                inv_check = VerificationCheckSpec.inventory_grounding(
                    allowed_identifiers=allowed_corpus_ids
                ).model_dump(mode="json")
                ac_check = VerificationCheckSpec.atomic_claims(
                    routing_mode={
                        "mode": "fixed",
                        "model_id": role_models.get("adversarial_reviewer_1", producer_model),
                    },
                    evidence_context_bundle_id=bundle.bundle_id,
                    producer_model_id=producer_model,
                    enforce_cross_family=True,
                    max_claims=10,
                    min_supported_ratio=0.95,
                    fail_on_contradiction=True,
                    allow_labeled_estimates=True,
                ).model_dump(mode="json")
                ver_resp = client.run_verification(
                    workflow_id=wf_id,
                    task_id=tid,
                    target_output={"pack_id": pack_id, "text": sections.get(pack_id, "")},
                    policy={
                        "checks": [inv_check, ac_check],
                        "on_failure": "retry_with_feedback",
                        "max_remediations": 1,
                    },
                )
                vmodel = ver_resp.verification.verifier_model_id or ""
                claims: list[dict[str, Any]] = []
                for oc in ver_resp.verification.outcomes:
                    if isinstance(oc, dict) and isinstance(oc.get("claims"), list):
                        claims.extend(c for c in oc["claims"] if isinstance(c, dict))
                supported_cnt = sum(
                    1
                    for c in claims
                    if str(c.get("status", "")).lower() in ("supported", "labeled_estimate")
                )
                remed_text: str | None = None
                remed_tid: UUID | None = None
                repaired_cnt = 0
                remed_ran = False
                if ver_resp.verification.verdict == VerificationVerdict.RETRY_TASK_WITH_FEEDBACK:
                    remed_ran = True
                    sr = ver_resp.surgical_repair
                    sr_dict = None
                    if sr is not None:
                        repaired_cnt = len(sr.repair_claims)
                        sr_dict = {
                            "preserve_claims": list(sr.preserve_claims),
                            "repair_claims": list(sr.repair_claims),
                            "instructions": sr.instructions,
                        }
                    fb_msg = ver_resp.feedback_directive or ver_resp.verification.detail
                    alt_list = [
                        m
                        for m in (backup_models.get("editor_latex_lead") or [])
                        if m != producer_model
                    ]
                    remed_model = alt_list[0] if alt_list else role_models["editor_latex_lead"]
                    tr_rem = client.submit_task(
                        workflow_id=wf_id,
                        agent_id=repair_aid,
                        agent_version="1.0.0",
                        idempotency_key=f"kernel-remed-{pack_id}-{wf_id}",
                        input_data={
                            "pack_id": pack_id,
                            "pack_instr": pack_instr_map[pack_id],
                            "current_text": sections.get(pack_id, ""),
                            "repair_note": ver_resp.verification.detail,
                            "feedback_directive": fb_msg,
                            "surgical_repair": sr_dict,
                            "manifest": manifest,
                            "role_models": role_models,
                            "backup_models": backup_models,
                            "model_override": remed_model,
                            "step_suffix": "kernel",
                        },
                        requested_capabilities=_fresh_caps(),
                    )
                    remed_tid = tr_rem.task_id
                    client.steer_task(
                        tr_rem.task_id,
                        PACK4_PINNED_SCOPE_DIRECTIVE
                        if pack_id == "pack4_implications"
                        else PINNED_GROUNDING_DIRECTIVE,
                        priority="high",
                        persistent=True,
                    )
                    rem_outs = _wait_tasks(client, [tr_rem.task_id], task_timeout)
                    cand_rem = str(rem_outs[tr_rem.task_id].get("text") or "")
                    if is_safe_repair(
                        pack_id, sections.get(pack_id, ""), cand_rem, corpus_by_id
                    ):
                        remed_text = cand_rem
                return {
                    "pack_id": pack_id,
                    "producer_model": producer_model,
                    "verifier_model": vmodel,
                    "supported_cnt": supported_cnt,
                    "repaired_cnt": repaired_cnt,
                    "remed_ran": remed_ran,
                    "remed_tid": remed_tid,
                    "remed_text": remed_text,
                }

            def _record_ver_res(pid: str, res_v: dict[str, Any]) -> None:
                metrics.kernel_verifications_run += 1
                metrics.atomic_claim_verifications_run += 1
                metrics.atomic_claims_supported += int(res_v["supported_cnt"])
                metrics.atomic_claims_repaired += int(res_v["repaired_cnt"])
                vm = res_v["verifier_model"]
                pm = res_v["producer_model"]
                if vm and vm != pm:
                    metrics.cross_family_judges_used += 1
                if vm:
                    metrics.verification_pairs.append(f"{pid}: {pm} -> {vm}")
                if res_v["remed_ran"]:
                    metrics.verifications_failed_and_remediated += 1
                    metrics.surgical_remediations_run += 1
                if res_v["remed_tid"] is not None:
                    all_task_ids.append(res_v["remed_tid"])
                if res_v["remed_text"] is not None:
                    sections[pid] = res_v["remed_text"]

            # Run first verification sequentially so verifier agent registration doesn't race
            if target_packs:
                first_pid = target_packs[0]
                try:
                    _record_ver_res(first_pid, _verify_and_remediate_pack(first_pid))
                except Exception as exc:
                    err_msg = f"{first_pid}: {exc}"
                    metrics.verification_errors.append(err_msg)
                    print(f"[Track B] Verification gate warning on {err_msg}")

            if len(target_packs) > 1:
                with ThreadPoolExecutor(max_workers=2) as pool:
                    futs = {
                        pool.submit(_verify_and_remediate_pack, pid): pid
                        for pid in target_packs[1:]
                    }
                    for fut, pid in futs.items():
                        try:
                            _record_ver_res(pid, fut.result())
                        except Exception as exc:
                            err_msg = f"{pid}: {exc}"
                            metrics.verification_errors.append(err_msg)
                            print(f"[Track B] Verification gate warning on {err_msg}")

            draft = sanitize_stitched_paper(
                "\n\n".join(sections[p[0]] for p in SECTION_PACKS if sections.get(p[0])),
                corpus_by_id=corpus_by_id,
            )

            # Stage 5a: Cross-family adversarial reviewers in parallel
            t_rev1 = client.submit_task(
                workflow_id=wf_id,
                agent_id=rev_aid,
                agent_version="1.0.0",
                idempotency_key=f"rev1-{wf_id}",
                input_data={
                    "role_key": "adversarial_reviewer_1",
                    "draft": draft,
                    "role_models": role_models,
                    "backup_models": backup_models,
                },
                requested_capabilities=_fresh_caps(),
            )
            t_rev2 = client.submit_task(
                workflow_id=wf_id,
                agent_id=rev_aid,
                agent_version="1.0.0",
                idempotency_key=f"rev2-{wf_id}",
                input_data={
                    "role_key": "adversarial_reviewer_2",
                    "draft": draft,
                    "role_models": role_models,
                    "backup_models": backup_models,
                },
                requested_capabilities=_fresh_caps(),
            )
            all_task_ids.extend([t_rev1.task_id, t_rev2.task_id])
            rev_outs = _wait_tasks(client, [t_rev1.task_id, t_rev2.task_id], task_timeout)
            metrics.peer_review_issues_resolved = int(
                rev_outs[t_rev1.task_id].get("issues", 0)
            ) + int(rev_outs[t_rev2.task_id].get("issues", 0))

            # Stage 5b: Deterministic Per-Pack Audit & Guarded Single-Section Repair
            repair_targets: list[tuple[str, str]] = []
            for pid_check, _, _ in SECTION_PACKS:
                p_issues = audit_section_pack(pid_check, sections.get(pid_check, ""), corpus_by_id)
                if pack_finish.get(pid_check) == "length":
                    p_issues.append("previous output hit finish_reason=length; complete cleanly")
                if p_issues:
                    repair_targets.append((pid_check, "; ".join(p_issues)))

            if repair_targets:
                rep_ids: dict[str, UUID] = {}
                for idx, (pid_rep, note) in enumerate(repair_targets):
                    tr = client.submit_task(
                        workflow_id=wf_id,
                        agent_id=repair_aid,
                        agent_version="1.0.0",
                        idempotency_key=f"repair-{idx}-{pid_rep}-{wf_id}",
                        input_data={
                            "pack_id": pid_rep,
                            "pack_instr": pack_instr_map[pid_rep],
                            "current_text": sections.get(pid_rep, ""),
                            "repair_note": note,
                            "manifest": manifest,
                            "role_models": role_models,
                            "backup_models": backup_models,
                            "step_suffix": "1",
                        },
                        requested_capabilities=_fresh_caps(),
                    )
                    rep_ids[pid_rep] = tr.task_id
                    all_task_ids.append(tr.task_id)
                rep_outs = _wait_tasks(client, list(rep_ids.values()), task_timeout)

                retry_targets: list[tuple[str, str]] = []
                notes_by_pack = dict(repair_targets)
                for pid_rep, tr_id in rep_ids.items():
                    candidate = str(rep_outs[tr_id].get("text") or "")
                    if is_safe_repair(pid_rep, sections.get(pid_rep, ""), candidate, corpus_by_id):
                        sections[pid_rep] = candidate
                    else:
                        retry_targets.append((pid_rep, notes_by_pack[pid_rep]))

                # Fallback to a different cross-family backup model if primary repair was rejected
                backup_list = backup_models.get("editor_latex_lead") or []
                if retry_targets and backup_list:
                    fb_ids: dict[str, UUID] = {}
                    for idx, (pid_rep, note) in enumerate(retry_targets):
                        tr_fb = client.submit_task(
                            workflow_id=wf_id,
                            agent_id=repair_aid,
                            agent_version="1.0.0",
                            idempotency_key=f"repair-fb-{idx}-{pid_rep}-{wf_id}",
                            input_data={
                                "pack_id": pid_rep,
                                "pack_instr": pack_instr_map[pid_rep],
                                "current_text": sections.get(pid_rep, ""),
                                "repair_note": note,
                                "manifest": manifest,
                                "role_models": role_models,
                                "backup_models": backup_models,
                                "model_override": backup_list[0],
                                "step_suffix": "2",
                            },
                            requested_capabilities=_fresh_caps(),
                        )
                        fb_ids[pid_rep] = tr_fb.task_id
                        all_task_ids.append(tr_fb.task_id)
                    fb_outs = _wait_tasks(client, list(fb_ids.values()), task_timeout)
                    for pid_rep, fb_id in fb_ids.items():
                        cand_fb = str(fb_outs[fb_id].get("text") or "")
                        if is_safe_repair(
                            pid_rep, sections.get(pid_rep, ""), cand_fb, corpus_by_id
                        ):
                            sections[pid_rep] = cand_fb

            draft = sanitize_stitched_paper(
                "\n\n".join(sections[p[0]] for p in SECTION_PACKS if sections.get(p[0])),
                corpus_by_id=corpus_by_id,
            )
            write_paper_artifacts(out_dir, topic, draft, corpus, tracked_needles)

            # Collect exact Measured vs Estimated telemetry from real ORBIT endpoints
            for tid in all_task_ids:
                try:
                    bu = client.get_task(tid).budget_usage
                    metrics.input_tokens += int(bu.input_tokens)
                    metrics.output_tokens += int(bu.output_tokens)
                    metrics.total_tokens += int(bu.input_tokens) + int(bu.output_tokens)
                    metrics.usd_cost += float(bu.cost_nano_usd) / 1_000_000_000.0
                    metrics.llm_calls += int(bu.model_calls)
                except Exception:
                    pass

            try:
                m_global = client._client.get("/v1/metrics").json()
                m_in = int(m_global.get("measured_input_tokens", 0))
                m_out = int(m_global.get("measured_output_tokens", 0))
                e_in = int(m_global.get("estimated_input_tokens", 0))
                e_out = int(m_global.get("estimated_output_tokens", 0))
                metrics.llm_calls_replayed = int(m_global.get("llm_calls_replayed", 0))
                metrics.measured_tokens = m_in + m_out
                metrics.estimated_tokens = e_in + e_out
                metrics.replay_avoided_cost_usd = (
                    float(m_global.get("replay_avoided_cost_nano_usd", 0)) / 1_000_000_000.0
                )
            except Exception:
                pass

            try:
                ts_resp = client._client.get("/v1/analytics/timeseries?range=24h").json()
                totals = ts_resp.get("totals") or {}
                metrics.compaction_tokens_saved = max(
                    metrics.compaction_tokens_saved,
                    int(totals.get("compaction_tokens_saved", 0)),
                )
                metrics.loops_healed = int(totals.get("loops_healed", 0))
            except Exception:
                pass

            metrics.sources_collected = len(corpus)
            metrics.webhook_calls_executed = len(toolkit.webhook_calls)
            metrics.tool_errors = toolkit.transient_errors_injected
            metrics.duration_s = round(time.perf_counter() - t0, 2)

            if keep_ui_open:
                print(f"\n[Track B] Keeping Web Ops Console open at {base_url}/ (Ctrl+C to stop)")
                try:
                    while proc.poll() is None:
                        time.sleep(1.0)
                except KeyboardInterrupt:
                    pass
    finally:
        if not keep_ui_open or proc.poll() is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        log_file.close()
        tool_srv.stop()

    return metrics
