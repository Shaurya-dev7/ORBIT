import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { FileCode2, FolderGit2, Lock, ShieldCheck } from "lucide-react";
import { orbitApi } from "../api/client";
import type { ReceiptRecordDto } from "../api/types";
import { ReceiptInspectorDrawer } from "../components/ReceiptInspectorDrawer";

export default function WorkspacesPage() {
  const [selectedWsId, setSelectedWsId] = useState<string>("");
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [activeReceipt, setActiveReceipt] = useState<ReceiptRecordDto | null>(
    null,
  );

  // Live ticking TTL countdown for workspace leases
  useEffect(() => {
    const id = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);

  const workspacesQuery = useQuery({
    queryKey: ["workspaces"],
    queryFn: orbitApi.listWorkspaces,
  });

  const workspaces = workspacesQuery.data?.workspaces ?? [];
  const effectiveWsId = selectedWsId || workspaces[0]?.workspace_id || "";

  const filesQuery = useQuery({
    queryKey: ["workspaceFiles", effectiveWsId],
    queryFn: () => orbitApi.listWorkspaceFiles(effectiveWsId),
    enabled: Boolean(effectiveWsId),
  });

  const leasesQuery = useQuery({
    queryKey: ["workspaceLeases", effectiveWsId],
    queryFn: () => orbitApi.listWorkspaceLeases(effectiveWsId),
    enabled: Boolean(effectiveWsId),
  });

  const receiptsQuery = useQuery({
    queryKey: ["receipts"],
    queryFn: () => orbitApi.listReceipts(),
  });

  const files = filesQuery.data?.files ?? [];
  const leases = leasesQuery.data?.leases ?? [];
  const receipts = receiptsQuery.data?.receipts ?? [];

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-lg font-semibold tracking-tight text-white">
            Workspaces &amp; Live Leases
          </h1>
          <p className="text-xs text-[#94A3B8]">
            STORM read-set OCC file versions, active TTL reservation leases, and
            signed receipt proofs.
          </p>
        </div>
        {receipts.length > 0 && (
          <button
            type="button"
            onClick={() => setActiveReceipt(receipts[0])}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#161B26] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#1E2534]"
          >
            <ShieldCheck className="h-3.5 w-3.5 text-[#34D399]" />
            Inspect Latest Receipt
          </button>
        )}
      </div>

      {/* Workspace Cards */}
      <div className="grid gap-3 md:grid-cols-2 lg:grid-cols-3">
        {workspaces.map((ws) => {
          const active = ws.workspace_id === effectiveWsId;
          const strict = ws.enforcement_policy === "strict_os_enforced";
          return (
            <button
              key={ws.workspace_id}
              type="button"
              onClick={() => setSelectedWsId(ws.workspace_id)}
              className={`rounded-lg border p-4 text-left transition-colors ${
                active
                  ? "border-[#3B82F6] bg-[#11151E]"
                  : "border-[#1F2633] bg-[#0D1017] hover:border-[#2C3547]"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="flex items-center gap-2 text-sm font-medium text-white">
                  <FolderGit2 className="h-4 w-4 text-[#60A5FA]" />
                  {ws.name}
                </span>
                <span
                  className={`rounded border px-1.5 py-0.5 font-mono text-[10px] ${
                    strict
                      ? "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]"
                      : "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]"
                  }`}
                >
                  {ws.enforcement_policy}
                </span>
              </div>
              <p className="mt-2 truncate font-mono text-[11px] text-[#64748B]">
                {ws.root_path}
              </p>
            </button>
          );
        })}
        {workspaces.length === 0 && (
          <div className="rounded-lg border border-[#1F2633] bg-[#0D1017] p-6 text-xs text-[#64748B]">
            No workspaces registered yet.
          </div>
        )}
      </div>

      {/* Live Lease & Contention Panel */}
      {effectiveWsId && (
        <section className="rounded-lg border border-[#1F2633] bg-[#0D1017]">
          <div className="flex items-center gap-2 border-b border-[#1F2633] px-4 py-3">
            <Lock className="h-4 w-4 text-[#FBBF24]" />
            <h2 className="text-xs font-semibold uppercase tracking-wider text-white">
              Active Reservation Leases ({leases.length})
            </h2>
          </div>
          {leases.length === 0 ? (
            <div className="px-4 py-5 text-xs text-[#64748B]">
              No active workspace leases.
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left font-mono text-xs">
                <thead className="bg-[#11151E] text-[11px] text-[#64748B]">
                  <tr>
                    <th className="px-4 py-2">Resource Key</th>
                    <th className="px-4 py-2">Holder Task</th>
                    <th className="px-4 py-2">Epoch</th>
                    <th className="px-4 py-2">TTL Remaining</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[#1F2633]">
                  {leases.map((lease) => {
                    const expMs = Date.parse(lease.expires_at);
                    const ttlSec = Number.isFinite(expMs)
                      ? Math.max(0, Math.floor((expMs - nowMs) / 1000))
                      : 0;
                    return (
                      <tr key={lease.resource_key}>
                        <td className="px-4 py-2.5 text-white">
                          {lease.resource_key}
                        </td>
                        <td className="px-4 py-2.5 text-[#94A3B8]">
                          {lease.holder_task_id}
                        </td>
                        <td className="px-4 py-2.5 text-[#94A3B8]">
                          {lease.attempt_epoch}
                        </td>
                        <td
                          className={`px-4 py-2.5 tabular-nums ${
                            ttlSec <= 3 ? "text-[#F87171]" : "text-[#34D399]"
                          }`}
                        >
                          {ttlSec}s
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      {/* Tracked File Versions Table */}
      {effectiveWsId && (
        <section className="rounded-lg border border-[#1F2633] bg-[#0D1017]">
          <div className="flex items-center gap-2 border-b border-[#1F2633] px-4 py-3">
            <FileCode2 className="h-4 w-4 text-[#60A5FA]" />
            <h2 className="text-xs font-semibold uppercase tracking-wider text-white">
              Tracked File Versions ({files.length})
            </h2>
          </div>
          {files.length === 0 ? (
            <div className="px-4 py-5 text-xs text-[#64748B]">
              No tracked files committed in this workspace yet.
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left font-mono text-xs">
                <thead className="bg-[#11151E] text-[11px] text-[#64748B]">
                  <tr>
                    <th className="px-4 py-2">Path</th>
                    <th className="px-4 py-2">Version</th>
                    <th className="px-4 py-2">SHA-256</th>
                    <th className="px-4 py-2">Updated By Task</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[#1F2633]">
                  {files.map((f) => (
                    <tr key={f.rel_path}>
                      <td className="px-4 py-2.5 text-white">{f.rel_path}</td>
                      <td className="px-4 py-2.5 text-[#60A5FA] tabular-nums">
                        v{f.file_version}
                      </td>
                      <td className="px-4 py-2.5 text-[#94A3B8]">
                        {f.content_sha256.slice(0, 12)}
                      </td>
                      <td className="px-4 py-2.5 text-[#64748B]">
                        {f.updated_by_task_id ?? "—"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      <ReceiptInspectorDrawer
        open={Boolean(activeReceipt)}
        onClose={() => setActiveReceipt(null)}
        receipt={activeReceipt}
      />
    </div>
  );
}
