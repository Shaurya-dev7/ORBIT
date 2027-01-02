import { Link, useOutletContext } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  ArrowRight,
  Cpu,
  DollarSign,
  ShieldCheck,
  Zap,
} from "lucide-react";
import { ApiError, orbitApi } from "../api/client";
import type { StreamState } from "../hooks/useOrbitStream";
import { MetricCard } from "../components/MetricCard";
import { ProgressEtaBar } from "../components/ProgressEtaBar";
import { StatusBadge } from "../components/StatusBadge";
import { SpendVsSavedChart } from "../components/Charts";
import {
  formatCompactNumber,
  formatTimestamp,
  formatUsdFromNano,
  shortId,
} from "../lib/format";

export default function OverviewPage() {
  const stream = useOutletContext<StreamState | undefined>();
  const isUnauthorized = stream?.status === "unauthorized";
  const shouldRetry = (failureCount: number, err: unknown) =>
    !(err instanceof ApiError && err.status === 401) && failureCount < 2;

  const summaryQuery = useQuery({
    queryKey: ["dashboardSummary"],
    queryFn: orbitApi.dashboardSummary,
    retry: shouldRetry,
    refetchInterval: (q) =>
      isUnauthorized || (q.state.error instanceof ApiError && q.state.error.status === 401)
        ? false
        : 4000,
  });

  const workflowsQuery = useQuery({
    queryKey: ["workflows", 6],
    queryFn: () => orbitApi.listWorkflows(6),
    retry: shouldRetry,
    refetchInterval: (q) =>
      isUnauthorized || (q.state.error instanceof ApiError && q.state.error.status === 401)
        ? false
        : 3000,
  });

  const analyticsQuery = useQuery({
    queryKey: ["analytics", "24h"],
    queryFn: () => orbitApi.getAnalyticsTimeseries("24h"),
    retry: shouldRetry,
    refetchInterval: (q) =>
      isUnauthorized || (q.state.error instanceof ApiError && q.state.error.status === 401)
        ? false
        : 6000,
  });

  const summary = summaryQuery.data;
  const workflows = workflowsQuery.data?.workflows ?? [];
  const analytics = analyticsQuery.data;

  const shield = analytics?.safety_shield;
  const totalSafetySaves = shield
    ? shield.crashes_recovered +
      shield.outcome_unknown_paused +
      shield.watchdog_loops_stopped +
      shield.taint_blocks +
      shield.mcp_rugpulls_quarantined +
      shield.capability_denials +
      shield.provider_failovers +
      (shield.loops_healed ?? 0) +
      (shield.steering_interventions ?? 0)
    : 0;

  const recentEvents =
    stream && stream.events.length > 0 ? stream.events : (summary?.recent_events ?? []);

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold tracking-tight text-white">
            Kernel Operations Overview
          </h1>
          <p className="mt-0.5 text-xs text-[#94A3B8]">
            Live execution telemetry, replay savings, and fault-isolation posture.
          </p>
        </div>
        {summary?.health && (
          <div className="flex items-center gap-2 rounded-lg border border-[#1F2633] bg-[#11151E] px-3 py-1.5 font-mono text-[11px] text-[#94A3B8]">
            <span>v{summary.health.version}</span>
            <span>·</span>
            <span>{summary.health.storage?.backend ?? "sqlite"}</span>
            <span>·</span>
            <span>
              {summary.workers_online} worker{summary.workers_online === 1 ? "" : "s"} online
            </span>
          </div>
        )}
      </div>

      {/* KPI Strip */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
        <MetricCard
          label="Active Tasks"
          value={String(summary?.active_tasks_count ?? 0)}
          sublabel={`${summary?.queued_tasks_count ?? 0} queued · ${summary?.paused_tasks_count ?? 0} paused`}
          delta={`${summary?.completed_tasks_count ?? 0} done`}
          deltaTone="blue"
          icon={<Activity className="h-4 w-4" />}
        />
        <MetricCard
          label="Token Throughput"
          value={
            analytics
              ? `${analytics.totals.tokens_per_sec_recent.toFixed(1)} tok/s`
              : "0.0 tok/s"
          }
          sublabel={
            analytics
              ? `${formatCompactNumber(analytics.totals.input_tokens + analytics.totals.output_tokens)} tokens (24h)`
              : "Loading usage..."
          }
          icon={<Zap className="h-4 w-4" />}
        />
        <MetricCard
          label="Cost Saved (24h)"
          value={formatUsdFromNano(analytics?.totals.total_saved_nano_usd ?? 0)}
          sublabel={`Spent ${formatUsdFromNano(
            (analytics?.totals.spent_measured_nano_usd ?? 0) +
              (analytics?.totals.spent_estimated_nano_usd ?? 0)
          )}`}
          delta="Replay + Cache"
          deltaTone="emerald"
          icon={<DollarSign className="h-4 w-4" />}
        />
        <MetricCard
          label="Safety Interceptions"
          value={String(totalSafetySaves)}
          sublabel={`${shield?.loops_healed ?? 0} loops healed · ${shield?.crashes_recovered ?? 0} recoveries · ${shield?.steering_interventions ?? 0} steered`}
          delta={
            (summary?.pending_approvals_count ?? 0) > 0
              ? `${summary?.pending_approvals_count} pending`
              : "All clear"
          }
          deltaTone={(summary?.pending_approvals_count ?? 0) > 0 ? "amber" : "emerald"}
          icon={<ShieldCheck className="h-4 w-4" />}
        />
      </div>

      {/* Main Split: Active Workflows + Spend vs Saved Chart */}
      <div className="grid grid-cols-1 gap-6 xl:grid-cols-12">
        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-7">
          <div className="mb-4 flex items-center justify-between">
            <div>
              <h2 className="text-sm font-semibold text-white">
                Workflows & Live Progress
              </h2>
              <p className="text-xs text-[#64748B]">
                Real-time completion percentage and honest ETA per workflow
              </p>
            </div>
            <Link
              to="/workflows"
              className="inline-flex items-center gap-1 text-xs font-medium text-[#60A5FA] hover:text-[#93C5FD]"
            >
              View all
              <ArrowRight className="h-3.5 w-3.5" />
            </Link>
          </div>

          {workflows.length === 0 ? (
            <div className="rounded-lg border border-dashed border-[#1F2633] px-4 py-10 text-center">
              <p className="text-sm text-[#94A3B8]">No workflows recorded yet.</p>
              <p className="mt-1 text-xs text-[#64748B]">
                Click &ldquo;Simulate Workflow&rdquo; in the top bar to run a $0 multi-agent trace.
              </p>
            </div>
          ) : (
            <div className="space-y-3">
              {workflows.map((wf) => (
                <div
                  key={wf.workflow_id}
                  className="rounded-lg border border-[#1F2633] bg-[#0D1017] p-3.5"
                >
                  <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2.5">
                      <span className="font-mono text-xs font-medium text-white">
                        wf:{shortId(wf.workflow_id, 12)}
                      </span>
                      <StatusBadge status={wf.status} />
                    </div>
                    <div className="flex items-center gap-3 font-mono text-[11px] text-[#94A3B8] tabular-nums">
                      <span>Spent {formatUsdFromNano(wf.spent_nano_usd)}</span>
                      <span className="text-[#34D399]">
                        Saved {formatUsdFromNano(wf.saved_nano_usd)}
                      </span>
                    </div>
                  </div>
                  <ProgressEtaBar
                    progressPct={wf.progress_pct}
                    elapsedMs={wf.elapsed_ms}
                    etaMs={wf.eta_ms}
                    status={wf.status}
                    completedTasks={wf.completed_tasks}
                    totalTasks={wf.total_tasks}
                  />
                  {wf.active_agents.length > 0 && (
                    <div className="mt-2.5 flex flex-wrap gap-2">
                      {wf.active_agents.slice(0, 3).map((agent) => (
                        <Link
                          key={agent.task_id}
                          to={`/tasks/${agent.task_id}`}
                          className="inline-flex items-center gap-1.5 rounded border border-[#1F2633] bg-[#11151E] px-2 py-1 font-mono text-[11px] text-[#94A3B8] hover:border-[#3B82F6]/40 hover:text-white"
                        >
                          <Cpu className="h-3 w-3 text-[#60A5FA]" />
                          <span>{shortId(agent.task_id, 8)}</span>
                          <span className="text-[#64748B]">e{agent.attempt_epoch}</span>
                          {agent.current_step && (
                            <span className="text-[#34D399]">· {agent.current_step}</span>
                          )}
                        </Link>
                      ))}
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5 xl:col-span-5">
          <div className="mb-4 flex items-center justify-between">
            <div>
              <h2 className="text-sm font-semibold text-white">
                Spend vs. Saved (24h)
              </h2>
              <p className="text-xs text-[#64748B]">
                Hourly spend compared against replay & cache avoidance
              </p>
            </div>
            <Link
              to="/analytics"
              className="inline-flex items-center gap-1 text-xs font-medium text-[#60A5FA] hover:text-[#93C5FD]"
            >
              Deep dive
              <ArrowRight className="h-3.5 w-3.5" />
            </Link>
          </div>
          <SpendVsSavedChart buckets={analytics?.buckets ?? []} />
        </section>
      </div>

      {/* Live Causal Event Stream */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <div className="mb-3 flex items-center justify-between">
          <div>
            <h2 className="text-sm font-semibold text-white">
              Live Kernel Event Journal
            </h2>
            <p className="text-xs text-[#64748B]">
              Append-only causal events streamed over tenant-scoped SSE
            </p>
          </div>
          <span className="font-mono text-[11px] text-[#64748B] tabular-nums">
            {recentEvents.length} events shown
          </span>
        </div>

        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-[#1F2633] text-[11px] uppercase tracking-wider text-[#64748B]">
                <th className="py-2 pr-4 font-medium">Seq</th>
                <th className="py-2 pr-4 font-medium">Time</th>
                <th className="py-2 pr-4 font-medium">Event Kind</th>
                <th className="py-2 pr-4 font-medium">Task</th>
                <th className="py-2 pr-4 font-medium">Epoch</th>
                <th className="py-2 font-medium">Mode</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#1F2633]/60 font-mono">
              {recentEvents.slice(0, 12).map((ev) => (
                <tr key={ev.seq_id} className="hover:bg-[#161B26]/50">
                  <td className="py-2 pr-4 text-[#64748B] tabular-nums">#{ev.seq_id}</td>
                  <td className="py-2 pr-4 text-[#94A3B8] tabular-nums">
                    {formatTimestamp(ev.ts)}
                  </td>
                  <td className="py-2 pr-4 text-[#F1F5F9]">{ev.kind}</td>
                  <td className="py-2 pr-4">
                    {ev.task_id ? (
                      <Link
                        to={`/tasks/${ev.task_id}`}
                        className="text-[#60A5FA] hover:underline"
                      >
                        {shortId(ev.task_id, 10)}
                      </Link>
                    ) : (
                      <span className="text-[#64748B]">-</span>
                    )}
                  </td>
                  <td className="py-2 pr-4 text-[#94A3B8] tabular-nums">
                    {ev.attempt_epoch ?? "-"}
                  </td>
                  <td className="py-2 text-[#94A3B8]">{ev.execution_mode}</td>
                </tr>
              ))}
              {recentEvents.length === 0 && (
                <tr>
                  <td colSpan={6} className="py-6 text-center font-sans text-[#64748B]">
                    Waiting for kernel events...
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
