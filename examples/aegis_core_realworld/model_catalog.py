"""10-Model Real NVIDIA NIM Engineering Organization & Commercial Pricing Math."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class NvidiaModelDef:
    model_id: str
    cost_tier: str  # "economy" | "standard" | "premium"
    input_nano_usd_per_token: int
    output_nano_usd_per_token: int
    expected_latency_ms: int
    capabilities: list[str]
    context_window_tokens: int
    role: str
    mock_delay_ms: int = 8

    @property
    def input_usd_per_1m(self) -> float:
        return self.input_nano_usd_per_token / 1_000.0

    @property
    def output_usd_per_1m(self) -> float:
        return self.output_nano_usd_per_token / 1_000.0


# Verified NIM Free-Endpoint catalog & commercial serverless rates ($1/1M tok == 1,000 nUSD/tok)
NVIDIA_MODELS_10: list[NvidiaModelDef] = [
    NvidiaModelDef(
        model_id="nvidia/nemotron-3-ultra-550b-a55b",
        cost_tier="premium",
        input_nano_usd_per_token=500,
        output_nano_usd_per_token=2200,
        expected_latency_ms=45,
        capabilities=[
            "reasoning",
            "coding",
            "tool_calling",
            "structured_output",
            "long_context",
        ],
        context_window_tokens=128_000,
        role="Chief Architect & Planner (POST /v1/plans)",
        mock_delay_ms=12,
    ),
    NvidiaModelDef(
        model_id="moonshotai/kimi-k3.1-pro",
        cost_tier="premium",
        input_nano_usd_per_token=2000,
        output_nano_usd_per_token=10000,
        expected_latency_ms=65,
        capabilities=[
            "reasoning",
            "coding",
            "tool_calling",
            "structured_output",
            "long_context",
        ],
        context_window_tokens=128_000,
        role="Final Judge & Track A Flagship Baseline",
        mock_delay_ms=15,
    ),
    NvidiaModelDef(
        model_id="stepfun-ai/step-5-preview",
        cost_tier="premium",
        input_nano_usd_per_token=600,
        output_nano_usd_per_token=2400,
        expected_latency_ms=50,
        capabilities=["reasoning", "long_context", "tool_calling", "structured_output"],
        context_window_tokens=128_000,
        role="Distributed Systems Researcher",
        mock_delay_ms=12,
    ),
    NvidiaModelDef(
        model_id="nvidia/nemotron-3.5-super-vl-120b-a12b",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=500,
        expected_latency_ms=25,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Lead Ledger & Idempotency Coder",
        mock_delay_ms=8,
    ),
    NvidiaModelDef(
        model_id="poolside/laguna-xs-2.1",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=500,
        expected_latency_ms=25,
        capabilities=["coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Fraud Engine Coder & 503 Fallback",
        mock_delay_ms=8,
    ),
    NvidiaModelDef(
        model_id="z-ai/glm-5.3-flash",
        cost_tier="standard",
        input_nano_usd_per_token=120,
        output_nano_usd_per_token=450,
        expected_latency_ms=22,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="DB Schema & Concurrency Engineer",
        mock_delay_ms=7,
    ),
    NvidiaModelDef(
        model_id="minimaxai/minimax-m3.1-flash",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=600,
        expected_latency_ms=25,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Red-Team Cybersecurity Auditor",
        mock_delay_ms=7,
    ),
    NvidiaModelDef(
        model_id="nvidia/nemotron-3.5-lightning-30b-a3b",
        cost_tier="economy",
        input_nano_usd_per_token=50,
        output_nano_usd_per_token=160,
        expected_latency_ms=10,
        capabilities=["fast_cheap", "structured_output", "tool_calling", "reasoning"],
        context_window_tokens=32_000,
        role="Workhorse Extractor & Cache Classifier",
        mock_delay_ms=4,
    ),
    NvidiaModelDef(
        model_id="nvidia/nemotron-3.5-bolt-e4b",
        cost_tier="economy",
        input_nano_usd_per_token=40,
        output_nano_usd_per_token=120,
        expected_latency_ms=8,
        capabilities=[
            "fast_cheap",
            "coding",
            "tool_calling",
            "structured_output",
            "reasoning",
        ],
        context_window_tokens=32_000,
        role="Fast QA Test Suite Generator",
        mock_delay_ms=4,
    ),
    NvidiaModelDef(
        model_id="nvidia/llama-3.1-nemotron-safety-guard-8b-v3",
        cost_tier="economy",
        input_nano_usd_per_token=30,
        output_nano_usd_per_token=60,
        expected_latency_ms=6,
        capabilities=["fast_cheap", "structured_output"],
        context_window_tokens=16_000,
        role="Compliance & Safety Gate",
        mock_delay_ms=3,
    ),
]

MODEL_BY_ID: dict[str, NvidiaModelDef] = {m.model_id: m for m in NVIDIA_MODELS_10}


def compute_nano_usd(model_id: str, input_tokens: int, output_tokens: int) -> int:
    m = MODEL_BY_ID.get(model_id)
    if m is None:
        return input_tokens * 150 + output_tokens * 500
    return (
        max(0, int(input_tokens)) * m.input_nano_usd_per_token
        + max(0, int(output_tokens)) * m.output_nano_usd_per_token
    )


def nano_to_usd(nano_usd: int) -> float:
    return float(nano_usd) / 1_000_000_000.0


def to_register_payload(m: NvidiaModelDef, provider: str = "nvidia") -> dict[str, Any]:
    return {
        "model_id": m.model_id,
        "provider": provider,
        "display_name": f"{m.model_id} ({m.role})",
        "capabilities": list(m.capabilities),
        "context_window_tokens": m.context_window_tokens,
        "cost_tier": m.cost_tier,
        "input_nano_usd_per_token": m.input_nano_usd_per_token,
        "output_nano_usd_per_token": m.output_nano_usd_per_token,
        "expected_latency_ms": m.expected_latency_ms,
        "health": "healthy",
        "enabled": True,
    }


def resolve_live_model_map(available_ids: list[str]) -> dict[str, str]:
    """Maps every role model slug to itself if live, else a healthy live model in the same tier."""
    avail_set = set(available_ids)
    tier_fallbacks: dict[str, list[str]] = {
        "premium": [
            "stepfun-ai/step-5-preview",
            "nvidia/nemotron-3-ultra-550b-a55b",
            "moonshotai/kimi-k3.1-pro",
            "nvidia/llama-3.1-nemotron-ultra-253b-v1",
            "meta/llama-3.3-70b-instruct",
            "deepseek-ai/deepseek-r1",
            "qwen/qwen3-235b-a22b",
        ],
        "standard": [
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "nvidia/llama-3.3-nemotron-super-49b-v1",
            "z-ai/glm-5.3-flash",
            "minimaxai/minimax-m3.1-flash",
            "poolside/laguna-xs-2.1",
            "qwen/qwen2.5-coder-32b-instruct",
            "mistralai/mistral-medium-3-instruct",
        ],
        "economy": [
            "nvidia/nemotron-3.5-lightning-30b-a3b",
            "nvidia/nemotron-3.5-bolt-e4b",
            "nvidia/llama-3.1-nemotron-safety-guard-8b-v3",
            "nvidia/llama-3.1-nemotron-nano-8b-v1",
            "meta/llama-3.1-8b-instruct",
        ],
    }

    for cand in available_ids:
        lc = cand.lower()
        if any(k in lc for k in ("405b", "253b", "235b", "70b", "r1", "ultra", "kimi", "step")):
            if cand not in tier_fallbacks["premium"]:
                tier_fallbacks["premium"].append(cand)
        elif any(k in lc for k in ("8b", "3b", "4b", "9b", "mini", "nano", "bolt", "lightning")):
            if cand not in tier_fallbacks["economy"]:
                tier_fallbacks["economy"].append(cand)
        elif cand not in tier_fallbacks["standard"]:
            tier_fallbacks["standard"].append(cand)

    resolved: dict[str, str] = {}
    for m in NVIDIA_MODELS_10:
        if m.model_id in avail_set:
            resolved[m.model_id] = m.model_id
            continue
        replacement = next(
            (c for c in tier_fallbacks[m.cost_tier] if c in avail_set),
            available_ids[0] if available_ids else m.model_id,
        )
        resolved[m.model_id] = replacement
    return resolved


def verify_and_remap_live_models(
    *,
    llm_base_url: str,
    api_key: str,
    available_ids: list[str],
    initial_map: dict[str, str],
) -> dict[str, str]:
    """Probes each unique mapped live model with a tiny request; remaps 503/404/invalid endpoints."""
    import httpx

    headers = {"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"}
    probe_cache: dict[str, bool] = {}

    def _is_healthy(mid: str) -> bool:
        if mid in probe_cache:
            return probe_cache[mid]
        try:
            r = httpx.post(
                f"{llm_base_url.rstrip('/')}/chat/completions",
                headers=headers,
                json={
                    "model": mid,
                    "messages": [{"role": "user", "content": "Reply with OK."}],
                    "temperature": 0.01,
                    "max_tokens": 128,
                    "stream": False,
                },
                timeout=10.0,
            )
            ok = r.status_code == 200
        except Exception:
            ok = False
        probe_cache[mid] = ok
        return ok

    healthy_pool: list[str] = []
    # Probe mapped models first
    for mid in dict.fromkeys(initial_map.values()):
        if _is_healthy(mid):
            healthy_pool.append(mid)

    # If any mapped model failed probe, scan remaining chat candidates in available_ids until we have healthy ones
    if any(not probe_cache.get(mid, False) for mid in initial_map.values()):
        for cand in available_ids:
            if len(healthy_pool) >= 6:
                break
            if cand in probe_cache:
                continue
            if any(skip in cand.lower() for skip in ("embed", "rerank", "reward", "guard", "parse", "ocr", "vision")):
                continue
            if _is_healthy(cand):
                healthy_pool.append(cand)

    if not healthy_pool:
        raise RuntimeError(
            "No live NVIDIA NIM /chat/completions models responded 200 OK during pre-flight probe."
        )

    final_map = dict(initial_map)
    for role_slug, mapped in initial_map.items():
        if probe_cache.get(mapped, False):
            continue
        # Pick same-tier healthy model if available, else first healthy live model
        m_def = MODEL_BY_ID.get(role_slug)
        preferred_tier = m_def.cost_tier if m_def else "standard"
        tier_candidate = next(
            (
                h
                for h in healthy_pool
                if (preferred_tier == "premium" and any(k in h.lower() for k in ("ultra", "kimi", "step", "70b", "253b", "235b", "405b", "r1")))
                or (preferred_tier == "economy" and any(k in h.lower() for k in ("8b", "3b", "4b", "9b", "nano", "mini", "bolt", "lightning")))
                or (preferred_tier == "standard" and not any(k in h.lower() for k in ("8b", "3b", "4b")))
            ),
            healthy_pool[0],
        )
        final_map[role_slug] = tier_candidate
    return final_map


AEGIS_MISSION_GOAL = (
    "Architect, implement, threat-model, test, and verify AEGIS-CORE: a fault-tolerant "
    "multi-currency double-entry payment settlement engine, sliding-window fraud detector "
    "with impossible-travel checks, optimistic CAS state store with bounded backoff, "
    "SQLite DDL schema, self-test pytest suite, STRIDE/PCI security audit, and release spec."
)
