import React, { useCallback, useEffect, useState } from "react";
import { ArrowRight, Mail, RefreshCw, Search, Shield, Trash2, Users } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import type {
  AdminInviteDto,
  AdminMemberDto,
  AdminMembersResponse,
  AdminSession,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

interface Props {
  api: AdminApiClient;
  session: AdminSession;
  breakGlassActive?: boolean;
  onConfirm: (action: PendingConfirmAction) => void;
  onInspectTenant: (tenantId: string) => void;
}

const PAGE_SIZE = 25;
const ROLES = ["admin", "operator", "developer", "viewer", "worker"] as const;

export const MembersView: React.FC<Props> = ({
  api,
  session,
  breakGlassActive = false,
  onConfirm,
  onInspectTenant,
}) => {
  const [subTab, setSubTab] = useState<"members" | "invites">("members");
  const [search, setSearch] = useState("");
  const [tenantFilter, setTenantFilter] = useState("");
  const [roleFilter, setRoleFilter] = useState("");
  const [offset, setOffset] = useState(0);

  const [members, setMembers] = useState<AdminMemberDto[]>([]);
  const [invites, setInvites] = useState<AdminInviteDto[]>([]);
  const [membersTotal, setMembersTotal] = useState(0);
  const [membersHasMore, setMembersHasMore] = useState(false);
  const [invitesTotal, setInvitesTotal] = useState(0);
  const [invitesHasMore, setInvitesHasMore] = useState(false);

  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [lastAdminProtectedMember, setLastAdminProtectedMember] =
    useState<{ member: AdminMemberDto; nextRole: string } | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(offset),
      });
      if (search.trim()) qs.set("search", search.trim());
      if (tenantFilter.trim()) qs.set("tenant_id", tenantFilter.trim());
      if (roleFilter) qs.set("role", roleFilter);
      const res = await api.get<AdminMembersResponse>(
        `/api/admin/members?${qs.toString()}`,
      );
      setMembers(res.members ?? []);
      setInvites(res.invites ?? []);
      setMembersTotal(res.members_total ?? (res.members?.length ?? 0));
      setMembersHasMore(Boolean(res.members_has_more));
      setInvitesTotal(res.invites_total ?? (res.invites?.length ?? 0));
      setInvitesHasMore(Boolean(res.invites_has_more));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load members directory");
    } finally {
      setLoading(false);
    }
  }, [api, offset, search, tenantFilter, roleFilter]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleRoleChange = (m: AdminMemberDto, nextRole: string, force = false) => {
    if (nextRole === m.role && !force) return;
    onConfirm({
      title: `${force ? "Force-Change" : "Change"} Role for ${m.email}`,
      description: force
        ? `Forces ${m.email} in tenant ${m.tenant_id} from ${m.role} to ${nextRole}, overriding LAST_ADMIN_PROTECTED.`
        : `Updates ${m.email} in tenant ${m.tenant_id} from ${m.role} to ${nextRole}.`,
      danger: force || (m.role === "admin" && nextRole !== "admin"),
      confirmPhrase: force ? "FORCE" : undefined,
      submitLabel: force ? "Force Update Role" : "Update Role",
      onConfirm: async (reason) => {
        try {
          await api.patch(
            `/api/admin/tenants/${encodeURIComponent(m.tenant_id)}/members/${encodeURIComponent(m.member_id)}`,
            { role: nextRole, force },
            reason,
          );
          setLastAdminProtectedMember(null);
          await load();
        } catch (e) {
          const msg = e instanceof Error ? e.message : "Role update failed";
          if (msg.includes("LAST_ADMIN_PROTECTED") && !force) {
            setLastAdminProtectedMember({ member: m, nextRole });
          }
          throw e;
        }
      },
    });
  };

  const handleRemoveMember = (m: AdminMemberDto) => {
    onConfirm({
      title: `Remove ${m.email} from ${m.tenant_id}`,
      description:
        "Immediately revokes workspace membership for this user. The last active admin is protected by LAST_ADMIN_PROTECTED.",
      danger: true,
      confirmPhrase: m.tenant_id,
      submitLabel: "Remove Member",
      onConfirm: async (reason) => {
        await api.delete(
          `/api/admin/tenants/${encodeURIComponent(m.tenant_id)}/members/${encodeURIComponent(m.member_id)}`,
          reason,
        );
        await load();
      },
    });
  };

  const handleCancelInvite = (inv: AdminInviteDto) => {
    onConfirm({
      title: `Cancel Invite for ${inv.email}`,
      description: `Revokes pending ${inv.role} invite in tenant ${inv.tenant_id}. The invite link will stop working immediately.`,
      danger: true,
      submitLabel: "Cancel Invite",
      onConfirm: async (reason) => {
        await api.delete(
          `/api/admin/tenants/${encodeURIComponent(inv.tenant_id)}/invites/${encodeURIComponent(inv.invite_id)}`,
          reason,
        );
        await load();
      },
    });
  };

  const allowlistEmails = session.admin_allowlist_emails ?? [];

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 10,
        }}
      >
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Members &amp; Cross-Tenant Users
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Inspect workspace members and pending invitations across all tenants with audited role controls.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      <div className="card" style={{ display: "grid", gap: 8 }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 8,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Shield size={15} color="var(--accent)" />
            <strong style={{ fontSize: 13 }}>
              Super-Admin Allowlist (ADMIN_EMAILS, Read-Only)
            </strong>
            <span className="badge mono">
              {session.admin_allowlist_count ?? allowlistEmails.length} configured
            </span>
          </div>
          <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
            Managed via Cloudflare Worker secret / admin/.dev.vars
          </span>
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {allowlistEmails.length > 0 ? (
            allowlistEmails.map((em) => (
              <span key={em} className="badge badge-ok mono">
                {em}
              </span>
            ))
          ) : (
            <span className="badge mono">{session.actor_email}</span>
          )}
        </div>
      </div>

      {err ? (
        <div className="badge badge-danger" style={{ borderRadius: 8, padding: "8px 12px" }}>
          {err}
        </div>
      ) : null}

      {lastAdminProtectedMember && !breakGlassActive ? (
        <div
          className="badge badge-warn"
          style={{
            borderRadius: 8,
            padding: "8px 12px",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            gap: 10,
            flexWrap: "wrap",
          }}
        >
          <span>
            LAST_ADMIN_PROTECTED: {lastAdminProtectedMember.member.email} is the sole admin of{" "}
            <span className="mono">{lastAdminProtectedMember.member.tenant_id}</span>.
          </span>
          <button
            type="button"
            className="btn btn-danger"
            style={{ padding: "4px 10px", fontSize: 11 }}
            onClick={() =>
              handleRoleChange(
                lastAdminProtectedMember.member,
                lastAdminProtectedMember.nextRole,
                true,
              )
            }
          >
            Force Override Role → {lastAdminProtectedMember.nextRole}
          </button>
        </div>
      ) : null}

      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 10,
        }}
      >
        <div className="crg-seg" role="group" aria-label="Directory view">
          <button
            type="button"
            aria-pressed={subTab === "members"}
            onClick={() => {
              setSubTab("members");
              setOffset(0);
            }}
          >
            <Users size={12} style={{ verticalAlign: "middle", marginRight: 5 }} />
            Active Members ({membersTotal})
          </button>
          <button
            type="button"
            aria-pressed={subTab === "invites"}
            onClick={() => {
              setSubTab("invites");
              setOffset(0);
            }}
          >
            <Mail size={12} style={{ verticalAlign: "middle", marginRight: 5 }} />
            Pending Invites ({invitesTotal})
          </button>
        </div>

        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <div style={{ position: "relative", width: 200 }}>
            <Search
              size={13}
              style={{ position: "absolute", left: 9, top: 9, color: "var(--text-muted)" }}
            />
            <input
              className="input"
              style={{ paddingLeft: 28 }}
              placeholder="Search email..."
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setOffset(0);
              }}
            />
          </div>
          <input
            className="input mono"
            style={{ width: 150 }}
            placeholder="Filter tenant_id..."
            value={tenantFilter}
            onChange={(e) => {
              setTenantFilter(e.target.value);
              setOffset(0);
            }}
          />
          <select
            className="select"
            aria-label="Filter by role"
            style={{ width: 130 }}
            value={roleFilter}
            onChange={(e) => {
              setRoleFilter(e.target.value);
              setOffset(0);
            }}
          >
            <option value="">All Roles</option>
            {ROLES.map((r) => (
              <option key={r} value={r}>
                {r}
              </option>
            ))}
          </select>
        </div>
      </div>

      {subTab === "members" ? (
        <div className="card" style={{ padding: 0, overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Member Email</th>
                <th>Tenant</th>
                <th>Role</th>
                <th>Status</th>
                <th>Joined</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {members.map((m) => (
                <tr key={`${m.tenant_id}:${m.member_id}`}>
                  <td>
                    <div className="mono" style={{ fontWeight: 500 }}>
                      {m.email}
                    </div>
                    {m.invited_by_email ? (
                      <div style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        invited by {m.invited_by_email}
                      </div>
                    ) : null}
                  </td>
                  <td>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "3px 8px", fontSize: 11 }}
                      onClick={() => onInspectTenant(m.tenant_id)}
                    >
                      <span className="mono">{m.tenant_id}</span>
                      <ArrowRight size={11} />
                    </button>
                  </td>
                  <td>
                    {breakGlassActive ? (
                      <span className="badge mono">{m.role}</span>
                    ) : (
                      <select
                        className="select mono"
                        aria-label={`Role for ${m.email} in ${m.tenant_id}`}
                        style={{ width: 120, padding: "4px 8px" }}
                        value={m.role}
                        onChange={(e) => handleRoleChange(m, e.target.value)}
                      >
                        {ROLES.map((r) => (
                          <option key={r} value={r}>
                            {r}
                          </option>
                        ))}
                      </select>
                    )}
                  </td>
                  <td>
                    <span className={`badge ${m.status === "active" ? "badge-ok" : "badge-warn"}`}>
                      {m.status}
                    </span>
                  </td>
                  <td className="mono">{m.joined_at.slice(0, 10)}</td>
                  <td>
                    {!breakGlassActive ? (
                      <button
                        type="button"
                        className="btn btn-danger"
                        style={{ padding: "4px 9px", fontSize: 11 }}
                        onClick={() => handleRemoveMember(m)}
                      >
                        <Trash2 size={11} /> Remove
                      </button>
                    ) : (
                      <span style={{ fontSize: 11, color: "var(--text-muted)" }}>read-only</span>
                    )}
                  </td>
                </tr>
              ))}
              {members.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ color: "var(--text-muted)", fontSize: 12 }}>
                    {loading ? "Loading members..." : "No workspace members match the current filter."}
                  </td>
                </tr>
              ) : null}
            </tbody>
          </table>
          <PaginationBar
            offset={offset}
            limit={PAGE_SIZE}
            count={members.length}
            total={membersTotal}
            hasMore={membersHasMore}
            loading={loading}
            onChangeOffset={setOffset}
          />
        </div>
      ) : (
        <div className="card" style={{ padding: 0, overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Invited Email</th>
                <th>Tenant</th>
                <th>Role</th>
                <th>Invited By</th>
                <th>Expires</th>
                <th>Status</th>
                <th>Action</th>
              </tr>
            </thead>
            <tbody>
              {invites.map((inv) => (
                <tr key={inv.invite_id}>
                  <td className="mono">{inv.email}</td>
                  <td>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "3px 8px", fontSize: 11 }}
                      onClick={() => onInspectTenant(inv.tenant_id)}
                    >
                      <span className="mono">{inv.tenant_id}</span>
                      <ArrowRight size={11} />
                    </button>
                  </td>
                  <td>
                    <span className="badge mono">{inv.role}</span>
                  </td>
                  <td className="mono" style={{ fontSize: 11 }}>
                    {inv.invited_by_email}
                  </td>
                  <td className="mono">{inv.expires_at.slice(0, 10)}</td>
                  <td>
                    <span
                      className={`badge ${
                        inv.status === "pending" ? "badge-warn" : "badge-ok"
                      }`}
                    >
                      {inv.status}
                    </span>
                  </td>
                  <td>
                    {!breakGlassActive && inv.status === "pending" ? (
                      <button
                        type="button"
                        className="btn btn-danger"
                        style={{ padding: "4px 9px", fontSize: 11 }}
                        onClick={() => handleCancelInvite(inv)}
                      >
                        Cancel Invite
                      </button>
                    ) : (
                      <span style={{ fontSize: 11, color: "var(--text-muted)" }}>—</span>
                    )}
                  </td>
                </tr>
              ))}
              {invites.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ color: "var(--text-muted)", fontSize: 12 }}>
                    {loading ? "Loading invites..." : "No pending invitations match the current filter."}
                  </td>
                </tr>
              ) : null}
            </tbody>
          </table>
          <PaginationBar
            offset={offset}
            limit={PAGE_SIZE}
            count={invites.length}
            total={invitesTotal}
            hasMore={invitesHasMore}
            loading={loading}
            onChangeOffset={setOffset}
          />
        </div>
      )}
    </div>
  );
};
