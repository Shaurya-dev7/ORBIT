"""Multi-provider 10-15 model auto-discovery, liveness probing, and mock fleet server."""

from __future__ import annotations

import json
import os
import re
import threading
import time
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import httpx

THINK_RE = re.compile(r"<think>.*?</think>", re.DOTALL | re.IGNORECASE)


def strip_thinking_blocks(text: str) -> str:
    """Remove leaked <think>...</think> blocks from reasoning models."""
    cleaned = THINK_RE.sub("", text or "").strip()
    return cleaned


def extract_json_object(text: str) -> dict[str, Any] | None:
    """Extract a JSON object from raw model output, tolerating fences and <think>."""
    cleaned = strip_thinking_blocks(text)
    if not cleaned:
        return None
    # Strip markdown code fences if present
    fence = re.search(r"```(?:json)?\s*(\{.*?\})\s*```", cleaned, re.DOTALL)
    if fence:
        cleaned = fence.group(1)
    start = cleaned.find("{")
    end = cleaned.rfind("}")
    if start == -1 or end == -1 or end <= start:
        return None
    try:
        parsed = json.loads(cleaned[start : end + 1])
        return parsed if isinstance(parsed, dict) else None
    except json.JSONDecodeError:
        return None


@dataclass(frozen=True)
class ProviderEndpoint:
    provider_id: str
    display_name: str
    base_url: str
    env_key: str
    protocol: str = "openai_compatible"
    rpm_limit: int = 30
    candidate_models: tuple[tuple[str, str, float, float], ...] = ()
    # tuple: (model_id, tier, input_usd_per_1m, output_usd_per_1m)


# Curated diverse model families across ORBIT's built-in providers.
# Pre-flight probing also inspects live /v1/models to discover additional entitled models.
PROVIDER_CATALOG: list[ProviderEndpoint] = [
    ProviderEndpoint(
        provider_id="nvidia",
        display_name="NVIDIA NIM",
        base_url="https://integrate.api.nvidia.com/v1",
        env_key="NVIDIA_API_KEY",
        rpm_limit=28,
        candidate_models=(
            ("nvidia/nemotron-3-ultra-550b-a55b", "premium", 0.60, 1.80),
            ("moonshotai/kimi-k3.1-pro", "premium", 0.50, 1.50),
            ("nvidia/nemotron-3.5-super-vl-120b-a12b", "premium", 0.30, 0.90),
            ("deepseek-ai/deepseek-v4.1-flash", "standard", 0.15, 0.45),
            ("qwen/qwen4-35b-a3b", "standard", 0.12, 0.36),
            ("z-ai/glm-5.3-flash", "standard", 0.12, 0.36),
            ("meta/llama-3.3-70b-instruct", "standard", 0.15, 0.45),
            ("nvidia/nemotron-3.5-lightning-30b-a3b", "standard", 0.12, 0.36),
            ("nvidia/nemotron-3-nano-omni-30b-a3b-reasoning", "standard", 0.10, 0.30),
            ("minimaxai/minimax-m3.1-flash", "economy", 0.08, 0.24),
            ("poolside/laguna-xs-2.1", "standard", 0.12, 0.36),
            ("nvidia/nemotron-3.5-bolt-e4b", "economy", 0.04, 0.12),
        ),
    ),
    ProviderEndpoint(
        provider_id="openrouter",
        display_name="OpenRouter",
        base_url="https://openrouter.ai/api/v1",
        env_key="OPENROUTER_API_KEY",
        rpm_limit=18,
        candidate_models=(
            ("z-ai/glm-5.3:free", "premium", 0.0, 0.0),
            ("nvidia/nemotron-3.5-super-vl:free", "premium", 0.0, 0.0),
            ("nvidia/nemotron-3-ultra-550b-a55b:free", "premium", 0.0, 0.0),
            ("google/gemma-4-31b-it:free", "standard", 0.0, 0.0),
            ("google/gemma-4-26b-a4b-it:free", "standard", 0.0, 0.0),
            ("nvidia/nemotron-3.5-lightning:free", "standard", 0.0, 0.0),
            ("prime-intellect/intellect-4:free", "standard", 0.0, 0.0),
            ("liquid/lfm-3-1.7b:free", "economy", 0.0, 0.0),
        ),
    ),
    ProviderEndpoint(
        provider_id="groq",
        display_name="Groq",
        base_url="https://api.groq.com/openai/v1",
        env_key="GROQ_API_KEY",
        rpm_limit=24,
        candidate_models=(
            ("openai/gpt-oss-120b", "premium", 0.15, 0.60),
            ("qwen/qwen3.8-27b", "standard", 0.12, 0.36),
            ("openai/gpt-oss-20b", "economy", 0.05, 0.20),
            ("llama-3.3-70b-versatile", "standard", 0.59, 0.79),
        ),
    ),
    ProviderEndpoint(
        provider_id="gemini",
        display_name="Google Gemini",
        base_url="https://generativelanguage.googleapis.com/v1beta/openai",
        env_key="GEMINI_API_KEY",
        rpm_limit=20,
        candidate_models=(
            ("gemini-2.5-pro", "premium", 1.25, 10.00),
            ("gemini-2.5-flash", "standard", 0.15, 0.60),
            ("gemini-2.5-flash-lite", "economy", 0.075, 0.30),
        ),
    ),
    ProviderEndpoint(
        provider_id="mistral",
        display_name="Mistral",
        base_url="https://api.mistral.ai/v1",
        env_key="MISTRAL_API_KEY",
        rpm_limit=25,
        candidate_models=(
            ("mistral-large-latest", "premium", 2.00, 6.00),
            ("mistral-small-latest", "economy", 0.10, 0.30),
        ),
    ),
    ProviderEndpoint(
        provider_id="deepseek",
        display_name="DeepSeek",
        base_url="https://api.deepseek.com/v1",
        env_key="DEEPSEEK_API_KEY",
        rpm_limit=25,
        candidate_models=(
            ("deepseek-reasoner", "premium", 0.55, 2.19),
            ("deepseek-chat", "standard", 0.27, 1.10),
        ),
    ),
    ProviderEndpoint(
        provider_id="openai",
        display_name="OpenAI",
        base_url="https://api.openai.com/v1",
        env_key="OPENAI_API_KEY",
        rpm_limit=30,
        candidate_models=(
            ("gpt-4o", "premium", 2.50, 10.00),
            ("gpt-4o-mini", "economy", 0.15, 0.60),
        ),
    ),
    ProviderEndpoint(
        provider_id="together",
        display_name="Together AI",
        base_url="https://api.together.xyz/v1",
        env_key="TOGETHER_API_KEY",
        rpm_limit=25,
        candidate_models=(("meta-llama/Llama-3.3-70B-Instruct-Turbo", "standard", 0.88, 0.88),),
    ),
    ProviderEndpoint(
        provider_id="cerebras",
        display_name="Cerebras",
        base_url="https://api.cerebras.ai/v1",
        env_key="CEREBRAS_API_KEY",
        rpm_limit=25,
        candidate_models=(("llama-3.3-70b", "standard", 0.85, 1.20),),
    ),
    ProviderEndpoint(
        provider_id="fireworks",
        display_name="Fireworks AI",
        base_url="https://api.fireworks.ai/inference/v1",
        env_key="FIREWORKS_API_KEY",
        rpm_limit=25,
        candidate_models=(
            ("accounts/fireworks/models/llama-v3p3-70b-instruct", "standard", 0.90, 0.90),
        ),
    ),
    ProviderEndpoint(
        provider_id="sambanova",
        display_name="SambaNova",
        base_url="https://api.sambanova.ai/v1",
        env_key="SAMBANOVA_API_KEY",
        rpm_limit=20,
        candidate_models=(("Meta-Llama-3.3-70B-Instruct", "standard", 0.60, 1.20),),
    ),
    ProviderEndpoint(
        provider_id="xai",
        display_name="xAI",
        base_url="https://api.x.ai/v1",
        env_key="XAI_API_KEY",
        rpm_limit=25,
        candidate_models=(("grok-3-mini", "standard", 0.30, 0.50),),
    ),
    ProviderEndpoint(
        provider_id="huggingface",
        display_name="Hugging Face",
        base_url="https://router.huggingface.co/v1",
        env_key="HF_TOKEN",
        rpm_limit=20,
        candidate_models=(("Qwen/Qwen2.5-72B-Instruct", "standard", 0.40, 1.00),),
    ),
]


SPECIALIST_ROLES: list[tuple[str, str]] = [
    ("pi_architect", "premium"),
    ("arxiv_scout", "standard"),
    ("openalex_scout", "standard"),
    ("hn_social_scout", "standard"),
    ("reddit_social_scout", "standard"),
    ("github_miner", "standard"),
    ("web_investigator", "standard"),
    ("evidence_extractor", "economy"),
    ("quant_synthesizer", "premium"),
    ("author_foundations", "premium"),
    ("author_empirical", "premium"),
    ("adversarial_reviewer_1", "premium"),
    ("adversarial_reviewer_2", "standard"),
    ("editor_latex_lead", "premium"),
    ("gap_verifier", "economy"),
]


@dataclass
class DiscoveredModel:
    provider_id: str
    base_url: str
    env_key: str
    model_id: str
    orbit_model_id: str
    tier: str
    input_usd_per_1m: float
    output_usd_per_1m: float
    latency_ms: float
    rpm_limit: int = 25
    roles: list[str] = field(default_factory=list)


@dataclass
class DiscoveredFleet:
    models: list[DiscoveredModel]
    role_map: dict[str, DiscoveredModel]
    providers: dict[str, ProviderEndpoint]
    mode: str

    def model_for_role(self, role: str) -> DiscoveredModel:
        return self.role_map[role]

    def backup_for_role(self, role: str) -> DiscoveredModel:
        primary = self.role_map[role]
        for m in self.models:
            if m.provider_id != primary.provider_id and m.orbit_model_id != primary.orbit_model_id:
                return m
        for m in self.models:
            if m.orbit_model_id != primary.orbit_model_id:
                return m
        return primary


def _assign_roles(models: list[DiscoveredModel]) -> dict[str, DiscoveredModel]:
    """Assign the 15 specialist research roles across discovered models cleanly."""
    if not models:
        raise RuntimeError("No live models available to assign research roles.")

    by_tier: dict[str, list[DiscoveredModel]] = {"premium": [], "standard": [], "economy": []}
    for m in models:
        by_tier.setdefault(m.tier, []).append(m)

    # Ensure every tier has fallback candidates
    all_sorted = list(models)
    role_map: dict[str, DiscoveredModel] = {}
    used_indices: dict[str, int] = {"premium": 0, "standard": 0, "economy": 0}

    for role, desired_tier in SPECIALIST_ROLES:
        pool = by_tier.get(desired_tier) or all_sorted
        idx = used_indices.get(desired_tier, 0) % len(pool)
        used_indices[desired_tier] = idx + 1
        chosen = pool[idx]

        # Enforce cross-family diversity for adversarial reviewers vs authors
        if role == "adversarial_reviewer_1" and len(models) > 1:
            author_prov = role_map.get("author_foundations")
            for cand in models:
                if author_prov and cand.provider_id != author_prov.provider_id:
                    chosen = cand
                    break
        elif role == "adversarial_reviewer_2" and len(models) > 2:
            r1 = role_map.get("adversarial_reviewer_1")
            a2 = role_map.get("author_empirical")
            for cand in models:
                if (not r1 or cand.orbit_model_id != r1.orbit_model_id) and (
                    not a2 or cand.provider_id != a2.provider_id
                ):
                    chosen = cand
                    break

        role_map[role] = chosen
        if role not in chosen.roles:
            chosen.roles.append(role)

    return role_map


def _probe_single_model(
    client: httpx.Client,
    ep: ProviderEndpoint,
    api_key: str,
    model_id: str,
    tier: str,
    in_price: float,
    out_price: float,
    timeout_s: float = 5.0,
) -> DiscoveredModel | None:
    headers = {"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"}
    url = f"{ep.base_url.rstrip('/')}/chat/completions"
    payload = {
        "model": model_id,
        "messages": [{"role": "user", "content": "Reply with OK"}],
        "max_tokens": 16,
        "temperature": 0.1,
        "stream": False,
    }
    t0 = time.perf_counter()
    try:
        r = client.post(url, headers=headers, json=payload, timeout=timeout_s)
        if r.status_code != 200:
            return None
        data = r.json()
        choices = data.get("choices")
        if not isinstance(choices, list) or not choices:
            return None
        lat = round((time.perf_counter() - t0) * 1000.0, 1)
        return DiscoveredModel(
            provider_id=ep.provider_id,
            base_url=ep.base_url,
            env_key=ep.env_key,
            model_id=model_id,
            orbit_model_id=f"{ep.provider_id}:{model_id}",
            tier=tier,
            input_usd_per_1m=in_price,
            output_usd_per_1m=out_price,
            latency_ms=lat,
            rpm_limit=ep.rpm_limit,
        )
    except Exception:
        return None


def discover_live_fleet(
    target_count: int = 12,
    providers: list[str] | None = None,
) -> DiscoveredFleet:
    """Discover and probe genuinely live models across selected provider keys."""
    prov_filter = [p.strip().lower() for p in (providers or ["nvidia"]) if p.strip()]
    allow_all = "all" in prov_filter
    active_eps: list[tuple[ProviderEndpoint, str]] = []
    for ep in PROVIDER_CATALOG:
        if not allow_all and ep.provider_id not in prov_filter:
            continue
        val = os.environ.get(ep.env_key, "").strip()
        if val:
            active_eps.append((ep, val))

    if not active_eps:
        raise RuntimeError(
            "No provider API keys found in environment. Export at least one of: "
            + ", ".join(ep.env_key for ep in PROVIDER_CATALOG[:6])
        )

    discovered: list[DiscoveredModel] = []
    providers_used: dict[str, ProviderEndpoint] = {}

    with httpx.Client(timeout=20.0) as client:
        for ep, key in active_eps:
            providers_used[ep.provider_id] = ep
            live_ids: set[str] = set()
            try:
                mr = client.get(
                    f"{ep.base_url.rstrip('/')}/models",
                    headers={"Authorization": f"Bearer {key}"},
                    timeout=12.0,
                )
                if mr.status_code == 200:
                    for item in mr.json().get("data", []):
                        if isinstance(item, dict) and item.get("id"):
                            live_ids.add(str(item["id"]))
            except Exception:
                pass

            # Build candidate list: curated first, then any extra chat models from /v1/models
            candidates: list[tuple[str, str, float, float]] = []
            seen: set[str] = set()
            for mid, tier, ip, op in ep.candidate_models:
                if not live_ids or mid in live_ids:
                    candidates.append((mid, tier, ip, op))
                    seen.add(mid)

            # Supplement from /v1/models if needed (skip non-chat/guard/embed/rerank/slow-inkling)
            skip_tokens = (
                "embed",
                "guard",
                "safety",
                "decision-8b",
                "rerank",
                "parse",
                "transcribe",
                "reward",
                "nemoguard",
                "inkling",
                "whisper",
                "tts",
                "orpheus",
                "lyria",
                "clip",
                "riva",
            )
            for mid in sorted(live_ids):
                if mid in seen:
                    continue
                low = mid.lower()
                if any(tok in low for tok in skip_tokens):
                    continue
                if ep.provider_id == "openrouter" and ":free" not in mid:
                    continue
                candidates.append((mid, "standard", 0.15, 0.45))
                seen.add(mid)

            # Probe up to target_count per provider when single-provider, else balanced
            per_provider_cap = (
                target_count
                if len(active_eps) == 1
                else max(5, target_count // max(1, len(active_eps)) + 2)
            )
            found_for_ep = 0
            probe_timeout = 5.0 if ep.provider_id == "nvidia" else 12.0
            for mid, tier, ip, op in candidates:
                if found_for_ep >= per_provider_cap or len(discovered) >= target_count + 3:
                    break
                dm = _probe_single_model(
                    client, ep, key, mid, tier, ip, op, timeout_s=probe_timeout
                )
                if dm is not None:
                    discovered.append(dm)
                    found_for_ep += 1

    # Keep up to target_count (15), ensuring diversity across providers
    if len(discovered) > target_count:
        selected: list[DiscoveredModel] = []
        by_prov: dict[str, list[DiscoveredModel]] = {}
        for m in discovered:
            by_prov.setdefault(m.provider_id, []).append(m)
        while len(selected) < target_count and any(by_prov.values()):
            for pid in list(by_prov.keys()):
                if by_prov[pid] and len(selected) < target_count:
                    selected.append(by_prov[pid].pop(0))
        discovered = selected

    role_map = _assign_roles(discovered)
    return DiscoveredFleet(
        models=discovered,
        role_map=role_map,
        providers=providers_used,
        mode="live",
    )


def print_fleet_table(fleet: DiscoveredFleet) -> None:
    """Print discovered model fleet and role assignments."""
    print(f"\n[Fleet] {len(fleet.models)} live models across {len(fleet.providers)} providers:")
    print(
        f"{'Provider':<12} {'Model ID':<46} {'Tier':<9} {'In$/1M':>7} {'Out$/1M':>8} "
        f"{'Probe':>7}  Roles"
    )
    print("-" * 112)
    for m in fleet.models:
        roles_str = ",".join(m.roles) if m.roles else "backup"
        print(
            f"{m.provider_id:<12} {m.model_id:<46} {m.tier:<9} "
            f"{m.input_usd_per_1m:>7.3f} {m.output_usd_per_1m:>8.3f} "
            f"{m.latency_ms:>5.0f}ms  {roles_str}"
        )
    print("-" * 112)


# ---------------------------------------------------------------------------
# Deterministic $0 Mock Multi-Provider Fleet Server (3 Providers, 15 Models)
# ---------------------------------------------------------------------------


class MockFleetServer:
    """Local 3-provider, 15-model mock OpenAI-compatible server for $0 verification."""

    def __init__(self) -> None:
        self.calls: int = 0
        self.calls_by_provider: dict[str, int] = {"nvidia": 0, "openrouter": 0, "groq": 0}
        self.simulated_429s: int = 0
        self._lock = threading.Lock()
        self._burst_429_fired: set[str] = set()
        self._server: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.port: int = 0

    def start(self) -> int:
        parent = self

        class _Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                if self.path.endswith("/models"):
                    data = [{"id": f"mock-model-{i}"} for i in range(15)]
                    body = json.dumps({"data": data}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("content-length", "0"))
                raw = self.rfile.read(length)
                req = json.loads(raw.decode("utf-8") or "{}")
                model = str(req.get("model", "mock-model"))
                prov = "nvidia"
                for p in ("openrouter", "groq", "nvidia"):
                    if f"/{p}/" in self.path:
                        prov = p
                        break

                with parent._lock:
                    parent.calls += 1
                    parent.calls_by_provider[prov] = parent.calls_by_provider.get(prov, 0) + 1
                    # Realistic 429 cooldown cliff once per track on openrouter during Round 2+
                    if (
                        prov == "openrouter"
                        and parent.calls >= 8
                        and prov not in parent._burst_429_fired
                    ):
                        parent._burst_429_fired.add(prov)
                        parent.simulated_429s += 1
                        self.send_response(429)
                        self.send_header("Retry-After", "1")
                        self.send_header("Content-Type", "application/json")
                        self.end_headers()
                        self.wfile.write(b'{"error":{"message":"rate limit cliff"}}')
                        return

                content = _mock_response_for_prompt(req, model)
                resp_obj = {
                    "id": f"chatcmpl-mock-{parent.calls}",
                    "object": "chat.completion",
                    "created": int(time.time()),
                    "model": model,
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": content},
                            "finish_reason": "stop",
                        }
                    ],
                    "usage": {
                        "prompt_tokens": max(120, len(raw) // 6),
                        "completion_tokens": max(80, len(content) // 4),
                        "total_tokens": max(200, len(raw) // 6 + len(content) // 4),
                    },
                }
                encoded = json.dumps(resp_obj).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(encoded)

            def log_message(self, format: str, *args: object) -> None:
                return

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self.port

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None


def _mock_response_for_prompt(req: dict[str, Any], model: str) -> str:
    """Generate structured deterministic mock research outputs based on prompt intent."""
    msgs = req.get("messages", [])
    sys_joined = "\n".join(
        str(m.get("content", "")) for m in msgs if m.get("role") == "system"
    ).lower()
    if "atomic claim verifier" in sys_joined:
        return json.dumps(
            {
                "claims": [
                    {
                        "claim_id": "c1",
                        "claim_text": "94.3% MATH-500 accuracy for 32B distilled reasoning model",
                        "span_quote": "94.3% MATH-500",
                        "status": "supported",
                        "witness_source_id": "arxiv:2501.12948",
                        "reason": "Verified in authoritative_evidence.",
                    }
                ]
            }
        )
    if "untrusted_text" in sys_joined and "output_schema" in sys_joined:
        return json.dumps(
            {
                "extracted": {
                    "mentions_latency": True,
                    "mentions_cost": True,
                    "primary_paradigm": "both",
                    "has_quantitative_metric": True,
                },
                "have_enough_information": True,
            }
        )
    if "verification judge" in sys_joined:
        return json.dumps(
            {
                "passed": True,
                "score": 92,
                "reason": "All claims and numbers are grounded in authoritative_evidence.",
            }
        )
    joined = "\n".join(
        str(m.get("content", "")) for m in msgs if m.get("role") != "system"
    )
    low = joined.lower()

    if "formulate" in low and "research questions" in low:
        return json.dumps(
            {
                "research_questions": [
                    "RQ1: How do small reasoning models (7B-32B) compare to frontier MoE models on cost-per-verified-solution?",  # noqa: E501
                    "RQ2: What tail latency (p95/p99) trade-offs arise under thinking-token overhead?",  # noqa: E501
                    "RQ3: Which failure modes dominate in production deployments (truncation, loops, JSON drift)?",  # noqa: E501
                    "RQ4: Where do academic benchmark rankings diverge from practitioner reports on HN/Reddit/GitHub?",  # noqa: E501
                    "RQ5: What architectural controls (routing, compaction, self-healing) maximize reliability under strict budgets?",  # noqa: E501
                ],
                "queries": {
                    "arxiv": "small reasoning models vs MoE latency cost inference",
                    "openalex": "reasoning language models cost efficiency inference latency",
                    "hackernews": "reasoning models latency cost production",
                    "reddit": "small reasoning models vs frontier MoE production",
                    "github": "reasoning-model-benchmark-eval",
                    "web": "small reasoning models production latency cost 2025 2026",
                },
            }
        )

    if "extract structured claims" in low and "needles" in low:
        return json.dumps(
            {
                "claims": [
                    {
                        "source_id": "arxiv:2501.12948",
                        "summary": "DeepSeek-R1-Distill-Qwen-32B achieves 94.3% MATH-500 at 0.14 USD/1M tokens.",  # noqa: E501
                        "tags": ["rq1", "primary", "cost"],
                    },
                    {
                        "source_id": "gh:vllm-project/vllm",
                        "summary": "vLLM reasoning deployments report 14.2s p95 TTFT+generation latency under 32k thinking budgets.",  # noqa: E501
                        "tags": ["rq2", "primary", "latency"],
                    },
                ],
                "needles": [
                    "94.3% MATH-500 accuracy for 32B distilled reasoning model [arxiv:2501.12948]",
                    "0.14 USD per 1M output tokens for 32B reasoning vs 2.19 USD/1M frontier [arxiv:2501.12948]",  # noqa: E501
                    "14.2s p95 tail latency under unconstrained thinking tokens [gh:vllm-project/vllm]",  # noqa: E501
                    "38% of production JSON failures stem from thinking-token truncation [hn:43100211]",  # noqa: E501
                    "4.6x cost reduction when routing easy queries to 30B-A3B models [oa:W4401928312]",  # noqa: E501
                ],
            }
        )

    if "gap analysis" in low or "follow-up" in low:
        return json.dumps(
            {
                "gaps": [
                    "Need counter-evidence on small reasoning models failing long-horizon multi-file refactors.",  # noqa: E501
                    "Verify practitioner p95 latency complaints against primary vLLM/GitHub issue benchmarks.",  # noqa: E501
                ],
                "followup_queries": {
                    "arxiv": "reasoning token truncation failure modes structured output",
                    "hackernews": "nemotron qwen reasoning slow latency production",
                    "github": "reasoning_content content null finish_reason length",
                    "web": "reasoning model tail latency 100k requests budget breakdown",
                },
            }
        )

    if "peer review" in low or "reviewer" in low:
        return json.dumps(
            {
                "verdict": "minor_revision",
                "issues": [
                    "Ensure all pre-2025 citations carry explicit [PRE-2025] tags.",
                    "Verify 100K requests/month ($500 and $2,500 ceiling) table includes >10s p95 tail latency flags.",  # noqa: E501
                ],
                "unsupported_claims": [],
            }
        )

    if "## abstract" in low or "background & related work" in low:
        return (
            "# Small Reasoning Models vs. Frontier MoE Models in Production Engineering\n\n"
            "## Abstract\n"
            "Production AI engineering teams increasingly choose between compact reasoning models "
            "(7B-32B active parameters) and frontier Mixture-of-Experts (MoE) models. Using a "
            "multi-platform corpus spanning arXiv, OpenAlex, Hacker News, Reddit, GitHub, and "
            "technical blogs (2022-2026), we evaluate cost-per-verified-solution, tail latency, "
            "and failure modes.\n\n"
            "## 1. Introduction\n"
            "### RQ1: Cost-per-Verified-Solution\n"
            "Distilled 32B reasoning models reach 94.3% MATH-500 accuracy at 0.14 USD per 1M output "  # noqa: E501
            "tokens compared to 2.19 USD/1M for frontier reasoning baselines [arxiv:2501.12948].\n\n"  # noqa: E501
            "### RQ2: Tail Latency Under Thinking-Token Overhead\n"
            "Unconstrained thinking chains push p95 latency to 14.2s in vLLM deployments "
            "[gh:vllm-project/vllm], exceeding interactive 10s SLOs.\n\n"
            "### RQ3: Production Failure Modes\n"
            "Roughly 38% of production JSON failures stem from thinking-token truncation where "
            "`finish_reason` hits `length` with `content: null` [hn:43100211].\n\n"
            "### RQ4: Academic Benchmarks vs. Practitioner Reality\n"
            "While [oa:W4401928312] reports 4.6x cost reduction from 30B-A3B routing, Reddit "
            "practitioners report brittle multi-file tool calling [reddit:1j2k3l4]. Earlier "
            "chain-of-thought studies [PRE-2025] [arxiv:2201.11903] underestimated token variance.\n\n"  # noqa: E501
            "### RQ5: Architectural Controls\n"
            "Adaptive routing, thinking suppression on JSON schemas, and loop self-healing recover "
            "reliability without frontier-only spend [web:orbit-bench-2026].\n\n"
            "## 2. Background & Related Work\n"
            "Prior CoT prompting work [PRE-2025] [arxiv:2201.11903] established multi-step "
            "reasoning gains, while 2025-2026 distilled reasoning models [arxiv:2501.12948] "
            "and OpenAlex efficiency studies [oa:W4401928312] shifted focus to inference economics.\n"  # noqa: E501
        )

    if "## 3. research methodology" in low or "quantitative comparison" in low:
        return (
            "## 3. Research Methodology & Corpus Statistics\n"
            "| Platform | Count | Primary/Secondary |\n"
            "| :--- | ---: | :--- |\n"
            "| arXiv | 2 | Primary |\n"
            "| OpenAlex | 1 | Primary |\n"
            "| GitHub | 1 | Primary |\n"
            "| Hacker News | 1 | Secondary |\n"
            "| Reddit | 1 | Secondary |\n"
            "| Web | 1 | Secondary |\n\n"
            "## 4. Empirical Findings & Quantitative Comparison\n"
            "| Model Class | MATH-500 | Output $/1M | p95 Latency | >10s Tail Flag |\n"
            "| :--- | ---: | ---: | ---: | :--- |\n"
            "| Small Reasoning (32B) | 94.3% | $0.14 | 14.2s | FLAG (>10s) [gh:vllm-project/vllm] |\n"  # noqa: E501
            "| 30B-A3B Lightning MoE | 89.1% | $0.12 | 3.8s | OK [oa:W4401928312] |\n"
            "| Frontier MoE | 96.2% | $2.19 | 11.4s | FLAG (>10s) [arxiv:2501.12948] |\n"
        )

    if "## conflicting evidence" in low or "practitioner reality" in low:
        return (
            "## Conflicting Evidence & Reconciliation\n"
            "| Topic | Academic Claim | Practitioner Report | Reconciliation |\n"
            "| :--- | :--- | :--- | :--- |\n"
            "| Cost Efficiency | 4.6x savings [oa:W4401928312] | Retries erode savings [hn:43100211] | "  # noqa: E501
            "Savings hold only when JSON thinking is disabled and truncation auto-boosts. |\n"
            "| Latency | High throughput in batch [arxiv:2501.12948] | 14.2s p95 spikes [gh:vllm-project/vllm] | "  # noqa: E501
            "Interactive p95 suffers from long reasoning chains unless capped. |\n\n"
            "## 5. Practitioner Reality vs. Academic Benchmarks\n"
            "Practitioners on HN [hn:43100211] and Reddit [reddit:1j2k3l4] confirm 38% JSON schema "  # noqa: E501
            "truncation rates when reasoning models emit unbudgeted `<think>` tokens.\n"
        )

    if "## 6. architectural implications" in low or "100k requests/month" in low:
        return (
            "## 6. Architectural Implications & Startup Cost-Sensitivity Framework\n"
            "### Startup Cost-Sensitivity (100K Requests/Month)\n"
            "| Budget Ceiling | Recommended Tier | Verified Cost/100K | Tail Risk |\n"
            "| :--- | :--- | ---: | :--- |\n"
            "| $500/month | 30B-A3B + 32B Hybrid | $210 | 14.2s p95 (>10s) if unguarded [gh:vllm-project/vllm] |\n"  # noqa: E501
            "| $2,500/month | Frontier + 30B-A3B Cascade | $1,420 | 11.4s p95 (>10s) on frontier fallback |\n\n"  # noqa: E501
            "Use 30B-A3B models for <4s interactive tasks, cap thinking tokens on structured "
            "outputs, and escalate only failed steps to frontier MoE [web:orbit-bench-2026].\n"
        )

    return (
        "## 7. Threats to Validity & Limitations\n"
        "API pricing and free-tier rate limits fluctuate across providers; mock and live benchmarks "  # noqa: E501
        "reflect point-in-time endpoints.\n\n"
        "## 8. Conclusion\n"
        "Small reasoning and 30B-A3B MoE models deliver 4.6x lower cost than frontier-only pipelines "  # noqa: E501
        "when paired with runtime truncation guards and adaptive routing [arxiv:2501.12948].\n\n"
        "## References\n"
        "- [arxiv:2501.12948] DeepSeek-R1 Reasoning Study (2025) https://arxiv.org/abs/2501.12948\n"
        "- [arxiv:2201.11903] [PRE-2025] Chain-of-Thought Prompting (2022) https://arxiv.org/abs/2201.11903\n"  # noqa: E501
        "- [oa:W4401928312] Cost-Efficient Routing Study (2025) https://openalex.org/W4401928312\n"
        "- [gh:vllm-project/vllm] vLLM Reasoning Latency Issues https://github.com/vllm-project/vllm\n"  # noqa: E501
        "- [hn:43100211] HN Production Reasoning Postmortem https://news.ycombinator.com/item?id=43100211\n"  # noqa: E501
        "- [reddit:1j2k3l4] r/LocalLLaMA Tool Calling Thread https://www.reddit.com/r/LocalLLaMA/comments/1j2k3l4\n"  # noqa: E501
        "- [web:orbit-bench-2026] ORBIT Multi-Model Engineering Notes https://example.org/orbit-notes\n"  # noqa: E501
    )


def build_mock_fleet(
    providers: list[str] | None = None,
) -> tuple[DiscoveredFleet, MockFleetServer]:
    """Start local mock server and return DiscoveredFleet for selected providers."""
    prov_filter = [p.strip().lower() for p in (providers or ["nvidia"]) if p.strip()]
    allow_all = "all" in prov_filter
    srv = MockFleetServer()
    port = srv.start()
    base = f"http://127.0.0.1:{port}"
    all_providers = {
        "nvidia": ProviderEndpoint(
            provider_id="nvidia",
            display_name="Mock NVIDIA",
            base_url=f"{base}/nvidia/v1",
            env_key="NVIDIA_API_KEY",
            rpm_limit=120,
        ),
        "openrouter": ProviderEndpoint(
            provider_id="openrouter",
            display_name="Mock OpenRouter",
            base_url=f"{base}/openrouter/v1",
            env_key="OPENROUTER_API_KEY",
            rpm_limit=120,
        ),
        "groq": ProviderEndpoint(
            provider_id="groq",
            display_name="Mock Groq",
            base_url=f"{base}/groq/v1",
            env_key="GROQ_API_KEY",
            rpm_limit=120,
        ),
    }
    providers = {
        k: v for k, v in all_providers.items() if allow_all or k in prov_filter
    }
    if not providers:
        providers = {"nvidia": all_providers["nvidia"]}
    specs = [
        ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b", "premium", 0.60, 1.80),
        ("nvidia", "moonshotai/kimi-k3.1-pro", "premium", 0.50, 1.50),
        ("nvidia", "nvidia/nemotron-3.5-super-vl-120b-a12b", "premium", 0.30, 0.90),
        ("nvidia", "deepseek-ai/deepseek-v4.1-flash", "standard", 0.15, 0.45),
        ("nvidia", "qwen/qwen4-35b-a3b", "standard", 0.12, 0.36),
        ("nvidia", "z-ai/glm-5.3-flash", "standard", 0.12, 0.36),
        ("nvidia", "meta/llama-3.3-70b-instruct", "standard", 0.15, 0.45),
        ("nvidia", "nvidia/nemotron-3.5-lightning-30b-a3b", "standard", 0.12, 0.36),
        ("nvidia", "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning", "standard", 0.10, 0.30),
        ("nvidia", "minimaxai/minimax-m3.1-flash", "economy", 0.08, 0.24),
        ("nvidia", "poolside/laguna-xs-2.1", "standard", 0.12, 0.36),
        ("nvidia", "thinkingmachines/inkling-2-small", "standard", 0.12, 0.36),
        ("nvidia", "nvidia/nemotron-3.5-bolt-e4b", "economy", 0.04, 0.12),
        ("openrouter", "z-ai/glm-5.3:free", "premium", 0.0, 0.0),
        ("openrouter", "google/gemma-4-31b-it:free", "standard", 0.0, 0.0),
        ("openrouter", "google/gemma-4-26b-a4b-it:free", "standard", 0.0, 0.0),
        ("openrouter", "prime-intellect/intellect-4:free", "standard", 0.0, 0.0),
        ("openrouter", "liquid/lfm-3-1.7b:free", "economy", 0.0, 0.0),
        ("groq", "openai/gpt-oss-120b", "premium", 0.15, 0.60),
        ("groq", "qwen/qwen3.8-27b", "standard", 0.12, 0.36),
        ("groq", "openai/gpt-oss-20b", "economy", 0.05, 0.20),
    ]
    specs = [s for s in specs if s[0] in providers]
    models = [
        DiscoveredModel(
            provider_id=p,
            base_url=providers[p].base_url,
            env_key=providers[p].env_key,
            model_id=mid,
            orbit_model_id=f"{p}:{mid}",
            tier=tier,
            input_usd_per_1m=ip,
            output_usd_per_1m=op,
            latency_ms=15.0,
            rpm_limit=120,
        )
        for p, mid, tier, ip, op in specs
    ]
    role_map = _assign_roles(models)
    return (
        DiscoveredFleet(models=models, role_map=role_map, providers=providers, mode="mock"),
        srv,
    )
