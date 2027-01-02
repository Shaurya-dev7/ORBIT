import React, { useCallback, useEffect, useState } from "react";
import { Copy, KeyRound, RefreshCw, ShieldCheck } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { EULA_ACCEPTANCE_PAYLOAD, parseStrictNumber } from "../lib/format";
import type {
  EnterpriseLeadDto,
  EnterpriseLicenseRecordDto,
  OfflineKeygenCommandsDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const EnterpriseView: React.FC<Props> = ({ api, onConfirm }) => {
  const [leads, setLeads] = useState<EnterpriseLeadDto[]>([]);
  const [licenses, setLicenses] = useState<EnterpriseLicenseRecordDto[]>([]);
  const [expiringOnly, setExpiringOnly] = useState(false);
  const [leadStatusFilter, setLeadStatusFilter] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  // Offline keygen builder
  const [kid, setKid] = useState("k1");
  const [subject, setSubject] = useState("Acme FinTech Pilot");
  const [tier, setTier] = useState("startup");
  const [days, setDays] = useState("14");
  const [graceHours, setGraceHours] = useState("24");
  const [maxTenants, setMaxTenants] = useState("3");
  const [maxTasks, setMaxTasks] = useState("100");
  const [features, setFeatures] = useState("byok,sandbox");
  const [commands, setCommands] = useState<OfflineKeygenCommandsDto | null>(null);
  const [copied, setCopied] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const leadQs = new URLSearchParams({ limit: "60" });
      if (leadStatusFilter) leadQs.set("status", leadStatusFilter);
      const licQs = new URLSearchParams({ limit: "60" });
      if (expiringOnly) licQs.set("expiring_within_days", "30");

      const [lResp, licResp] = await Promise.all([
        api.get<{ leads: EnterpriseLeadDto[] }>(
          `/api/admin/enterprise/leads?${leadQs.toString()}`,
        ),
        api.get<{ licenses: EnterpriseLicenseRecordDto[] }>(
          `/api/admin/enterprise/licenses?${licQs.toString()}`,
        ),
      ]);
      setLeads(lResp.leads);
      setLicenses(licResp.licenses);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load enterprise CRM");
    } finally {
      setLoading(false);
    }
  }, [api, leadStatusFilter, expiringOnly]);

  useEffect(() => {
    void load();
  }, [load]);

  const buildSpec = () => {
    const dRes = parseStrictNumber(days, { min: 1, integer: true, label: "License days" });
    if (!dRes.ok) return { ok: false as const, error: dRes.error };
    const gRes = parseStrictNumber(graceHours, { min: 0, integer: true, label: "Grace hours" });
    if (!gRes.ok) return { ok: false as const, error: gRes.error };
    let parsedMaxTenants: number | undefined;
    if (maxTenants.trim()) {
      const mt = parseStrictNumber(maxTenants, { min: 1, integer: true, label: "Max tenants" });
      if (!mt.ok) return { ok: false as const, error: mt.error };
      parsedMaxTenants = mt.value;
    }
    let parsedMaxTasks: number | undefined;
    if (maxTasks.trim()) {
      const mk = parseStrictNumber(maxTasks, { min: 1, integer: true, label: "Max tasks" });
      if (!mk.ok) return { ok: false as const, error: mk.error };
      parsedMaxTasks = mk.value;
    }
    return {
      ok: true as const,
      spec: {
        kid: kid.trim(),
        subject: subject.trim(),
        tier,
        days: dRes.value,
        grace_hours: gRes.value,
        max_tenants: parsedMaxTenants,
        max_concurrent_tasks: parsedMaxTasks,
        features: features
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      },
    };
  };

  const previewCommands = async () => {
    const built = buildSpec();
    if (!built.ok) {
      setErr(built.error);
      return;
    }
    setErr(null);
    try {
      const cmds = await api.post<OfflineKeygenCommandsDto>(
        "/api/admin/enterprise/licenses/command-preview",
        built.spec,
      );
      setCommands(cmds);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Preview failed");
    }
  };

  const copyCmd = async (label: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(label);
      setTimeout(() => setCopied(null), 1500);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Clipboard copy failed");
    }
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Enterprise CRM &amp; Offline Licenses
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            VPC pilot lead pipeline, license metadata registry, and offline `orbit-keygen` command builder.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <strong style={{ fontSize: 14 }}>Enterprise Leads Inbox ({leads.length})</strong>
          <select
            className="select"
            style={{ width: 150 }}
            value={leadStatusFilter}
            onChange={(e) => setLeadStatusFilter(e.target.value)}
          >
            <option value="">All Statuses</option>
            <option value="new">new</option>
            <option value="contacted">contacted</option>
            <option value="pilot_active">pilot_active</option>
            <option value="paid">paid</option>
            <option value="churned">churned</option>
          </select>
        </div>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Company</th>
                <th>Contact</th>
                <th>Model</th>
                <th>Status</th>
                <th>Tenant</th>
                <th>Move Stage</th>
              </tr>
            </thead>
            <tbody>
              {leads.map((l) => (
                <tr key={l.lead_id}>
                  <td>
                    <div style={{ fontWeight: 500 }}>{l.company_name}</div>
                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {l.compliance_needs.join(", ") || "Standard"}
                    </div>
                  </td>
                  <td>
                    <div>{l.contact_name}</div>
                    <div className="mono" style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                      {l.email}
                    </div>
                  </td>
                  <td className="mono">{l.deployment_model}</td>
                  <td>
                    <span className="badge">{l.status}</span>
                  </td>
                  <td className="mono">{l.assigned_tenant_id ?? "-"}</td>
                  <td>
                    <select
                      className="select"
                      style={{ width: 130 }}
                      value={l.status}
                      onChange={(e) => {
                        const next = e.target.value;
                        onConfirm({
                          title: `Move Lead ${l.company_name} → ${next}`,
                          description: `Updates enterprise CRM pipeline status for ${l.email}.`,
                          onConfirm: async (reason) => {
                            await api.patch(
                              `/api/admin/enterprise/leads/${encodeURIComponent(l.lead_id)}`,
                              { status: next },
                              reason,
                            );
                            await load();
                          },
                        });
                      }}
                    >
                      <option value="new">new</option>
                      <option value="contacted">contacted</option>
                      <option value="pilot_active">pilot_active</option>
                      <option value="paid">paid</option>
                      <option value="churned">churned</option>
                    </select>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <KeyRound size={15} color="#6366f1" />
            <strong style={{ fontSize: 14 }}>Offline `orbit-keygen` License Generator</strong>
          </div>
          <span className="badge badge-ok">
            <ShieldCheck size={11} /> Private Ed25519 Seed Never Touches Server
          </span>
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))", gap: 8 }}>
          <input className="input mono" value={kid} onChange={(e) => setKid(e.target.value)} placeholder="kid (k1)" />
          <input className="input" value={subject} onChange={(e) => setSubject(e.target.value)} placeholder="Subject" />
          <select className="select" value={tier} onChange={(e) => setTier(e.target.value)}>
            <option value="startup">startup</option>
            <option value="enterprise">enterprise</option>
          </select>
          <input className="input mono" value={days} onChange={(e) => setDays(e.target.value)} placeholder="Days (14)" />
          <input className="input mono" value={graceHours} onChange={(e) => setGraceHours(e.target.value)} placeholder="Grace hours" />
          <input className="input mono" value={maxTenants} onChange={(e) => setMaxTenants(e.target.value)} placeholder="Max tenants" />
          <input className="input mono" value={maxTasks} onChange={(e) => setMaxTasks(e.target.value)} placeholder="Max tasks" />
          <input className="input mono" value={features} onChange={(e) => setFeatures(e.target.value)} placeholder="Features CSV" />
        </div>

        <div style={{ display: "flex", gap: 8 }}>
          <button className="btn" onClick={() => void previewCommands()}>
            Preview Offline Commands
          </button>
          <button
            className="btn btn-primary"
            onClick={() => {
              const built = buildSpec();
              if (!built.ok) {
                setErr(built.error);
                return;
              }
              setErr(null);
              onConfirm({
                title: `Register Commercial License (${subject})`,
                description: "Records metadata in enterprise_license_registry and generates local orbit-keygen commands.",
                onConfirm: async (reason) => {
                  const res = await api.post<{ commands: OfflineKeygenCommandsDto }>(
                    "/api/admin/enterprise/licenses",
                    built.spec,
                    reason,
                  );
                  setCommands(res.commands);
                  await load();
                },
              });
            }}
          >
            Register &amp; Generate CLI
          </button>
        </div>

        {commands ? (
          <div style={{ display: "grid", gap: 8, background: "#0d1018", padding: 12, borderRadius: 8, border: "1px solid var(--border-hairline)" }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>PowerShell (Run Locally)</span>
              <button className="btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={() => void copyCmd("ps", commands.powershell)}>
                <Copy size={11} /> {copied === "ps" ? "Copied" : "Copy PowerShell"}
              </button>
            </div>
            <code className="mono" style={{ fontSize: 11, wordBreak: "break-all" }}>{commands.powershell}</code>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 6 }}>
              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>POSIX Bash (Run Locally)</span>
              <button className="btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={() => void copyCmd("bash", commands.bash)}>
                <Copy size={11} /> {copied === "bash" ? "Copied" : "Copy Bash"}
              </button>
            </div>
            <code className="mono" style={{ fontSize: 11, wordBreak: "break-all" }}>{commands.bash}</code>
          </div>
        ) : null}
      </div>

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <strong style={{ fontSize: 14 }}>License Registry ({licenses.length})</strong>
          <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
            <input type="checkbox" checked={expiringOnly} onChange={(e) => setExpiringOnly(e.target.checked)} />
            Expiring within 30 days
          </label>
        </div>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>License ID</th>
                <th>Subject</th>
                <th>Tier</th>
                <th>Status</th>
                <th>Expires</th>
                <th>GHCR</th>
                <th>EULA</th>
                <th>Controls</th>
              </tr>
            </thead>
            <tbody>
              {licenses.map((lic) => (
                <tr key={lic.registry_id}>
                  <td className="mono">{lic.license_id.slice(0, 14)}…</td>
                  <td>{lic.subject}</td>
                  <td className="mono">{lic.tier}</td>
                  <td>
                    <span
                      className={`badge ${
                        lic.status === "active"
                          ? "badge-ok"
                          : lic.status === "revoked"
                            ? "badge-danger"
                            : "badge-warn"
                      }`}
                    >
                      {lic.status}
                    </span>
                  </td>
                  <td className="mono">{lic.expires_at.slice(0, 10)}</td>
                  <td>{lic.ghcr_pull_token_issued ? "Issued" : "No"}</td>
                  <td>{lic.eula_accepted_at ? "Accepted" : "Pending"}</td>
                  <td>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                      <select
                        className="select"
                        aria-label={`License status for ${lic.subject}`}
                        style={{ width: 105, padding: "4px 6px", fontSize: 11 }}
                        value={lic.status}
                        onChange={(e) => {
                          const nextStatus = e.target.value;
                          onConfirm({
                            title: `Update License ${lic.subject} status to ${nextStatus}`,
                            description: `Updates registry entry ${lic.registry_id} status from ${lic.status} to ${nextStatus}.`,
                            danger: nextStatus === "revoked",
                            confirmPhrase: nextStatus === "revoked" ? lic.subject : undefined,
                            onConfirm: async (reason) => {
                              await api.patch(
                                `/api/admin/enterprise/licenses/${encodeURIComponent(lic.registry_id)}`,
                                { status: nextStatus },
                                reason,
                              );
                              await load();
                            },
                          });
                        }}
                      >
                        <option value="active">active</option>
                        <option value="revoked">revoked</option>
                        <option value="expired">expired</option>
                      </select>
                      <button
                        className="btn"
                        style={{ padding: "4px 8px", fontSize: 11 }}
                        onClick={() => {
                          const nextGhcr = !lic.ghcr_pull_token_issued;
                          onConfirm({
                            title: `${nextGhcr ? "Mark" : "Clear"} GHCR Token (${lic.subject})`,
                            description: `Sets ghcr_pull_token_issued=${String(nextGhcr)} on license ${lic.registry_id}.`,
                            onConfirm: async (reason) => {
                              await api.patch(
                                `/api/admin/enterprise/licenses/${encodeURIComponent(lic.registry_id)}`,
                                { ghcr_pull_token_issued: nextGhcr },
                                reason,
                              );
                              await load();
                            },
                          });
                        }}
                      >
                        {lic.ghcr_pull_token_issued ? "Clear GHCR" : "Issue GHCR"}
                      </button>
                      {!lic.eula_accepted_at ? (
                        <button
                          className="btn"
                          style={{ padding: "4px 8px", fontSize: 11 }}
                          onClick={() =>
                            onConfirm({
                              title: `Record EULA Acceptance (${lic.subject})`,
                              description: `Records current server timestamp as eula_accepted_at for ${lic.registry_id}.`,
                              onConfirm: async (reason) => {
                                await api.patch(
                                  `/api/admin/enterprise/licenses/${encodeURIComponent(lic.registry_id)}`,
                                  EULA_ACCEPTANCE_PAYLOAD,
                                  reason,
                                );
                                await load();
                              },
                            })
                          }
                        >
                          Record EULA
                        </button>
                      ) : null}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
};
