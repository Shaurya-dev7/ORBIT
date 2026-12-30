import { useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Plus, RefreshCw } from "lucide-react";
import { orbitApi } from "../api/client";
import { ProgressEtaBar } from "../components/ProgressEtaBar";
import { StatusBadge } from "../components/StatusBadge";
import {
  formatCompactNumber,
  formatTimestamp,
  formatUsdFromNano,
  shortId,
} from "../lib/format";

const STATE_FILTERS = ["all", "running", "queued", "paused", "completed", "failed"];

export default function WorkflowsPage() {
  const queryClient = useQueryClient();
  const [statusFilter, setStatusFilter] = useState("all");
  const [showSubmit, setShowSubmit] = useState(false);
  const [agentId, setAgentId] = useState("");
  const [agentVersion, setAgentVersion] = useState("1.0.0");
  const [priority, setPriority] = useState("normal");
  const [submitError, setSubmitError] = useState<string | null>(null);

  const workflowsQuery = useQuery({
    queryKey: ["workflows", 50],
    queryFn: () => orbitApi.listWorkflows(50),
    refetchInterval: 3000,
  });

  const tasksQuery = useQuery({
    queryKey: ["tasks", statusFilter],
    queryFn: () =>
      orbitApi.listTasks(statusFilter === "all" ? undefined : statusFilter),
    refetchInterval: 3000,
  });

  const agentsQuery = useQuery({
    queryKey: ["agents"],
    queryFn: orbitApi.listAgents,
  });

  const submitMutation = useMutation({
    mutationFn: () =>
      orbitApi.submitTask({
        agent_id: agentId.trim(),
        agent_version: agentVersion.trim(),
        priority,
        input: { source: "web_console" },
      }),
    onSuccess: () => {
      setSubmitError(null);
      setShowSubmit(false);
      void queryClient.invalidateQueries({ queryKey: ["tasks"] });
      void queryClient.invalidateQueries({ queryKey: ["workflows"] });
    },
    onError: (err) => {
      setSubmitError(err instanceof Error ? err.message : "Failed to submit task");
    },
  });

  const workflows = workflowsQuery.data?.workflows ?? [];
  const tasks = tasksQuery.data?.tasks ?? [];
  const agents = agentsQuery.data?.agents ?? [];

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold text-white">Workflows & Task Ledger</h1>
          <p className="mt-0.5 text-xs text-[#94A3B8]">
            Track multi-agent DAG progress, active epochs, and individual task states.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => {
              void workflowsQuery.refetch();
              void tasksQuery.refetch();
            }}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#1F2633] bg-[#11151E] px-3 py-1.5 text-xs text-[#94A3B8] hover:text-white"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </button>
          <button
            type="button"
            onClick={() => {
              if (!agentId && agents[0]) {
                setAgentId(agents[0].agent_id);
                setAgentVersion(agents[0].version);
              }
              setShowSubmit((v) => !v);
            }}
            className="inline-flex items-center gap-1.5 rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
          >
            <Plus className="h-3.5 w-3.5" />
            Submit Task
          </button>
        </div>
      </div>

      {showSubmit && (
        <div className="rounded-xl border border-[#2C3547] bg-[#11151E] p-4">
          <h2 className="text-sm font-semibold text-white">Dispatch New Task</h2>
          <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div>
              <label className="mb-1 block text-[11px] uppercase tracking-wider text-[#64748B]">
                Agent ID (UUID)
              </label>
              <input
                value={agentId}
                onChange={(e) => setAgentId(e.target.value)}
                placeholder="Paste registered agent_id"
                className="w-full rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
              />
            </div>
            <div>
              <label className="mb-1 block text-[11px] uppercase tracking-wider text-[#64748B]">
                Version
              </label>
              <input
                value={agentVersion}
                onChange={(e) => setAgentVersion(e.target.value)}
                className="w-full rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
              />
            </div>
            <div>
              <label className="mb-1 block text-[11px] uppercase tracking-wider text-[#64748B]">
                Priority
              </label>
              <select
                value={priority}
                onChange={(e) => setPriority(e.target.value)}
                className="w-full rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
              >
                <option value="critical">critical</option>
                <option value="high">high</option>
                <option value="normal">normal</option>
                <option value="low">low</option>
              </select>
            </div>
          </div>
          {submitError && (
            <p className="mt-2 text-xs text-[#FB7185]">{submitError}</p>
          )}
          <div className="mt-3 flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowSubmit(false)}
              className="rounded-md border border-[#1F2633] px-3 py-1.5 text-xs text-[#94A3B8]"
            >
              Cancel
            </button>
            <button
              type="button"
              onClick={() => submitMutation.mutate()}
              disabled={!agentId.trim() || submitMutation.isPending}
              className="rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white disabled:opacity-50"
            >
              {submitMutation.isPending ? "Submitting..." : "Enqueue Task"}
            </button>
          </div>
        </div>
      )}

      {/* Workflow Cards */}
      <section className="space-y-3">
        <h2 className="text-xs font-semibold uppercase tracking-wider text-[#64748B]">
          Active & Recent Workflows ({workflows.length})
        </h2>
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {workflows.map((wf) => (
            <div
              key={wf.workflow_id}
              className="rounded-xl border border-[#1F2633] bg-[#11151E] p-4"
            >
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="font-mono text-xs font-semibold text-white">
                    wf:{shortId(wf.workflow_id, 14)}
                  </span>
                  <StatusBadge status={wf.status} />
                </div>
                <div className="flex items-center gap-3 font-mono text-[11px] text-[#94A3B8] tabular-nums">
                  <span>{formatCompactNumber(wf.input_tokens + wf.output_tokens)} tok</span>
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
            </div>
          ))}
          {workflows.length === 0 && (
            <div className="rounded-xl border border-dashed border-[#1F2633] p-6 text-center text-xs text-[#64748B] lg:col-span-2">
              No workflows found. Use &ldquo;Simulate Workflow&rdquo; to generate live data.
            </div>
          )}
        </div>
      </section>

      {/* Task Ledger Table */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          <h2 className="text-sm font-semibold text-white">Task Ledger</h2>
          <div className="flex flex-wrap gap-1.5">
            {STATE_FILTERS.map((s) => (
              <button
                key={s}
                type="button"
                onClick={() => setStatusFilter(s)}
                className={`rounded-md px-2.5 py-1 font-mono text-[11px] uppercase transition-colors ${
                  statusFilter === s
                    ? "bg-[#3B82F6] text-white"
                    : "border border-[#1F2633] bg-[#0B0D12] text-[#94A3B8] hover:text-white"
                }`}
              >
                {s}
              </button>
            ))}
          </div>
        </div>

        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-[#1F2633] text-[11px] uppercase tracking-wider text-[#64748B]">
                <th className="py-2 pr-4 font-medium">Task ID</th>
                <th className="py-2 pr-4 font-medium">Workflow</th>
                <th className="py-2 pr-4 font-medium">State</th>
                <th className="py-2 pr-4 font-medium">Epoch</th>
                <th className="py-2 pr-4 font-medium">Priority</th>
                <th className="py-2 pr-4 font-medium">Mode</th>
                <th className="py-2 pr-4 font-medium">Updated</th>
                <th className="py-2 font-medium text-right">Inspect</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#1F2633]/60 font-mono">
              {tasks.map((task) => (
                <tr key={task.task_id} className="hover:bg-[#161B26]/50">
                  <td className="py-2.5 pr-4 text-white">
                    <Link to={`/tasks/${task.task_id}`} className="hover:text-[#60A5FA]">
                      {shortId(task.task_id, 12)}
                    </Link>
                  </td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">
                    {shortId(task.workflow_id, 10)}
                  </td>
                  <td className="py-2.5 pr-4">
                    <StatusBadge status={task.state} />
                  </td>
                  <td className="py-2.5 pr-4 text-[#94A3B8] tabular-nums">
                    e{task.attempt_epoch}
                  </td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{task.priority}</td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{task.execution_mode}</td>
                  <td className="py-2.5 pr-4 text-[#64748B] tabular-nums">
                    {formatTimestamp(task.updated_at)}
                  </td>
                  <td className="py-2.5 text-right">
                    <Link
                      to={`/tasks/${task.task_id}`}
                      className="inline-flex items-center gap-1 text-[#60A5FA] hover:text-[#93C5FD]"
                    >
                      Trace
                      <ArrowRight className="h-3 w-3" />
                    </Link>
                  </td>
                </tr>
              ))}
              {tasks.length === 0 && (
                <tr>
                  <td colSpan={8} className="py-8 text-center font-sans text-[#64748B]">
                    No tasks match this filter.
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
