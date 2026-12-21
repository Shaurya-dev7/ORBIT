import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { m } from "motion/react";
import {
  Activity,
  CheckCircle2,
  Clock,
  Globe,
  KeyRound,
  Plus,
  ShieldAlert,
} from "lucide-react";
import { orbitApi } from "../api/client";
import type { ProviderResponse } from "../api/types";
import { StatusBadge } from "../components/StatusBadge";
import { useOrbitStream } from "../hooks/useOrbitStream";
import { formatUsdFromNano } from "../lib/format";

type ProviderFilter = "all" | "configured" | "local" | "degraded" | "unconfigured";

function isProviderConfigured(p: ProviderResponse): boolean {
  return Boolean(p.configured ?? p.credential_configured);
}

function isProviderLocal(p: ProviderResponse): boolean {
  return p.auth_scheme?.kind === "none";
}

function isProviderDegraded(p: ProviderResponse): boolean {
  if (!p.health) return false;
  return p.health.circuit_state !== "closed" || p.health.error_rate > 0;
}

export default function ProvidersPage() {
  const queryClient = useQueryClient();
  const [filter, setFilter] = useState<ProviderFilter>("all");
  const [showAdd, setShowAdd] = useState(false);
  const [providerId, setProviderId] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [protocol, setProtocol] = useState("open_ai_compatible");
  const [baseUrl, setBaseUrl] = useState("https://api.example.com/v1");
  const [defaultRpm, setDefaultRpm] = useState("60");
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());

  const providersQuery = useQuery({
    queryKey: ["providers"],
    queryFn: orbitApi.listProviders,
    refetchInterval: 10_000,
  });

  const modelsQuery = useQuery({
    queryKey: ["models"],
    queryFn: orbitApi.listModels,
  });

  const stream = useOrbitStream(20);
  const latestHealthSeq = useMemo(
    () =>
      stream.events.find((ev) => ev.kind === "provider_health_changed")?.seq_id ?? 0,
    [stream.events]
  );

  useEffect(() => {
    if (latestHealthSeq > 0) {
      void queryClient.invalidateQueries({ queryKey: ["providers"] });
    }
  }, [latestHealthSeq, queryClient]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  const registerMutation = useMutation({
    mutationFn: () =>
      orbitApi.registerProvider({
        provider_id: providerId.trim(),
        display_name: displayName.trim() || providerId.trim(),
        protocol,
        base_url: baseUrl.trim(),
        default_rpm: Number(defaultRpm) || undefined,
      }),
    onSuccess: () => {
      setErrorMsg(null);
      setShowAdd(false);
      setProviderId("");
      setDisplayName("");
      void queryClient.invalidateQueries({ queryKey: ["providers"] });
    },
    onError: (err) => {
      setErrorMsg(err instanceof Error ? err.message : "Failed to register provider");
    },
  });

  const providers = useMemo(
    () => providersQuery.data?.providers ?? [],
    [providersQuery.data]
  );
  const models = modelsQuery.data?.models ?? [];
  const elapsedSecs =
    providersQuery.dataUpdatedAt > 0
      ? Math.max(0, Math.floor((nowMs - providersQuery.dataUpdatedAt) / 1000))
      : 0;

  const summary = useMemo(() => {
    let configured = 0;
    let healthyCircuits = 0;
    let coolingDown = 0;
    let ewmaSum = 0;
    let ewmaCount = 0;

    for (const p of providers) {
      if (isProviderConfigured(p)) configured += 1;
      if (p.health) {
        if (p.health.circuit_state === "closed") {
          healthyCircuits += 1;
        } else if (p.health.circuit_state === "open") {
          coolingDown += 1;
        }
        if (p.health.total_requests > 0 && Number.isFinite(p.health.ewma_latency_ms)) {
          ewmaSum += p.health.ewma_latency_ms;
          ewmaCount += 1;
        }
      }
    }

    return {
      configured,
      healthyCircuits,
      coolingDown,
      avgEwmaMs: ewmaCount > 0 ? Math.round(ewmaSum / ewmaCount) : null,
    };
  }, [providers]);

  const filteredProviders = useMemo(() => {
    return providers.filter((p) => {
      if (filter === "configured") return isProviderConfigured(p);
      if (filter === "local") return isProviderLocal(p);
      if (filter === "degraded") return isProviderDegraded(p);
      if (filter === "unconfigured") return !isProviderConfigured(p);
      return true;
    });
  }, [providers, filter]);

  const filterPills: { key: ProviderFilter; label: string; count: number }[] = [
    { key: "all", label: "All", count: providers.length },
    {
      key: "configured",
      label: "Configured",
      count: providers.filter(isProviderConfigured).length,
    },
    {
      key: "local",
      label: "Local",
      count: providers.filter(isProviderLocal).length,
    },
    {
      key: "degraded",
      label: "Degraded",
      count: providers.filter(isProviderDegraded).length,
    },
    {
      key: "unconfigured",
      label: "Unconfigured",
      count: providers.filter((p) => !isProviderConfigured(p)).length,
    },
  ];

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold text-white">
            Universal LLM Providers & Model Catalog
          </h1>
          <p className="mt-0.5 text-xs text-[#94A3B8]">
            24 built-in presets plus custom OpenAI-compatible or Anthropic endpoints with live Peak-EWMA and circuit health.
          </p>
        </div>
        <button
          type="button"
          onClick={() => setShowAdd((v) => !v)}
          className="inline-flex items-center gap-1.5 rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
        >
          <Plus className="h-3.5 w-3.5" strokeWidth={1.5} />
          Register Custom Provider
        </button>
      </div>

      {/* Live Health Summary Strip */}
      <section className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-3.5">
          <div className="text-[11px] font-medium uppercase tracking-wider text-[#64748B]">
            Configured
          </div>
          <div className="mt-1 font-mono text-xl font-semibold text-white tabular-nums">
            {summary.configured}
            <span className="ml-1 text-xs font-normal text-[#64748B]">
              / {providers.length}
            </span>
          </div>
        </div>
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-3.5">
          <div className="text-[11px] font-medium uppercase tracking-wider text-[#64748B]">
            Healthy Circuits
          </div>
          <div className="mt-1 font-mono text-xl font-semibold text-[#34D399] tabular-nums">
            {summary.healthyCircuits}
          </div>
        </div>
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-3.5">
          <div className="text-[11px] font-medium uppercase tracking-wider text-[#64748B]">
            Cooling Down
          </div>
          <div
            className={`mt-1 font-mono text-xl font-semibold tabular-nums ${
              summary.coolingDown > 0 ? "text-[#FB7185]" : "text-white"
            }`}
          >
            {summary.coolingDown}
          </div>
        </div>
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-3.5">
          <div className="text-[11px] font-medium uppercase tracking-wider text-[#64748B]">
            Avg EWMA Latency
          </div>
          <div className="mt-1 font-mono text-xl font-semibold text-white tabular-nums">
            {summary.avgEwmaMs !== null ? `${summary.avgEwmaMs} ms` : "—"}
          </div>
        </div>
      </section>

      {/* Filter Pills */}
      <div className="flex flex-wrap items-center gap-2">
        {filterPills.map((pill) => {
          const active = filter === pill.key;
          return (
            <button
              key={pill.key}
              type="button"
              onClick={() => setFilter(pill.key)}
              className={`inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                active
                  ? "border-[#3B82F6] bg-[#3B82F6]/15 text-white"
                  : "border-[#1F2738] bg-[#131722] text-[#94A3B8] hover:border-[#2C3547] hover:text-white"
              }`}
            >
              <span>{pill.label}</span>
              <span className="font-mono text-[11px] text-[#64748B] tabular-nums">
                {pill.count}
              </span>
            </button>
          );
        })}
      </div>

      {showAdd && (
        <div className="rounded-xl border border-[#2C3547] bg-[#131722] p-4">
          <h2 className="text-sm font-semibold text-white">
            Register Custom Provider Endpoint
          </h2>
          <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
            <input
              value={providerId}
              onChange={(e) => setProviderId(e.target.value)}
              placeholder="provider_id (e.g. my-vllm)"
              className="rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <input
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
              placeholder="Display Name"
              className="rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-1.5 text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <select
              value={protocol}
              onChange={(e) => setProtocol(e.target.value)}
              className="rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            >
              <option value="open_ai_compatible">open_ai_compatible</option>
              <option value="anthropic_messages">anthropic_messages</option>
            </select>
            <input
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="https://.../v1"
              className="rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <input
              value={defaultRpm}
              onChange={(e) => setDefaultRpm(e.target.value)}
              placeholder="RPM"
              className="rounded-md border border-[#1F2738] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
          </div>
          {errorMsg && <p className="mt-2 text-xs text-[#FB7185]">{errorMsg}</p>}
          <div className="mt-3 flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowAdd(false)}
              className="rounded-md border border-[#1F2738] px-3 py-1.5 text-xs text-[#94A3B8]"
            >
              Cancel
            </button>
            <button
              type="button"
              onClick={() => registerMutation.mutate()}
              disabled={!providerId.trim() || registerMutation.isPending}
              className="rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white disabled:opacity-50"
            >
              Save Provider
            </button>
          </div>
        </div>
      )}

      {/* Providers Grid */}
      <section className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
        {filteredProviders.map((p) => {
          const configured = isProviderConfigured(p);
          const h = p.health;
          const liveCooldown = h
            ? Math.max(0, h.cooldown_remaining_secs - elapsedSecs)
            : 0;
          const ewmaMs =
            h && h.total_requests > 0 ? Math.round(h.ewma_latency_ms) : null;
          const latencyPct =
            ewmaMs !== null ? Math.min(100, Math.max(4, (ewmaMs / 1200) * 100)) : 0;

          return (
            <m.div
              key={p.provider_id}
              initial={{ opacity: 0, y: 6 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.18 }}
              className="rounded-xl border border-[#1F2738] bg-[#131722] p-4"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Globe className="h-4 w-4 text-[#60A5FA]" strokeWidth={1.5} />
                  <div>
                    <h3 className="text-sm font-semibold text-white">
                      {p.display_name}
                    </h3>
                    <p className="font-mono text-[11px] text-[#64748B]">
                      {p.provider_id} · {p.protocol}
                    </p>
                  </div>
                </div>
                {configured ? (
                  <span className="inline-flex items-center gap-1 rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 font-mono text-[10px] text-[#34D399]">
                    <CheckCircle2 className="h-3 w-3" strokeWidth={1.5} />
                    Key Ready
                  </span>
                ) : (
                  <span className="inline-flex items-center gap-1 rounded border border-[#1F2738] bg-[#0B0D12] px-2 py-0.5 font-mono text-[10px] text-[#64748B]">
                    <KeyRound className="h-3 w-3" strokeWidth={1.5} />
                    No Key
                  </span>
                )}
              </div>

              {/* Live Circuit & Remaining Quota Pills */}
              {h && (
                <div className="mt-3 flex flex-wrap items-center gap-2">
                  {h.circuit_state === "closed" && (
                    <span className="inline-flex items-center gap-1 rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 font-mono text-[10px] text-[#34D399]">
                      <Activity className="h-3 w-3" strokeWidth={1.5} />
                      Closed
                    </span>
                  )}
                  {h.circuit_state === "open" && (
                    <span className="inline-flex items-center gap-1 rounded border border-[#F43F5E]/30 bg-[#F43F5E]/10 px-2 py-0.5 font-mono text-[10px] text-[#FB7185] tabular-nums">
                      <Clock className="h-3 w-3" strokeWidth={1.5} />
                      Open · {liveCooldown}s
                    </span>
                  )}
                  {h.circuit_state === "half_open" && (
                    <span className="inline-flex items-center gap-1 rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-2 py-0.5 font-mono text-[10px] text-[#FBBF24]">
                      <ShieldAlert className="h-3 w-3" strokeWidth={1.5} />
                      Half-Open Probe
                    </span>
                  )}
                  {h.remaining_requests != null && (
                    <span className="rounded border border-[#1F2738] bg-[#0B0D12] px-2 py-0.5 font-mono text-[10px] text-[#94A3B8] tabular-nums">
                      {h.remaining_requests} req left
                    </span>
                  )}
                </div>
              )}

              <p className="mt-2.5 truncate font-mono text-[11px] text-[#94A3B8]">
                {p.base_url}
              </p>

              {/* Latency & Load Metrics */}
              {h && (
                <div className="mt-3 space-y-2 border-t border-[#1F2738] pt-2.5">
                  <div className="flex items-center justify-between font-mono text-[11px] tabular-nums">
                    <span className="text-[#64748B]">EWMA Latency</span>
                    <span className="text-white">
                      {ewmaMs !== null ? `${ewmaMs} ms` : "—"}
                    </span>
                  </div>
                  {(h.ewma_ttft_ms != null || h.ewma_tpot_ms != null) && (
                    <div className="flex items-center justify-between font-mono text-[11px] text-[#94A3B8] tabular-nums">
                      <span>TTFT / TPOT</span>
                      <span>
                        {h.ewma_ttft_ms != null ? `${Math.round(h.ewma_ttft_ms)} ms` : "—"}
                        {" / "}
                        {h.ewma_tpot_ms != null ? `${h.ewma_tpot_ms.toFixed(1)} ms/tok` : "—"}
                      </span>
                    </div>
                  )}
                  <div className="h-1 w-full overflow-hidden rounded-full bg-[#0B0D12]">
                    <div
                      className="h-full rounded-full bg-[#3B82F6] transition-all"
                      style={{ width: `${latencyPct}%` }}
                    />
                  </div>
                  <div className="grid grid-cols-3 gap-2 pt-1 font-mono text-[11px] tabular-nums">
                    <div>
                      <div className="text-[10px] text-[#64748B]">Err Rate</div>
                      <div
                        className={
                          h.error_rate > 0 ? "text-[#FBBF24]" : "text-[#94A3B8]"
                        }
                      >
                        {(h.error_rate * 100).toFixed(1)}%
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-[#64748B]">In-Flight</div>
                      <div className="text-[#94A3B8]">{h.in_flight}</div>
                    </div>
                    <div>
                      <div className="text-[10px] text-[#64748B]">Req / 429</div>
                      <div className="text-[#94A3B8]">
                        {h.total_requests} / {h.total_rate_limits}
                      </div>
                    </div>
                  </div>
                </div>
              )}

              <div className="mt-3 flex items-center justify-between border-t border-[#1F2738] pt-2.5 font-mono text-[11px] text-[#64748B] tabular-nums">
                <span>RPM: {p.default_rpm ?? "unbounded"}</span>
                <span>{p.builtin ? "Built-in" : "Custom"}</span>
              </div>
            </m.div>
          );
        })}
      </section>

      {/* Registered Models */}
      <section className="rounded-xl border border-[#1F2738] bg-[#131722] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Registered Routing Models ({models.length})
        </h2>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-[#1F2738] text-[11px] uppercase tracking-wider text-[#64748B]">
                <th className="py-2 pr-4 font-medium">Model ID</th>
                <th className="py-2 pr-4 font-medium">Provider</th>
                <th className="py-2 pr-4 font-medium">Tier</th>
                <th className="py-2 pr-4 font-medium">Health</th>
                <th className="py-2 pr-4 font-medium text-right">Context</th>
                <th className="py-2 font-medium text-right">In / Out (1M tok)</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#1F2738]/60 font-mono">
              {models.map((m) => (
                <tr key={m.model_id}>
                  <td className="py-2.5 pr-4 text-white">{m.model_id}</td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{m.provider}</td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{m.cost_tier}</td>
                  <td className="py-2.5 pr-4">
                    <StatusBadge status={m.health} />
                  </td>
                  <td className="py-2.5 pr-4 text-right tabular-nums">
                    {m.context_window_tokens.toLocaleString()}
                  </td>
                  <td className="py-2.5 text-right tabular-nums text-[#94A3B8]">
                    {formatUsdFromNano(m.input_nano_usd_per_token * 1_000_000)} /{" "}
                    {formatUsdFromNano(m.output_nano_usd_per_token * 1_000_000)}
                  </td>
                </tr>
              ))}
              {models.length === 0 && (
                <tr>
                  <td colSpan={6} className="py-6 text-center font-sans text-[#64748B]">
                    No explicit routing models registered yet. Register models via POST /v1/models.
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}
