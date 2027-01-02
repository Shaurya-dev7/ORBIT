import React, { useCallback, useEffect, useState } from "react";
import { Plus, ShieldBan, Trash2 } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { parseStrictNumber } from "../lib/format";
import type { IpAccessRuleDto, ListIpAccessRulesResponse } from "../lib/types";
import type { PendingConfirmAction } from "./ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm?: (action: PendingConfirmAction) => void;
}

export const IpRulesPanel: React.FC<Props> = ({ api, onConfirm }) => {
  const [rules, setRules] = useState<IpAccessRuleDto[]>([]);
  const [ipInput, setIpInput] = useState("");
  const [action, setAction] = useState<"block" | "allow">("block");
  const [ttlMinutes, setTtlMinutes] = useState("1440");
  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const r = await api.get<ListIpAccessRulesResponse>("/api/admin/ip-rules");
      setRules(r.rules ?? []);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load IP rules");
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const addRule = () => {
    if (!ipInput.trim()) return setErr("IP or CIDR is required.");
    let ttl: number | undefined;
    if (ttlMinutes.trim()) {
      const parsed = parseStrictNumber(ttlMinutes, {
        min: 1,
        max: 525600,
        integer: true,
        label: "TTL minutes",
      });
      if (!parsed.ok) return setErr(parsed.error);
      ttl = parsed.value;
    }
    const exec = async (reason: string) => {
      await api.post(
        "/api/admin/ip-rules",
        { ip_or_cidr: ipInput.trim(), action, ttl_minutes: ttl },
        reason,
      );
      setIpInput("");
      setMsg(`Added ${action} rule.`);
      await load();
    };
    if (onConfirm) {
      onConfirm({
        title: `${action === "block" ? "Block" : "Allow"} ${ipInput.trim()}`,
        description: `Create live IP/CIDR ${action} rule${ttl ? ` expiring in ${ttl} min` : " (no expiry)"}.`,
        danger: action === "block",
        onConfirm: exec,
      });
    }
  };

  return (
    <div className="card" style={{ display: "grid", gap: 10 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <ShieldBan size={15} color="var(--down)" />
        <strong style={{ fontSize: 14 }}>Live IP / CIDR Blocklist &amp; Allowlist ({rules.length})</strong>
      </div>
      {err ? <div className="banner banner-error">{err}</div> : null}
      {msg ? <div className="banner banner-ok">{msg}</div> : null}
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
        <input
          className="input mono"
          style={{ width: 200 }}
          placeholder="198.51.100.42/32"
          value={ipInput}
          onChange={(e) => setIpInput(e.target.value)}
        />
        <select
          className="select"
          style={{ width: 110 }}
          value={action}
          onChange={(e) => setAction(e.target.value as "block" | "allow")}
        >
          <option value="block">block</option>
          <option value="allow">allow</option>
        </select>
        <input
          className="input mono"
          style={{ width: 130 }}
          placeholder="TTL mins (opt)"
          value={ttlMinutes}
          onChange={(e) => setTtlMinutes(e.target.value)}
        />
        <button type="button" className="btn btn-primary" onClick={addRule} disabled={!ipInput.trim()}>
          <Plus size={13} /> Add Rule
        </button>
      </div>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>IP / CIDR</th>
              <th>Action</th>
              <th>Expires</th>
              <th>Created By</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {rules.length === 0 ? (
              <tr>
                <td colSpan={5} style={{ color: "var(--text-muted)", textAlign: "center", padding: 14 }}>
                  No active IP rules.
                </td>
              </tr>
            ) : (
              rules.map((r) => (
                <tr key={r.rule_id}>
                  <td className="mono">{r.ip_or_cidr}</td>
                  <td>
                    <span className={`badge ${r.action === "block" ? "badge-danger" : "badge-ok"}`}>
                      {r.action}
                    </span>
                  </td>
                  <td className="mono" style={{ fontSize: 11 }}>
                    {r.expires_at ? r.expires_at.slice(0, 19).replace("T", " ") : "Never"}
                  </td>
                  <td className="mono" style={{ fontSize: 11 }}>{r.created_by}</td>
                  <td>
                    <button
                      type="button"
                      className="btn btn-danger"
                      style={{ padding: "3px 7px", fontSize: 11 }}
                      onClick={() =>
                        onConfirm?.({
                          title: `Remove IP rule ${r.ip_or_cidr}`,
                          description: `Deletes ${r.action} rule ${r.rule_id}.`,
                          danger: true,
                          onConfirm: async (reason) => {
                            await api.delete(`/api/admin/ip-rules/${encodeURIComponent(r.rule_id)}`, reason);
                            await load();
                          },
                        })
                      }
                    >
                      <Trash2 size={11} /> Remove
                    </button>
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
};
