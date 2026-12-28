import { useState, type FormEvent } from "react";
import { useMutation } from "@tanstack/react-query";
import { m } from "motion/react";
import { ChevronDown, ChevronRight, Database, Search, ShieldAlert, ShieldCheck } from "lucide-react";
import { orbitApi } from "../api/client";
import type { SearchStateResponse, StateSearchHitDto } from "../api/types";

function matchModeBadgeClass(mode?: string | null): string {
  if (mode === "hybrid_rrf") {
    return "border-[#3B82F6]/30 bg-[#3B82F6]/10 text-[#60A5FA]";
  }
  if (mode === "vector") {
    return "border-violet-500/30 bg-violet-500/10 text-violet-300";
  }
  return "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]";
}

function isHitTainted(taintState: Record<string, unknown>): boolean {
  const level = typeof taintState?.level === "string" ? taintState.level : "";
  const status = typeof taintState?.status === "string" ? taintState.status : "";
  return level.includes("tainted") || status === "tainted" || status === "untrusted_external";
}

export default function MemoryPage() {
  const [query, setQuery] = useState("");
  const [scopeKind, setScopeKind] = useState<string>("all");
  const [scopeId, setScopeId] = useState("");
  const [tagsRaw, setTagsRaw] = useState("");
  const [hydrateTopK, setHydrateTopK] = useState<number>(3);
  const [result, setResult] = useState<SearchStateResponse | null>(null);
  const [expandedKeys, setExpandedKeys] = useState<Record<string, boolean>>({});
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const searchMutation = useMutation({
    mutationFn: () => {
      const tags = tagsRaw
        .split(",")
        .map((t) => t.trim())
        .filter((t) => t.length > 0);
      return orbitApi.searchState({
        query: query.trim() || "*",
        scope_kind: scopeKind === "all" ? undefined : scopeKind,
        scope_id: scopeId.trim() || undefined,
        tags: tags.length > 0 ? tags : undefined,
        limit: 20,
        hydrate_top_k: hydrateTopK,
      });
    },
    onSuccess: (data) => {
      setErrorMsg(null);
      setResult(data);
    },
    onError: (err: Error) => {
      setErrorMsg(err.message);
    },
  });

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    searchMutation.mutate();
  };

  const toggleExpand = (id: string) => {
    setExpandedKeys((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-lg font-semibold tracking-tight text-white">
            Shared Memory &amp; Hybrid Search
          </h1>
          <p className="mt-0.5 text-xs text-[#64748B]">
            1-RTT FTS5 + Vector RRF progressive-disclosure search across workflow, task, and agent state.
          </p>
        </div>
      </div>

      <form
        onSubmit={handleSubmit}
        className="rounded-lg border border-[#1F2738] bg-[#131722] p-4"
      >
        <div className="grid grid-cols-1 gap-3 md:grid-cols-12">
          <div className="md:col-span-5">
            <label className="mb-1 block text-[11px] font-medium text-[#94A3B8]">
              Search Query
            </label>
            <div className="relative">
              <Search
                className="pointer-events-none absolute left-2.5 top-2.5 h-3.5 w-3.5 text-[#64748B]"
                strokeWidth={1.5}
              />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Search summaries, keys, or semantic concepts..."
                className="w-full rounded-md border border-[#1F2738] bg-[#0B0D12] py-1.5 pl-8 pr-3 text-xs text-white placeholder-[#475569] focus:border-[#3B82F6] focus:outline-none"
              />
            </div>
          </div>

          <div className="md:col-span-2">
            <label className="mb-1 block text-[11px] font-medium text-[#94A3B8]">
              Scope
            </label>
            <select
              aria-label="Scope"
              value={scopeKind}
              onChange={(e) => setScopeKind(e.target.value)}
              className="w-full rounded-md border border-[#1F2738] bg-[#0B0D12] px-2.5 py-1.5 text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            >
              <option value="all">All Scopes</option>
              <option value="workflow">workflow</option>
              <option value="task">task</option>
              <option value="shared_project">shared_project</option>
              <option value="private_agent">private_agent</option>
            </select>
          </div>

          <div className="md:col-span-2">
            <label className="mb-1 block text-[11px] font-medium text-[#94A3B8]">
              Scope ID (optional)
            </label>
            <input
              type="text"
              value={scopeId}
              onChange={(e) => setScopeId(e.target.value)}
              placeholder="wf-..."
              className="w-full rounded-md border border-[#1F2738] bg-[#0B0D12] px-2.5 py-1.5 font-mono text-xs text-white placeholder-[#475569] focus:border-[#3B82F6] focus:outline-none"
            />
          </div>

          <div className="md:col-span-2">
            <label className="mb-1 block text-[11px] font-medium text-[#94A3B8]">
              Hydrate Top-K
            </label>
            <select
              aria-label="Hydrate Top-K"
              value={hydrateTopK}
              onChange={(e) => setHydrateTopK(Number(e.target.value))}
              className="w-full rounded-md border border-[#1F2738] bg-[#0B0D12] px-2.5 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            >
              <option value={0}>0 (Index Only)</option>
              <option value={3}>3</option>
              <option value={6}>6</option>
            </select>
          </div>

          <div className="flex items-end md:col-span-1">
            <button
              type="submit"
              disabled={searchMutation.isPending}
              className="w-full rounded-md border border-[#3B82F6]/40 bg-[#3B82F6]/20 px-3 py-1.5 text-xs font-medium text-[#60A5FA] transition hover:bg-[#3B82F6]/30 disabled:opacity-50"
            >
              {searchMutation.isPending ? "..." : "Search"}
            </button>
          </div>
        </div>

        <div className="mt-3">
          <label className="mb-1 block text-[11px] font-medium text-[#94A3B8]">
            Tags (comma-separated)
          </label>
          <input
            type="text"
            value={tagsRaw}
            onChange={(e) => setTagsRaw(e.target.value)}
            placeholder="e.g. billing, architecture, arxiv"
            className="w-full rounded-md border border-[#1F2738] bg-[#0B0D12] px-2.5 py-1.5 text-xs text-white placeholder-[#475569] focus:border-[#3B82F6] focus:outline-none"
          />
        </div>
      </form>

      {errorMsg && (
        <div className="rounded-md border border-[#F43F5E]/30 bg-[#F43F5E]/10 px-4 py-2.5 text-xs text-[#FB7185]">
          {errorMsg}
        </div>
      )}

      {result && (
        <div className="space-y-3">
          <div className="flex items-center justify-between text-xs text-[#94A3B8]">
            <span className="font-mono tabular-nums">
              {result.total_hits} {result.total_hits === 1 ? "hit" : "hits"} for &ldquo;{result.query}&rdquo;
            </span>
            {result.task_taint &&
              Array.isArray((result.task_taint as { sources?: unknown[] }).sources) &&
              ((result.task_taint as { sources?: unknown[] }).sources?.length ?? 0) > 0 && (
                <span className="inline-flex items-center gap-1 rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-2 py-0.5 text-[11px] text-[#FBBF24]">
                  <ShieldAlert className="h-3.5 w-3.5" strokeWidth={1.5} />
                  Tainted results ({(result.task_taint as { sources: unknown[] }).sources.length} sources)
                </span>
              )}
          </div>

          {result.hits.length === 0 ? (
            <div className="flex flex-col items-center justify-center rounded-lg border border-[#1F2738] bg-[#131722] py-12 text-center">
              <Database className="mb-2 h-6 w-6 text-[#475569]" strokeWidth={1.5} />
              <p className="text-xs text-[#94A3B8]">No shared-memory entries matched.</p>
            </div>
          ) : (
            <div className="space-y-3">
              {result.hits.map((hit: StateSearchHitDto) => {
                const rowId = `${hit.scope_kind}:${hit.scope_id}:${hit.key}:${hit.version}`;
                const expanded = Boolean(expandedKeys[rowId]);
                const tainted = isHitTainted(hit.taint_state);
                return (
                  <m.div
                    key={rowId}
                    initial={{ opacity: 0, y: 4 }}
                    animate={{ opacity: 1, y: 0 }}
                    className="rounded-lg border border-[#1F2738] bg-[#131722] p-4"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-xs font-semibold text-white">
                          {hit.key}
                        </span>
                        <span className="rounded border border-[#1F2738] bg-[#0B0D12] px-1.5 py-0.5 font-mono text-[10px] text-[#94A3B8] tabular-nums">
                          v{hit.version}
                        </span>
                        <span
                          className={`rounded border px-2 py-0.5 font-mono text-[10px] font-medium uppercase ${matchModeBadgeClass(hit.match_mode)}`}
                        >
                          {hit.match_mode ?? "lexical"}
                        </span>
                        {tainted ? (
                          <span className="inline-flex items-center gap-1 rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-2 py-0.5 text-[10px] font-medium text-[#FBBF24]">
                            <ShieldAlert className="h-3 w-3" strokeWidth={1.5} />
                            Tainted
                          </span>
                        ) : (
                          <span className="inline-flex items-center gap-1 rounded border border-[#10B981]/30 bg-[#10B981]/10 px-2 py-0.5 text-[10px] font-medium text-[#34D399]">
                            <ShieldCheck className="h-3 w-3" strokeWidth={1.5} />
                            Clean
                          </span>
                        )}
                      </div>

                      <div className="flex items-center gap-3 font-mono text-[11px] text-[#94A3B8] tabular-nums">
                        {hit.vector_score != null && (
                          <span>Vec: {hit.vector_score.toFixed(3)}</span>
                        )}
                        <span>Score: {hit.score.toFixed(4)}</span>
                      </div>
                    </div>

                    <p className="mt-2 text-xs text-[#CBD5E1]">{hit.summary}</p>

                    {hit.tags.length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-1.5">
                        {hit.tags.map((tag) => (
                          <span
                            key={tag}
                            className="rounded border border-[#1F2738] bg-[#0B0D12] px-2 py-0.5 font-mono text-[10px] text-[#94A3B8]"
                          >
                            {tag}
                          </span>
                        ))}
                      </div>
                    )}

                    {hit.hydrated_value !== undefined && (
                      <div className="mt-3 border-t border-[#1F2738] pt-2.5">
                        <button
                          type="button"
                          onClick={() => toggleExpand(rowId)}
                          className="inline-flex items-center gap-1.5 text-[11px] font-medium text-[#60A5FA] hover:text-[#93C5FD]"
                        >
                          {expanded ? (
                            <ChevronDown className="h-3.5 w-3.5" strokeWidth={1.5} />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" strokeWidth={1.5} />
                          )}
                          Hydrated Payload
                          {hit.hydrated_truncated && (
                            <span className="rounded border border-[#F59E0B]/30 bg-[#F59E0B]/10 px-1.5 py-0.5 font-mono text-[10px] text-[#FBBF24]">
                              hydrated_truncated
                            </span>
                          )}
                        </button>
                        {expanded && (
                          <pre className="mt-2 max-h-64 overflow-auto rounded-md border border-[#1F2738] bg-[#0B0D12] p-3 font-mono text-[11px] text-[#E2E8F0]">
                            {JSON.stringify(hit.hydrated_value, null, 2)}
                          </pre>
                        )}
                      </div>
                    )}
                  </m.div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
