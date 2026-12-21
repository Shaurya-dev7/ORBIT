import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Archive, DollarSign, GitFork, Layers, Shield, Zap } from "lucide-react";
import { orbitApi } from "../api/client";
import { MetricCard } from "../components/MetricCard";
import {
  LatencyWaterfall,
  SpendVsSavedChart,
  TokenMixBar,
} from "../components/Charts";
import {
  formatBytes,
  formatCompactNumber,
  formatUsdFromNano,
} from "../lib/format";

const RANGES: ("1h" | "24h" | "7d")[] = ["1h", "24h", "7d"];

export default function AnalyticsPage() {
  const [range, setRange] = useState<"1h" | "24h" | "7d">("24h");

  const analyticsQuery = useQuery({
    queryKey: ["analytics", range],
    queryFn: () => orbitApi.getAnalyticsTimeseries(range),
    refetchInterval: 5000,
  });

  const data = analyticsQuery.data;
  const totals = data?.totals;
  const shield = data?.safety_shield;
  const totalSpent =
    (totals?.spent_measured_nano_usd ?? 0) + (totals?.spent_estimated_nano_usd ?? 0);

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold text-white">
            Analytics, Cost & Savings
          </h1>
          <p className="mt-0.5 text-xs text-[#94A3B8]">
            Measured vs. estimated spend, replay/cache avoidance, and Safety Shield telemetry.
          </p>
        </div>

        <div className="flex items-center gap-1 rounded-lg border border-[#1F2633] bg-[#11151E] p-1">
          {RANGES.map((r) => (
            <button
              key={r}
              type="button"
              onClick={() => setRange(r)}
              className={`rounded-md px-3 py-1 font-mono text-xs transition-colors ${
                range === r
                  ? "bg-[#3B82F6] text-white"
                  : "text-[#94A3B8] hover:text-white"
              }`}
            >
              {r}
            </button>
          ))}
        </div>
      </div>

      {/* Top KPIs */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
        <MetricCard
          label="Total Spend"
          value={formatUsdFromNano(totalSpent)}
          sublabel={`Measured ${formatUsdFromNano(
            totals?.spent_measured_nano_usd ?? 0
          )} · Est ${formatUsdFromNano(totals?.spent_estimated_nano_usd ?? 0)}`}
          icon={<DollarSign className="h-4 w-4" />}
        />
        <MetricCard
          label="Total Saved"
          value={formatUsdFromNano(totals?.total_saved_nano_usd ?? 0)}
          sublabel={`Replay ${formatUsdFromNano(
            totals?.saved_replay_nano_usd ?? 0
          )} · Cache ${formatUsdFromNano(totals?.saved_cache_nano_usd ?? 0)}`}
          delta="Avoided"
          deltaTone="emerald"
          icon={<Zap className="h-4 w-4" />}
        />
        <MetricCard
          label="Cost / Completed Task"
          value={formatUsdFromNano(totals?.cost_per_completed_task_nano_usd ?? 0)}
          sublabel={`${totals?.tasks_completed ?? 0} completed · ${totals?.tasks_failed ?? 0} failed`}
          icon={<Layers className="h-4 w-4" />}
        />
        <MetricCard
          label="Context Offloaded"
          value={formatBytes(totals?.context_offloaded_bytes ?? 0)}
          sublabel="Raw history trimmed into artifact pointers"
          icon={<Shield className="h-4 w-4" />}
        />
      </div>

      {/* Context & Tool Efficiency */}
      <section className="grid grid-cols-1 gap-5 md:grid-cols-2">
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium uppercase tracking-wider text-[#64748B]">
              Compaction Tokens Saved
            </span>
            <Archive className="h-4 w-4 text-[#34D399]" strokeWidth={1.5} />
          </div>
          <div className="mt-2 font-mono text-2xl font-semibold text-white tabular-nums">
            {formatCompactNumber(totals?.compaction_tokens_saved ?? 0)}
          </div>
          <p className="mt-1 font-mono text-xs text-[#94A3B8] tabular-nums">
            {totals?.compactions_triggered ?? 0} compactions ·{" "}
            {formatBytes(totals?.context_offloaded_bytes ?? 0)} archived reversibly
          </p>
        </div>
        <div className="rounded-xl border border-[#1F2738] bg-[#131722] p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium uppercase tracking-wider text-[#64748B]">
              Parallel Tool Batches
            </span>
            <GitFork className="h-4 w-4 text-[#60A5FA]" strokeWidth={1.5} />
          </div>
          <div className="mt-2 font-mono text-2xl font-semibold text-white tabular-nums">
            {formatCompactNumber(totals?.tool_batches_executed ?? 0)}
          </div>
          <p className="mt-1 font-mono text-xs text-[#94A3B8] tabular-nums">
            {formatCompactNumber(totals?.tool_batch_items_executed ?? 0)} concurrent read-only calls
          </p>
        </div>
      </section>

      {/* Charts Grid */}
      <div className="grid grid-cols-1 gap-6 xl:grid-cols-12">
        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-7">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Spend vs. Saved ({range})
          </h2>
          <SpendVsSavedChart buckets={data?.buckets ?? []} />
        </section>

        <section className="space-y-6 rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-5">
          <div>
            <h2 className="mb-3 text-sm font-semibold text-white">Token Mix</h2>
            <TokenMixBar
              inputTokens={totals?.input_tokens ?? 0}
              outputTokens={totals?.output_tokens ?? 0}
              cachedTokens={totals?.cached_tokens ?? 0}
            />
          </div>

          <div className="border-t border-[#1F2633] pt-4">
            <h3 className="mb-3 text-sm font-semibold text-white">
              Provider Latency & Spend
            </h3>
            <LatencyWaterfall providers={data?.by_provider ?? []} />
          </div>
        </section>
      </div>

      {/* Safety Shield & Model Breakdown */}
      <div className="grid grid-cols-1 gap-6 xl:grid-cols-12">
        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-4">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Safety Shield Counters
          </h2>
          <dl className="divide-y divide-[#1F2633]/60 text-xs">
            <div className="flex items-center justify-between py-2.5">
              <dt className="text-[#34D399] font-medium">Loops Auto-Healed</dt>
              <dd className="font-mono font-semibold text-[#34D399] tabular-nums">
                {shield?.loops_healed ?? 0}
              </dd>
            </div>
            <div className="flex items-center justify-between py-2.5">
              <dt className="text-[#94A3B8]">Steering Interventions</dt>
              <dd className="font-mono font-semibold text-white tabular-nums">
                {shield?.steering_interventions ?? 0}
              </dd>
            </div>
            {[
              ["Crashes Recovered", shield?.crashes_recovered ?? 0],
              ["OUTCOME_UNKNOWN Paused", shield?.outcome_unknown_paused ?? 0],
              ["Watchdog Loops Stopped", shield?.watchdog_loops_stopped ?? 0],
              ["Taint Blocks", shield?.taint_blocks ?? 0],
              ["MCP Rug-Pulls Quarantined", shield?.mcp_rugpulls_quarantined ?? 0],
              ["Capability Denials", shield?.capability_denials ?? 0],
              ["Provider Failovers", shield?.provider_failovers ?? 0],
            ].map(([label, val]) => (
              <div key={String(label)} className="flex items-center justify-between py-2.5">
                <dt className="text-[#94A3B8]">{label}</dt>
                <dd className="font-mono font-semibold text-white tabular-nums">
                  {val}
                </dd>
              </div>
            ))}
          </dl>
        </section>

        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-8">
          <h2 className="mb-3 text-sm font-semibold text-white">
            Model Usage & Cache / Replay Efficiency
          </h2>
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-[#1F2633] text-[11px] uppercase tracking-wider text-[#64748B]">
                  <th className="py-2 pr-4 font-medium">Model</th>
                  <th className="py-2 pr-4 font-medium">Provider</th>
                  <th className="py-2 pr-4 font-medium text-right">Calls</th>
                  <th className="py-2 pr-4 font-medium text-right">Tokens</th>
                  <th className="py-2 pr-4 font-medium text-right">Cache Hits</th>
                  <th className="py-2 pr-4 font-medium text-right">Replayed</th>
                  <th className="py-2 font-medium text-right">Spend</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[#1F2633]/60 font-mono">
                {(data?.by_model ?? []).map((m) => (
                  <tr key={`${m.provider}:${m.model}`}>
                    <td className="py-2.5 pr-4 text-white">{m.model}</td>
                    <td className="py-2.5 pr-4 text-[#94A3B8]">{m.provider}</td>
                    <td className="py-2.5 pr-4 text-right tabular-nums">{m.calls}</td>
                    <td className="py-2.5 pr-4 text-right tabular-nums">
                      {formatCompactNumber(m.input_tokens + m.output_tokens)}
                    </td>
                    <td className="py-2.5 pr-4 text-right text-[#34D399] tabular-nums">
                      {m.cache_hits}
                    </td>
                    <td className="py-2.5 pr-4 text-right text-[#60A5FA] tabular-nums">
                      {m.replayed_calls}
                    </td>
                    <td className="py-2.5 text-right tabular-nums">
                      {formatUsdFromNano(m.spent_nano_usd)}
                    </td>
                  </tr>
                ))}
                {(data?.by_model ?? []).length === 0 && (
                  <tr>
                    <td colSpan={7} className="py-8 text-center font-sans text-[#64748B]">
                      No model calls recorded in this time window.
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        </section>
      </div>
    </div>
  );
}
