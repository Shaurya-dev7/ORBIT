import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { orbitApi } from "../api/client";
import { StatusBadge } from "../components/StatusBadge";

export function AuthPage() {
  const qc = useQueryClient();
  const [keyName, setKeyName] = useState("");
  const [tenantId, setTenantId] = useState("default");
  const [newSecret, setNewSecret] = useState<string | null>(null);

  const tenantsQ = useQuery({ queryKey: ["tenants"], queryFn: orbitApi.listTenants });
  const keysQ = useQuery({ queryKey: ["api-keys"], queryFn: orbitApi.listApiKeys });

  const createKeyMut = useMutation({
    mutationFn: () => orbitApi.createApiKey(tenantId, keyName || "ops-key", ["developer"]),
    onSuccess: (res) => {
      setNewSecret(res.plaintext_key);
      setKeyName("");
      void qc.invalidateQueries({ queryKey: ["api-keys"] });
    },
  });

  const revokeMut = useMutation({
    mutationFn: (id: string) => orbitApi.revokeApiKey(id),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["api-keys"] }),
  });

  return (
    <div className="space-y-6">
      <h1 className="text-2xl font-semibold text-white">Tenants & API Keys</h1>

      <section className="rounded-xl border border-slate-800 bg-[#151922] p-4">
        <h2 className="mb-3 text-sm font-semibold text-white">Tenants</h2>
        <div className="grid gap-3 md:grid-cols-2">
          {(tenantsQ.data?.tenants ?? []).map((t) => (
            <div
              key={t.tenant_id}
              className="flex items-center justify-between rounded-lg border border-slate-800 bg-[#0B0D12] p-3 text-xs"
            >
              <div>
                <div className="font-mono text-white">{t.tenant_id}</div>
                <div className="text-slate-400">{t.display_name}</div>
              </div>
              <StatusBadge status={t.status} />
            </div>
          ))}
        </div>
      </section>

      <section className="rounded-xl border border-slate-800 bg-[#151922] p-4 space-y-4">
        <h2 className="text-sm font-semibold text-white">Issue & Manage API Keys</h2>
        <div className="flex flex-wrap gap-2">
          <input
            type="text"
            placeholder="Tenant ID (e.g. default)"
            value={tenantId}
            onChange={(e) => setTenantId(e.target.value)}
            className="rounded border border-slate-700 bg-[#0B0D12] px-3 py-1.5 text-xs text-slate-200"
          />
          <input
            type="text"
            placeholder="Key name"
            value={keyName}
            onChange={(e) => setKeyName(e.target.value)}
            className="rounded border border-slate-700 bg-[#0B0D12] px-3 py-1.5 text-xs text-slate-200"
          />
          <button
            type="button"
            onClick={() => createKeyMut.mutate()}
            className="rounded bg-[#38BDF8] px-3 py-1.5 text-xs font-medium text-slate-950 hover:bg-sky-300"
          >
            Issue Key
          </button>
        </div>

        {newSecret && (
          <div className="rounded-lg border border-emerald-500/30 bg-emerald-500/10 p-3 text-xs text-emerald-200">
            Save this key now (shown once): <span className="font-mono">{newSecret}</span>
          </div>
        )}

        <div className="space-y-2">
          {(keysQ.data?.keys ?? []).map((k) => (
            <div
              key={k.key_id}
              className="flex items-center justify-between rounded-lg border border-slate-800 bg-[#0B0D12] p-3 text-xs"
            >
              <div>
                <div className="font-medium text-slate-200">
                  {k.name} (<span className="font-mono text-[#38BDF8]">{k.key_prefix}…</span>)
                </div>
                <div className="text-slate-500">
                  Tenant {k.tenant_id} · Roles {k.roles.join(", ")}
                </div>
              </div>
              {k.revoked_at ? (
                <StatusBadge status="suspended" />
              ) : (
                <button
                  type="button"
                  onClick={() => revokeMut.mutate(k.key_id)}
                  className="rounded border border-rose-500/40 px-2.5 py-1 text-rose-300 hover:bg-rose-500/15"
                >
                  Revoke
                </button>
              )}
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
