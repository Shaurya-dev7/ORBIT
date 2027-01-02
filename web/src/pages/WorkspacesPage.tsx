import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  Check,
  Copy,
  FileCode2,
  FolderGit2,
  Lock,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import { orbitApi } from "../api/client";
import type { ReceiptRecordDto } from "../api/types";
import { ReceiptInspectorDrawer } from "../components/ReceiptInspectorDrawer";

export default function WorkspacesPage() {
  const [selectedWsId, setSelectedWsId] = useState<string>("");
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [activeReceipt, setActiveReceipt] = useState<ReceiptRecordDto | null>(
    null,
  );
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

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

  const lowTtlCount = leases.filter((lease) => {
    const expMs = Date.parse(lease.expires_at);
    return Number.isFinite(expMs) && Math.floor((expMs - nowMs) / 1000) <= 5;
  }).length;

  async function copyText(key: string, value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts
    }
  }

  return (
    <div className="space-y-6">
      <div aria-live="polite" className="sr-only">
        {copiedKey ? "Digest copied to clipboard" : ""}
      </div>

      {/* Unified Header */}
      <div className="flex flex-wrap items-start justify-between gap-4 border-b border-[#1F2633] pb-5">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-white">
            Workspaces &amp; live leases
          </h1>
          <p className="mt-1 text-xs text-[#94A3B8]">
            STORM read-set OCC file versions, active TTL reservation leases, and
            signed receipt proofs.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => {
              void workspacesQuery.refetch();
              void filesQuery.refetch();
              void leasesQuery.refetch();
            }}
            className="inline-flex min-h-9 items-center gap-1.5 rounded-md border border-[#2C3547] bg-[#11151E] px-3 py-1.5 text-xs font-medium text-[#CBD5E1] hover:bg-[#161B26] hover:text-white"
          >
            <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
            Refresh
          </button>
          {receipts.length > 0 && (
            <button
              type="button"
              onClick={() => setActiveReceipt(receipts[0])}
              className="inline-flex min-h-9 items-center gap-1.5 rounded-md border border-[#10B981]/35 bg-[#10B981]/10 px-3 py-1.5 text-xs font-medium text-[#34D399] hover:bg-[#10B981]/20"
            >
              <ShieldCheck className="h-3.5 w-3.5" strokeWidth={1.5} aria-hidden="true" />
              Inspect latest receipt
            </button>
          )}
        </div>
      </div>

      {/* Summary Strip */}
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <div className="border-b border-[#1F2633] pb-3">
          <div className="text-xs text-[#94A3B8]">Workspaces</div>
          <div className="mt-1 font-mono text-2xl font-semibold text-white tabular-nums">
            {workspacesQuery.isLoading ? "—" : workspaces.length}
          </div>
        </div>
        <div className="border-b border-[#1F2633] pb-3">
          <div className="text-xs text-[#94A3B8]">Active leases</div>
          <div className="mt-1 font-mono text-2xl font-semibold text-white tabular-nums">
            {!effectiveWsId || leasesQuery.isLoading ? "—" : leases.length}
          </div>
        </div>
        <div className="border-b border-[#1F2633] pb-3">
          <div className="text-xs text-[#94A3B8]">Tracked files</div>
          <div className="mt-1 font-mono text-2xl font-semibold text-white tabular-nums">
            {!effectiveWsId || filesQuery.isLoading ? "—" : files.length}
          </div>
        </div>
        <div className="border-b border-[#1F2633] pb-3">
          <div className="text-xs text-[#94A3B8]">Expiring leases (&le;5s)</div>
          <div
            className={`mt-1 font-mono text-2xl font-semibold tabular-nums ${
              lowTtlCount > 0 ? "text-[#FCD34D]" : "text-white"
            }`}
          >
            {!effectiveWsId || leasesQuery.isLoading ? "—" : lowTtlCount}
          </div>
        </div>
      </div>

      {/* Error State */}
      {workspacesQuery.isError && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-[#EF4444]/40 bg-[#EF4444]/10 px-4 py-3 text-xs text-[#FCA5A5]"
        >
          <span className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0" strokeWidth={1.5} aria-hidden="true" />
            Failed to load workspaces.{" "}
            {workspacesQuery.error instanceof Error
              ? workspacesQuery.error.message
              : "Check daemon connectivity."}
          </span>
          <button
            type="button"
            onClick={() => void workspacesQuery.refetch()}
            className="rounded border border-[#EF4444]/50 px-2.5 py-1 font-medium text-white hover:bg-[#EF4444]/20"
          >
            Retry
          </button>
        </div>
      )}

      {/* Workspace Selector */}
      <div className="grid gap-3 md:grid-cols-2 lg:grid-cols-3">
        {workspacesQuery.isLoading ? (
          [0, 1].map((i) => (
            <div
              key={i}
              className="h-20 animate-pulse rounded-md border border-[#1F2633] bg-[#0D1017]"
            />
          ))
        ) : workspaces.length === 0 ? (
          <div className="rounded-md border border-[#1F2633] bg-[#0D1017] p-6 text-xs text-[#94A3B8] md:col-span-2 lg:col-span-3">
            No workspaces registered yet. Register one via the API or{" "}
            <span className="font-mono text-[#CBD5E1]">POST /v1/workspaces</span>.
          </div>
        ) : (
          workspaces.map((ws) => {
            const active = ws.workspace_id === effectiveWsId;
            const strict = ws.enforcement_policy === "strict_os_enforced";
            return (
              <button
                key={ws.workspace_id}
                type="button"
                aria-pressed={active}
                onClick={() => setSelectedWsId(ws.workspace_id)}
                className={`rounded-md border p-4 text-left transition-colors ${
                  active
                    ? "border-[#3B82F6] bg-[#11151E]"
                    : "border-[#1F2633] bg-[#0D1017] hover:border-[#334155]"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="flex items-center gap-2 text-sm font-medium text-white">
                    <FolderGit2
                      className="h-4 w-4 shrink-0 text-[#60A5FA]"
                      strokeWidth={1.5}
                      aria-hidden="true"
                    />
                    <span className="truncate">{ws.name}</span>
                  </span>
                  <span
                    className={`shrink-0 rounded border px-1.5 py-0.5 font-mono text-[10px] ${
                      strict
                        ? "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]"
                        : "border-[#F59E0B]/35 bg-[#F59E0B]/10 text-[#FCD34D]"
                    }`}
                  >
                    {strict ? "strict_os" : "dev_fallback"}
                  </span>
                </div>
                <p
                  className="mt-2 truncate font-mono text-[11px] text-[#8A99B0]"
                  title={ws.root_path}
                >
                  {ws.root_path}
                </p>
              </button>
            );
          })
        )}
      </div>

      {/* Live Lease & Contention Table */}
      {effectiveWsId && (
        <section className="rounded-md border border-[#1F2633] bg-[#0D1017]">
          <div className="flex items-center justify-between border-b border-[#1F2633] px-5 py-3">
            <h2 className="flex items-center gap-2 text-xs font-semibold text-white">
              <Lock className="h-4 w-4 text-[#FCD34D]" strokeWidth={1.5} aria-hidden="true" />
              Active reservation leases
            </h2>
            <span className="font-mono text-[11px] text-[#94A3B8] tabular-nums">
              {leasesQuery.isLoading ? "Loading…" : `${leases.length} active`}
            </span>
          </div>
          {leasesQuery.isError ? (
            <div className="flex items-center justify-between px-5 py-4 text-xs text-[#FCA5A5]">
              <span>Failed to load active leases.</span>
              <button
                type="button"
                onClick={() => void leasesQuery.refetch()}
                className="rounded border border-[#EF4444]/40 px-2 py-1 text-white hover:bg-[#EF4444]/20"
              >
                Retry
              </button>
            </div>
          ) : leasesQuery.isLoading ? (
            <div className="space-y-2 p-5">
              <div className="h-7 animate-pulse rounded bg-[#11151E]" />
              <div className="h-7 animate-pulse rounded bg-[#11151E]" />
            </div>
          ) : leases.length === 0 ? (
            <div className="px-5 py-5 text-xs text-[#94A3B8]">
              No active reservation leases for this workspace.
            </div>
          ) : (
            <div className="table-wrap max-h-80">
              <table className="w-full text-left font-mono text-xs">
                <thead className="sticky top-0 bg-[#11151E] text-[11px] text-[#94A3B8]">
                  <tr>
                    <th className="px-5 py-2.5 font-medium">Path scope</th>
                    <th className="px-5 py-2.5 font-medium">Holder (task / epoch)</th>
                    <th className="px-5 py-2.5 font-medium">Remaining TTL</th>
                    <th className="px-5 py-2.5 font-medium">Status</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[#1F2633]">
                  {leases.map((lease) => {
                    const expMs = Date.parse(lease.expires_at);
                    const ttlSec = Number.isFinite(expMs)
                      ? Math.max(0, Math.floor((expMs - nowMs) / 1000))
                      : 0;
                    const isLow = ttlSec <= 5;
                    return (
                      <tr key={lease.resource_key} className="hover:bg-[#11151E]/60">
                        <td
                          className="max-w-xs truncate px-5 py-2.5 text-white"
                          title={lease.resource_key}
                        >
                          {lease.resource_key}
                        </td>
                        <td className="px-5 py-2.5 text-[#CBD5E1]">
                          <Link
                            to={`/tasks/${lease.holder_task_id}`}
                            className="text-[#60A5FA] hover:underline"
                          >
                            {lease.holder_task_id.slice(0, 12)}
                          </Link>
                          <span className="ml-2 text-[#8A99B0] tabular-nums">
                            epoch {lease.attempt_epoch}
                          </span>
                        </td>
                        <td
                          className={`px-5 py-2.5 font-semibold tabular-nums ${
                            isLow ? "text-[#FCA5A5]" : "text-[#34D399]"
                          }`}
                        >
                          {ttlSec}s
                        </td>
                        <td className="px-5 py-2.5">
                          <span
                            className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[10px] font-medium uppercase ${
                              isLow
                                ? "border-[#F59E0B]/40 bg-[#F59E0B]/10 text-[#FCD34D]"
                                : "border-[#10B981]/35 bg-[#10B981]/10 text-[#34D399]"
                            }`}
                          >
                            {isLow ? "Expiring" : "Held"}
                          </span>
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
        <section className="rounded-md border border-[#1F2633] bg-[#0D1017]">
          <div className="flex items-center justify-between border-b border-[#1F2633] px-5 py-3">
            <h2 className="flex items-center gap-2 text-xs font-semibold text-white">
              <FileCode2
                className="h-4 w-4 text-[#60A5FA]"
                strokeWidth={1.5}
                aria-hidden="true"
              />
              Tracked file versions
            </h2>
            <span className="font-mono text-[11px] text-[#94A3B8] tabular-nums">
              {filesQuery.isLoading ? "Loading…" : `${files.length} files`}
            </span>
          </div>
          {filesQuery.isError ? (
            <div className="flex items-center justify-between px-5 py-4 text-xs text-[#FCA5A5]">
              <span>Failed to load tracked file versions.</span>
              <button
                type="button"
                onClick={() => void filesQuery.refetch()}
                className="rounded border border-[#EF4444]/40 px-2 py-1 text-white hover:bg-[#EF4444]/20"
              >
                Retry
              </button>
            </div>
          ) : filesQuery.isLoading ? (
            <div className="space-y-2 p-5">
              <div className="h-7 animate-pulse rounded bg-[#11151E]" />
              <div className="h-7 animate-pulse rounded bg-[#11151E]" />
            </div>
          ) : files.length === 0 ? (
            <div className="px-5 py-5 text-xs text-[#94A3B8]">
              No tracked files committed in this workspace yet.
            </div>
          ) : (
            <div className="table-wrap max-h-96">
              <table className="w-full text-left font-mono text-xs">
                <thead className="sticky top-0 bg-[#11151E] text-[11px] text-[#94A3B8]">
                  <tr>
                    <th className="px-5 py-2.5 font-medium">Path</th>
                    <th className="px-5 py-2.5 font-medium">Version</th>
                    <th className="px-5 py-2.5 font-medium">SHA-256</th>
                    <th className="px-5 py-2.5 font-medium">Updated by task</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[#1F2633]">
                  {files.map((f) => {
                    const ckey = `file:${f.rel_path}`;
                    const copied = copiedKey === ckey;
                    return (
                      <tr key={f.rel_path} className="hover:bg-[#11151E]/60">
                        <td
                          className="max-w-sm truncate px-5 py-2.5 text-white"
                          title={f.rel_path}
                        >
                          {f.rel_path}
                        </td>
                        <td className="px-5 py-2.5">
                          <span className="rounded border border-[#3B82F6]/30 bg-[#3B82F6]/10 px-1.5 py-0.5 text-[11px] text-[#93C5FD] tabular-nums">
                            v{f.file_version}
                          </span>
                        </td>
                        <td className="px-5 py-2.5 text-[#CBD5E1]">
                          <button
                            type="button"
                            onClick={() => void copyText(ckey, f.content_sha256)}
                            title={`Copy full SHA-256: ${f.content_sha256}`}
                            className="inline-flex items-center gap-1.5 rounded px-1.5 py-0.5 hover:bg-[#161B26]"
                          >
                            <span className="tabular-nums">
                              {f.content_sha256.slice(0, 12)}
                            </span>
                            {copied ? (
                              <Check className="h-3 w-3 text-[#34D399]" strokeWidth={1.5} />
                            ) : (
                              <Copy className="h-3 w-3 text-[#8A99B0]" strokeWidth={1.5} />
                            )}
                            {copied && (
                              <span className="text-[10px] text-[#34D399]">Copied</span>
                            )}
                          </button>
                        </td>
                        <td className="px-5 py-2.5 text-[#94A3B8]">
                          {f.updated_by_task_id ? (
                            <Link
                              to={`/tasks/${f.updated_by_task_id}`}
                              className="text-[#60A5FA] hover:underline"
                            >
                              {f.updated_by_task_id.slice(0, 12)}
                            </Link>
                          ) : (
                            "—"
                          )}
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

      <ReceiptInspectorDrawer
        open={Boolean(activeReceipt)}
        onClose={() => setActiveReceipt(null)}
        receipt={activeReceipt}
      />
    </div>
  );
}
