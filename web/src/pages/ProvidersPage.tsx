import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Globe, KeyRound, Plus } from "lucide-react";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";
import { formatUsdFromNano } from "../lib/format";

export default function ProvidersPage() {
  const queryClient = useQueryClient();
  const [showAdd, setShowAdd] = useState(false);
  const [providerId, setProviderId] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [protocol, setProtocol] = useState("open_ai_compatible");
  const [baseUrl, setBaseUrl] = useState("https://api.example.com/v1");
  const [defaultRpm, setDefaultRpm] = useState("60");
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const providersQuery = useQuery({
    queryKey: ["providers"],
    queryFn: orbitApi.listProviders,
  });

  const modelsQuery = useQuery({
    queryKey: ["models"],
    queryFn: orbitApi.listModels,
  });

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

  const providers = providersQuery.data?.providers ?? [];
  const models = modelsQuery.data?.models ?? [];

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold text-white">
            Universal LLM Providers & Model Catalog
          </h1>
          <p className="mt-0.5 text-xs text-[#94A3B8]">
            24 built-in presets plus custom OpenAI-compatible or Anthropic endpoints with SecretVault key isolation.
          </p>
        </div>
        <button
          type="button"
          onClick={() => setShowAdd((v) => !v)}
          className="inline-flex items-center gap-1.5 rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
        >
          <Plus className="h-3.5 w-3.5" />
          Register Custom Provider
        </button>
      </div>

      {showAdd && (
        <div className="rounded-xl border border-[#2C3547] bg-[#11151E] p-4">
          <h2 className="text-sm font-semibold text-white">
            Register Custom Provider Endpoint
          </h2>
          <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
            <input
              value={providerId}
              onChange={(e) => setProviderId(e.target.value)}
              placeholder="provider_id (e.g. my-vllm)"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <input
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
              placeholder="Display Name"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <select
              value={protocol}
              onChange={(e) => setProtocol(e.target.value)}
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            >
              <option value="open_ai_compatible">open_ai_compatible</option>
              <option value="anthropic_messages">anthropic_messages</option>
            </select>
            <input
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="https://.../v1"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <input
              value={defaultRpm}
              onChange={(e) => setDefaultRpm(e.target.value)}
              placeholder="RPM"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
          </div>
          {errorMsg && <p className="mt-2 text-xs text-[#FB7185]">{errorMsg}</p>}
          <div className="mt-3 flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowAdd(false)}
              className="rounded-md border border-[#1F2633] px-3 py-1.5 text-xs text-[#94A3B8]"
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
        {providers.map((p) => (
          <div
            key={p.provider_id}
            className="rounded-xl border border-[#1F2633] bg-[#11151E] p-4"
          >
            <div className="flex items-start justify-between gap-2">
              <div className="flex items-center gap-2">
                <Globe className="h-4 w-4 text-[#60A5FA]" />
                <div>
                  <h3 className="text-sm font-semibold text-white">
                    {p.display_name}
                  </h3>
                  <p className="font-mono text-[11px] text-[#64748B]">
                    {p.provider_id} · {p.protocol}
                  </p>
                </div>
              </div>
              {p.credential_configured ? (
                <span className="inline-flex items-center gap-1 rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 font-mono text-[10px] text-[#34D399]">
                  <CheckCircle2 className="h-3 w-3" />
                  Key Ready
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 rounded border border-[#1F2633] bg-[#0D1017] px-2 py-0.5 font-mono text-[10px] text-[#64748B]">
                  <KeyRound className="h-3 w-3" />
                  No Key
                </span>
              )}
            </div>

            <p className="mt-3 truncate font-mono text-[11px] text-[#94A3B8]">
              {p.base_url}
            </p>

            <div className="mt-3 flex items-center justify-between border-t border-[#1F2633] pt-2.5 font-mono text-[11px] text-[#64748B] tabular-nums">
              <span>RPM: {p.default_rpm ?? "unbounded"}</span>
              <span>{p.builtin ? "Built-in" : "Custom"}</span>
            </div>
          </div>
        ))}
      </section>

      {/* Registered Models */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <h2 className="mb-3 text-sm font-semibold text-white">
          Registered Routing Models ({models.length})
        </h2>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-[#1F2633] text-[11px] uppercase tracking-wider text-[#64748B]">
                <th className="py-2 pr-4 font-medium">Model ID</th>
                <th className="py-2 pr-4 font-medium">Provider</th>
                <th className="py-2 pr-4 font-medium">Tier</th>
                <th className="py-2 pr-4 font-medium">Health</th>
                <th className="py-2 pr-4 font-medium text-right">Context</th>
                <th className="py-2 font-medium text-right">In / Out (1M tok)</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#1F2633]/60 font-mono">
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
