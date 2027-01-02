import React, { useCallback, useEffect, useState } from "react";
import { Copy, History, Image as ImageIcon, Plus, RotateCcw, Trash2, Upload } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { isSafeUrl, isValidHexColor, validateMediaFileMeta } from "../lib/format";
import type {
  AdminCmsRevisionsResponse,
  ChangelogEntryDto,
  ListChangelogResponse,
  ListSiteMediaAssetsResponse,
  ListStatusIncidentsResponse,
  SiteMediaAssetDto,
  StatusIncidentDto,
} from "../lib/types";
import type { PendingConfirmAction } from "./ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  breakGlassActive: boolean;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const CmsMediaStatusPanel: React.FC<Props> = ({
  api,
  breakGlassActive,
  onConfirm,
}) => {
  const [cms, setCms] = useState<AdminCmsRevisionsResponse | null>(null);
  const [heroTitle, setHeroTitle] = useState("");
  const [heroSubtitle, setHeroSubtitle] = useState("");
  const [ctaUrl, setCtaUrl] = useState("");
  const [accentHex, setAccentHex] = useState("#0a84ff");
  const [logoUrl, setLogoUrl] = useState("");
  const [changeNote, setChangeNote] = useState("");

  const [media, setMedia] = useState<SiteMediaAssetDto[]>([]);
  const [uploadAlt, setUploadAlt] = useState("");
  const [uploadSlot, setUploadSlot] = useState("hero_logo");

  const [incidents, setIncidents] = useState<StatusIncidentDto[]>([]);
  const [incTitle, setIncTitle] = useState("");
  const [incMsg, setIncMsg] = useState("");
  const [incSeverity, setIncSeverity] = useState("minor");
  const [incMaint, setIncMaint] = useState(false);

  const [changelog, setChangelog] = useState<ChangelogEntryDto[]>([]);
  const [chgSlug, setChgSlug] = useState("");
  const [chgVersion, setChgVersion] = useState("");
  const [chgTitle, setChgTitle] = useState("");
  const [chgSummary, setChgSummary] = useState("");
  const [chgPublished, setChgPublished] = useState(true);

  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const [c, m, i, ch] = await Promise.all([
        api.get<AdminCmsRevisionsResponse>("/api/admin/cms/revisions"),
        api.get<ListSiteMediaAssetsResponse>("/api/admin/cms/media"),
        api.get<ListStatusIncidentsResponse>("/api/admin/status-incidents"),
        api.get<ListChangelogResponse>("/api/admin/changelog?limit=50"),
      ]);
      setCms(c);
      const base = (c.draft?.content_json ?? c.published?.content_json ?? {}) as Record<string, unknown>;
      setHeroTitle(String(base.hero_title ?? ""));
      setHeroSubtitle(String(base.hero_subtitle ?? ""));
      setCtaUrl(String(base.cta_url ?? ""));
      setAccentHex(String(base.theme_accent_hex ?? "#0a84ff"));
      const imgs = (base.image_overrides ?? {}) as Record<string, unknown>;
      setLogoUrl(String(imgs.hero_logo ?? ""));
      setMedia(m.assets ?? []);
      setIncidents(i.incidents ?? []);
      setChangelog(ch.entries ?? []);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load CMS/media/status");
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const saveDraft = () => {
    setErr(null);
    if (accentHex.trim() && !isValidHexColor(accentHex)) {
      return setErr("Theme accent must be a strict #RRGGBB hex color.");
    }
    if (ctaUrl.trim() && !isSafeUrl(ctaUrl)) {
      return setErr("CTA URL must start with https:// or /.");
    }
    if (logoUrl.trim() && !isSafeUrl(logoUrl)) {
      return setErr("Image override URL must start with https:// or /.");
    }
    const existing = ((cms?.draft?.content_json ?? cms?.published?.content_json ?? {}) as Record<string, unknown>);
    const existingImgs = ((existing.image_overrides ?? {}) as Record<string, unknown>);
    const content_json: Record<string, unknown> = {
      ...existing,
      hero_title: heroTitle.trim(),
      hero_subtitle: heroSubtitle.trim(),
      theme_accent_hex: accentHex.trim(),
    };
    if (ctaUrl.trim()) {
      content_json.cta_url = ctaUrl.trim();
    } else {
      delete content_json.cta_url;
    }
    if (logoUrl.trim()) {
      content_json.image_overrides = { ...existingImgs, hero_logo: logoUrl.trim() };
    } else {
      const nextImgs = { ...existingImgs };
      delete nextImgs.hero_logo;
      if (Object.keys(nextImgs).length > 0) {
        content_json.image_overrides = nextImgs;
      } else {
        delete content_json.image_overrides;
      }
    }

    onConfirm({
      title: "Save CMS Draft",
      description: "Updates the unpublished draft copy & theme overrides.",
      onConfirm: async (reason) => {
        await api.put(
          "/api/admin/cms/draft",
          { content_json, change_note: changeNote.trim() || "UI copy update" },
          reason,
        );
        setMsg("Saved CMS draft.");
        setChangeNote("");
        await load();
      },
    });
  };

  const publishDraft = () => {
    onConfirm({
      title: "Publish CMS Draft Live",
      description: "Immediately updates public /v1/public/cms for site/ and cloud/.",
      onConfirm: async (reason) => {
        await api.post("/api/admin/cms/publish", {}, reason);
        setMsg("Published CMS draft live.");
        await load();
      },
    });
  };

  const handleFileUpload = async (file: File | undefined) => {
    if (!file) return;
    setErr(null);
    const check = validateMediaFileMeta(file);
    if (!check.ok) {
      setErr(check.error);
      return;
    }
    const buf = await file.arrayBuffer();
    const bytes = new Uint8Array(buf);
    let binary = "";
    for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
    const data_base64 = btoa(binary);
    onConfirm({
      title: `Upload Media: ${file.name}`,
      description: `Uploads verified ${file.type} (${file.size} bytes) to ArtifactStore.`,
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/cms/media/upload",
          {
            filename_hint: file.name,
            slot_key: uploadSlot.trim() || undefined,
            alt_text: uploadAlt.trim() || file.name,
            data_base64,
          },
          reason,
        );
        setUploadAlt("");
        setMsg(`Uploaded ${file.name}.`);
        await load();
      },
    });
  };

  const createIncident = () => {
    if (!incTitle.trim() || !incMsg.trim()) return setErr("Incident title and message required.");
    onConfirm({
      title: incMaint ? "Schedule Maintenance" : "Post Status Incident",
      description: incTitle.trim(),
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/status-incidents",
          {
            title: incTitle.trim(),
            message: incMsg.trim(),
            severity: incSeverity,
            status: incMaint ? "scheduled" : "investigating",
            is_maintenance: incMaint,
            affected_components: ["api"],
          },
          reason,
        );
        setIncTitle("");
        setIncMsg("");
        setMsg("Posted status incident.");
        await load();
      },
    });
  };

  const createChangelog = () => {
    if (!chgSlug.trim() || !chgTitle.trim()) return setErr("Changelog slug and title required.");
    onConfirm({
      title: `Publish Changelog: ${chgTitle.trim()}`,
      description: `Slug: ${chgSlug.trim()} · published=${chgPublished}`,
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/changelog",
          {
            slug: chgSlug.trim(),
            version_tag: chgVersion.trim() || undefined,
            title: chgTitle.trim(),
            category: "feature",
            summary_md: chgSummary,
            published: chgPublished,
          },
          reason,
        );
        setChgSlug("");
        setChgVersion("");
        setChgTitle("");
        setChgSummary("");
        setMsg("Saved changelog entry.");
        await load();
      },
    });
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      {err ? <div className="banner banner-error">{err}</div> : null}
      {msg ? <div className="banner banner-ok">{msg}</div> : null}

      {/* Live CMS Editor */}
      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>Live UI/UX Copy &amp; Theme CMS (Draft → Publish → Rollback)</strong>
          <span className="badge mono">
            Published v{cms?.published?.version_seq ?? 0}
            {cms?.draft ? ` · Draft v${cms.draft.version_seq}` : ""}
          </span>
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 8 }}>
          <input className="input" placeholder="Hero title" value={heroTitle} onChange={(e) => setHeroTitle(e.target.value)} disabled={breakGlassActive} />
          <input className="input" placeholder="Hero subtitle" value={heroSubtitle} onChange={(e) => setHeroSubtitle(e.target.value)} disabled={breakGlassActive} />
          <input className="input" placeholder="CTA URL (https:// or /...)" value={ctaUrl} onChange={(e) => setCtaUrl(e.target.value)} disabled={breakGlassActive} />
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input type="color" value={isValidHexColor(accentHex) ? accentHex : "#0a84ff"} onChange={(e) => setAccentHex(e.target.value)} disabled={breakGlassActive} />
            <input className="input mono" placeholder="#0a84ff" value={accentHex} onChange={(e) => setAccentHex(e.target.value)} disabled={breakGlassActive} />
          </div>
          <input className="input mono" placeholder="hero_logo image URL" value={logoUrl} onChange={(e) => setLogoUrl(e.target.value)} disabled={breakGlassActive} />
          <input className="input" placeholder="Change note" value={changeNote} onChange={(e) => setChangeNote(e.target.value)} disabled={breakGlassActive} />
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button type="button" className="btn" disabled={breakGlassActive} onClick={saveDraft}>
            Save Draft
          </button>
          <button type="button" className="btn btn-primary" disabled={breakGlassActive || !cms?.draft} onClick={publishDraft}>
            Publish Live
          </button>
        </div>

        {(cms?.history ?? []).length > 0 ? (
          <div style={{ display: "grid", gap: 4, borderTop: "1px solid var(--border-hairline)", paddingTop: 10 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--text-secondary)" }}>
              <History size={13} /> Revision History
            </div>
            {(cms?.history ?? []).slice(0, 6).map((rev) => (
              <div key={rev.revision_id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, fontSize: 11.5, padding: "4px 0" }}>
                <span className="mono">
                  v{rev.version_seq} [{rev.status}] — {rev.change_note || "revision"} ({rev.created_by})
                </span>
                <button
                  type="button"
                  className="btn"
                  style={{ padding: "2px 7px", fontSize: 11 }}
                  disabled={breakGlassActive}
                  onClick={() =>
                    onConfirm({
                      title: `Rollback CMS to v${rev.version_seq}`,
                      description: "Creates a new published revision containing that snapshot (append-only).",
                      onConfirm: async (reason) => {
                        await api.post(`/api/admin/cms/revisions/${encodeURIComponent(rev.revision_id)}/rollback`, {}, reason);
                        setMsg(`Rolled back CMS to v${rev.version_seq}.`);
                        await load();
                      },
                    })
                  }
                >
                  <RotateCcw size={11} /> Rollback
                </button>
              </div>
            ))}
          </div>
        ) : null}
      </div>

      {/* Media Library */}
      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <ImageIcon size={15} color="var(--accent)" />
          <strong style={{ fontSize: 14 }}>Media Library (PNG/JPEG/WebP/GIF, max 2 MiB)</strong>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
          <input className="input" style={{ width: 160 }} placeholder="slot_key" value={uploadSlot} onChange={(e) => setUploadSlot(e.target.value)} />
          <input className="input" style={{ width: 200 }} placeholder="Alt text" value={uploadAlt} onChange={(e) => setUploadAlt(e.target.value)} />
          <label className="btn btn-primary" style={{ cursor: breakGlassActive ? "not-allowed" : "pointer" }}>
            <Upload size={13} /> Upload Image
            <input
              type="file"
              accept="image/png,image/jpeg,image/webp,image/gif"
              style={{ display: "none" }}
              disabled={breakGlassActive}
              onChange={(e) => {
                void handleFileUpload(e.target.files?.[0]);
                e.target.value = "";
              }}
            />
          </label>
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(170px, 1fr))", gap: 10 }}>
          {media.map((a) => (
            <div key={a.media_id} style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 8, display: "grid", gap: 6 }}>
              <img
                src={a.url.replace("/v1/public/media/", "/api/public/media/")}
                alt={a.alt_text || a.media_id}
                style={{ width: "100%", height: 72, objectFit: "contain", background: "var(--fill)", borderRadius: 6 }}
              />
              <div className="mono" style={{ fontSize: 10, wordBreak: "break-all" }}>{a.media_id}</div>
              <div style={{ display: "flex", gap: 4 }}>
                <button
                  type="button"
                  className="btn"
                  style={{ padding: "2px 6px", fontSize: 10.5 }}
                  onClick={() => {
                    setLogoUrl(a.url);
                    setMsg(`Set hero_logo override to ${a.url}`);
                  }}
                >
                  <Copy size={10} /> Use
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  style={{ padding: "2px 6px", fontSize: 10.5 }}
                  disabled={breakGlassActive}
                  onClick={() =>
                    onConfirm({
                      title: `Delete media ${a.media_id}`,
                      description: "Removes asset metadata from the media library.",
                      danger: true,
                      onConfirm: async (reason) => {
                        await api.delete(`/api/admin/cms/media/${encodeURIComponent(a.media_id)}`, reason);
                        await load();
                      },
                    })
                  }
                >
                  <Trash2 size={10} />
                </button>
              </div>
            </div>
          ))}
          {media.length === 0 ? <div style={{ fontSize: 12, color: "var(--text-muted)" }}>No media uploaded yet.</div> : null}
        </div>
      </div>

      {/* Status Incidents & Scheduled Maintenance */}
      <div className="card" style={{ display: "grid", gap: 10 }}>
        <strong style={{ fontSize: 14 }}>Status Incidents &amp; Scheduled Maintenance ({incidents.length})</strong>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))", gap: 8, alignItems: "center" }}>
          <input className="input" placeholder="Incident / maintenance title" value={incTitle} onChange={(e) => setIncTitle(e.target.value)} />
          <select className="select" value={incSeverity} onChange={(e) => setIncSeverity(e.target.value)}>
            <option value="info">info</option>
            <option value="minor">minor</option>
            <option value="major">major</option>
            <option value="critical">critical</option>
          </select>
          <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
            <input type="checkbox" checked={incMaint} onChange={(e) => setIncMaint(e.target.checked)} />
            Scheduled maintenance
          </label>
        </div>
        <textarea className="input" rows={2} placeholder="Public status message…" value={incMsg} onChange={(e) => setIncMsg(e.target.value)} />
        <div>
          <button type="button" className="btn btn-primary" disabled={breakGlassActive} onClick={createIncident}>
            <Plus size={13} /> Post Incident
          </button>
        </div>
        {incidents.map((inc) => (
          <div key={inc.incident_id} style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 10, display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <div>
              <strong style={{ fontSize: 13 }}>{inc.title}</strong>{" "}
              <span className={`badge ${inc.status === "resolved" ? "badge-ok" : "badge-warn"}`}>{inc.status}</span>
              <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>{inc.message}</div>
            </div>
            {inc.status !== "resolved" ? (
              <button
                type="button"
                className="btn"
                disabled={breakGlassActive}
                onClick={() =>
                  onConfirm({
                    title: `Resolve incident: ${inc.title}`,
                    description: "Marks incident resolved on /status/.",
                    onConfirm: async (reason) => {
                      await api.patch(
                        `/api/admin/status-incidents/${encodeURIComponent(inc.incident_id)}`,
                        { status: "resolved", update_message: "Resolved by operator." },
                        reason,
                      );
                      await load();
                    },
                  })
                }
              >
                Resolve
              </button>
            ) : null}
          </div>
        ))}
      </div>

      {/* Changelog Publisher */}
      <div className="card" style={{ display: "grid", gap: 10 }}>
        <strong style={{ fontSize: 14 }}>Public Changelog Publisher ({changelog.length})</strong>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))", gap: 8 }}>
          <input className="input mono" placeholder="slug (e.g. v1-2-cms)" value={chgSlug} onChange={(e) => setChgSlug(e.target.value)} />
          <input className="input mono" placeholder="version_tag (v1.2.0)" value={chgVersion} onChange={(e) => setChgVersion(e.target.value)} />
          <input className="input" placeholder="Release title" value={chgTitle} onChange={(e) => setChgTitle(e.target.value)} />
          <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
            <input type="checkbox" checked={chgPublished} onChange={(e) => setChgPublished(e.target.checked)} />
            Published
          </label>
        </div>
        <textarea className="input" rows={2} placeholder="Release notes (rendered as safe plain text)…" value={chgSummary} onChange={(e) => setChgSummary(e.target.value)} />
        <div>
          <button type="button" className="btn btn-primary" disabled={breakGlassActive} onClick={createChangelog}>
            <Plus size={13} /> Save Changelog Entry
          </button>
        </div>
        {changelog.map((e) => (
          <div key={e.entry_id} style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 8, fontSize: 12, display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <span>
              <strong>{e.title}</strong> <span className="mono" style={{ color: "var(--text-muted)" }}>{e.version_tag ?? e.slug}</span>
            </span>
            <span className={`badge ${e.published ? "badge-ok" : ""}`}>{e.published ? "published" : "draft"}</span>
          </div>
        ))}
      </div>
    </div>
  );
};
