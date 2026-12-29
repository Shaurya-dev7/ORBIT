import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, Search } from "lucide-react";
import { useDebouncedValue } from "../lib/useDebouncedValue";

export interface ProviderOption {
  id: string;
  label: string;
  category: string;
  placeholder: string;
}

interface ProviderSelectProps {
  providers: ProviderOption[];
  value: string;
  onChange: (providerId: string) => void;
}

export function ProviderSelect({ providers, value, onChange }: ProviderSelectProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const debouncedQuery = useDebouncedValue(query, 280);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);

  const selected = useMemo(
    () => providers.find((p) => p.id === value) ?? providers[0],
    [providers, value],
  );

  const filtered = useMemo(() => {
    const q = debouncedQuery.trim().toLowerCase();
    if (!q) return providers;
    return providers.filter(
      (p) =>
        p.id.toLowerCase().includes(q) ||
        p.label.toLowerCase().includes(q) ||
        p.category.toLowerCase().includes(q),
    );
  }, [providers, debouncedQuery]);

  useEffect(() => {
    if (!open) return;
    searchRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onClickOutside = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("mousedown", onClickOutside);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mousedown", onClickOutside);
    };
  }, [open]);

  return (
    <div ref={rootRef} style={{ position: "relative", minWidth: 210, width: "100%" }}>
      <button
        type="button"
        className="input"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label="Service provider"
        onClick={() => setOpen((v) => !v)}
        style={{
          width: "100%",
          minHeight: 40,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          cursor: "pointer",
          textAlign: "left",
          background: "var(--bg-inset)",
          borderColor: open ? "var(--accent-brand)" : "var(--border-hairline)",
        }}
      >
        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
          {selected.label}{" "}
          <span style={{ color: "var(--ink-muted)", fontSize: 12 }}>({selected.id})</span>
        </span>
        <ChevronDown size={15} aria-hidden="true" style={{ flexShrink: 0 }} />
      </button>

      {open && (
        <div
          role="listbox"
          aria-label="Select service provider"
          style={{
            position: "absolute",
            top: "calc(100% + 6px)",
            left: 0,
            width: "max(100%, 300px)",
            maxWidth: "90vw",
            background: "var(--bg-surface)",
            border: "1px solid var(--border-strong)",
            borderRadius: 10,
            boxShadow: "0 18px 40px rgba(0, 0, 0, 0.65)",
            zIndex: 60,
            overflow: "hidden",
          }}
        >
          <div
            style={{
              padding: "9px 10px",
              borderBottom: "1px solid rgba(244, 234, 213, 0.1)",
              background: "var(--bg-inset)",
              display: "flex",
              alignItems: "center",
              gap: 8,
            }}
          >
            <Search size={14} color="var(--accent-brand)" aria-hidden="true" style={{ flexShrink: 0 }} />
            <input
              ref={searchRef}
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search 24 providers..."
              aria-label="Search providers in dropdown"
              style={{
                width: "100%",
                border: 0,
                background: "transparent",
                color: "var(--ink-primary)",
                fontSize: 13,
                outline: "none",
              }}
            />
          </div>

          <div style={{ maxHeight: 260, overflowY: "auto", padding: 6, scrollbarWidth: "none" }}>
            {filtered.length === 0 ? (
              <div style={{ padding: "12px 10px", fontSize: 12.5, color: "var(--ink-muted)" }}>
                No provider matches &ldquo;{query}&rdquo;.
              </div>
            ) : (
              filtered.map((p) => {
                const isSelected = p.id === value;
                return (
                  <button
                    key={p.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onClick={() => {
                      onChange(p.id);
                      setOpen(false);
                      setQuery("");
                    }}
                    style={{
                      width: "100%",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      padding: "8px 10px",
                      borderRadius: 7,
                      border: 0,
                      background: isSelected ? "var(--ink-primary)" : "transparent",
                      color: isSelected ? "var(--btn-primary-ink)" : "var(--ink-primary)",
                      fontSize: 13,
                      cursor: "pointer",
                      textAlign: "left",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontWeight: isSelected ? 700 : 600 }}>
                        {p.label}{" "}
                        <span
                          className="mono"
                          style={{
                            fontSize: 11,
                            opacity: isSelected ? 0.85 : 0.68,
                          }}
                        >
                          ({p.id})
                        </span>
                      </div>
                      <div
                        style={{
                          fontSize: 11,
                          opacity: isSelected ? 0.82 : 0.65,
                        }}
                      >
                        {p.category}
                      </div>
                    </div>
                    {isSelected && <Check size={14} aria-hidden="true" style={{ flexShrink: 0 }} />}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
