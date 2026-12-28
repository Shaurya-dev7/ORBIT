import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Download, Key, Plus, Trash2 } from "lucide-react";
import { getStoredToken, orbitApi, setStoredToken } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";
import { formatTimestamp, shortId } from "../lib/format";

export default function GovernancePage() {
  const queryClient = useQueryClient();
  const [tokenInput, setTokenInput] = useState(getStoredToken());
  const [keyName, setKeyName] = useState("ops-console-key");
  const [newPlaintextKey, setNewPlaintextKey] = useState<string | null>(null);
  const [tenantIdInput, setTenantIdInput] = useState("");
  const [tenantNameInput, setTenantNameInput] = useState("");

  const tenantsQuery = useQuery({
    queryKey: ["tenants"],
    queryFn: orbitApi.listTenants,
  });

  const keysQuery = useQuery({
    queryKey: ["apiKeys"],
    queryFn: orbitApi.listApiKeys,
  });

  const auditQuery = useQuery({
    queryKey: ["auditExport"],
    queryFn: () => orbitApi.exportAudit(100),
  });

  const activeTenantId = tenantsQuery.data?.tenants?.[0]?.tenant_id ?? "default";

  const createKeyMutation = useMutation({
    mutationFn: () =>
      orbitApi.createApiKey(activeTenantId, keyName.trim(), ["operator"]),
    onSuccess: (res) => {
      setNewPlaintextKey(res.plaintext_key);
      void queryClient.invalidateQueries({ queryKey: ["apiKeys"] });
    },
  });

  const revokeKeyMutation = useMutation({
    mutationFn: (keyId: string) => orbitApi.revokeApiKey(keyId),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["apiKeys"] }),
  });

  const createTenantMutation = useMutation({
    mutationFn: () =>
      orbitApi.createTenant(tenantIdInput.trim(), tenantNameInput.trim()),
    onSuccess: () => {
      setTenantIdInput("");
      setTenantNameInput("");
      void queryClient.invalidateQueries({ queryKey: ["tenants"] });
    },
  });

  const downloadAuditBundle = () => {
    if (!auditQuery.data) return;
    const blob = new Blob([JSON.stringify(auditQuery.data, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `orbit-audit-${auditQuery.data.tenant_id}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-lg font-semibold text-white">
          Governance, Multi-Tenancy & Verifiable Audit
        </h1>
        <p className="mt-0.5 text-xs text-[#94A3B8]">
          Manage tenant isolation, API credentials, and SHA-256 verifiable audit bundles.
        </p>
      </div>

      {/* Console Session Token + Verifiable Audit */}
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
          <h2 className="text-sm font-semibold text-white">
            Console Bearer Token (OIDC / API Key)
          </h2>
          <p className="mt-1 text-xs text-[#64748B]">
            Required only when orbitd runs in api_key or oidc auth mode. Stored in browser localStorage.
          </p>
          <div className="mt-3 flex gap-2">
            <input
              type="password"
              value={tokenInput}
              onChange={(e) => setTokenInput(e.target.value)}
              placeholder="orb_... or JWT"
              className="flex-1 rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <button
              type="button"
              onClick={() => {
                setStoredToken(tokenInput);
                void queryClient.invalidateQueries();
              }}
              className="rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
            >
              Apply Token
            </button>
          </div>
        </section>

        <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
          <div className="flex items-start justify-between gap-3">
            <div>
              <h2 className="text-sm font-semibold text-white">
                Verifiable Audit Bundle
              </h2>
              <p className="mt-1 font-mono text-[11px] text-[#94A3B8]">
                Digest: {auditQuery.data?.bundle_digest ?? "computing..."}
              </p>
              <p className="mt-0.5 font-mono text-[11px] text-[#64748B]">
                Events: {auditQuery.data?.event_count ?? 0}
              </p>
            </div>
            <button
              type="button"
              onClick={downloadAuditBundle}
              disabled={!auditQuery.data}
              className="inline-flex items-center gap-1.5 rounded-md border border-[#1F2633] bg-[#161B26] px-3 py-1.5 text-xs text-white hover:border-[#3B82F6]"
            >
              <Download className="h-3.5 w-3.5" />
              Export JSON
            </button>
          </div>
        </section>
      </div>

      {/* API Keys */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          <h2 className="flex items-center gap-2 text-sm font-semibold text-white">
            <Key className="h-4 w-4 text-[#60A5FA]" />
            API Keys
          </h2>
          <div className="flex items-center gap-2">
            <input
              value={keyName}
              onChange={(e) => setKeyName(e.target.value)}
              placeholder="Key name"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <button
              type="button"
              onClick={() => createKeyMutation.mutate()}
              disabled={!keyName.trim() || createKeyMutation.isPending}
              className="inline-flex items-center gap-1 rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white hover:bg-[#2563EB]"
            >
              <Plus className="h-3.5 w-3.5" />
              Issue Key
            </button>
          </div>
        </div>

        {newPlaintextKey && (
          <div className="mb-4 rounded-lg border border-[#10B981]/40 bg-[#10B981]/10 p-3 font-mono text-xs text-[#34D399]">
            New API key (shown once): <span className="select-all">{newPlaintextKey}</span>
          </div>
        )}

        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-[#1F2633] text-[11px] uppercase tracking-wider text-[#64748B]">
                <th className="py-2 pr-4 font-medium">Name</th>
                <th className="py-2 pr-4 font-medium">Prefix</th>
                <th className="py-2 pr-4 font-medium">Roles</th>
                <th className="py-2 pr-4 font-medium">Created</th>
                <th className="py-2 text-right font-medium">Action</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#1F2633]/60 font-mono">
              {(keysQuery.data?.keys ?? []).map((k) => (
                <tr key={k.key_id}>
                  <td className="py-2.5 pr-4 text-white">{k.name}</td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{k.key_prefix}…</td>
                  <td className="py-2.5 pr-4 text-[#94A3B8]">{k.roles.join(", ")}</td>
                  <td className="py-2.5 pr-4 text-[#64748B]">
                    {formatTimestamp(k.created_at)}
                  </td>
                  <td className="py-2.5 text-right">
                    {k.revoked_at ? (
                      <span className="text-[#64748B]">revoked</span>
                    ) : (
                      <button
                        type="button"
                        onClick={() => revokeKeyMutation.mutate(k.key_id)}
                        className="inline-flex items-center gap-1 text-[#FB7185] hover:underline"
                      >
                        <Trash2 className="h-3 w-3" />
                        Revoke
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>

      {/* Tenants */}
      <section className="rounded-xl border border-[#1F2633] bg-[#11151E] p-5">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          <h2 className="text-sm font-semibold text-white">Tenants</h2>
          <div className="flex flex-wrap items-center gap-2">
            <input
              value={tenantIdInput}
              onChange={(e) => setTenantIdInput(e.target.value)}
              placeholder="tenant_id"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 font-mono text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <input
              value={tenantNameInput}
              onChange={(e) => setTenantNameInput(e.target.value)}
              placeholder="Display Name"
              className="rounded-md border border-[#1F2633] bg-[#0B0D12] px-3 py-1.5 text-xs text-white focus:border-[#3B82F6] focus:outline-none"
            />
            <button
              type="button"
              onClick={() => createTenantMutation.mutate()}
              disabled={!tenantIdInput.trim() || createTenantMutation.isPending}
              className="rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white disabled:opacity-50"
            >
              Create Tenant
            </button>
          </div>
        </div>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {(tenantsQuery.data?.tenants ?? []).map((t) => (
            <div
              key={t.tenant_id}
              className="flex items-center justify-between rounded-lg border border-[#1F2633] bg-[#0D1017] p-3"
            >
              <div>
                <p className="text-sm font-medium text-white">{t.display_name}</p>
                <p className="font-mono text-[11px] text-[#64748B]">
                  {shortId(t.tenant_id, 20)}
                </p>
              </div>
              <StatusBadge status={t.status} />
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
