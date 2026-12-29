import React, { useEffect, useRef, useState } from "react";
import { MoreHorizontal } from "lucide-react";

export interface ActionMenuItem {
  id: string;
  label: string;
  icon?: React.ReactNode;
  danger?: boolean;
  disabled?: boolean;
  dividerBefore?: boolean;
  onSelect: () => void;
}

export interface ActionMenuProps {
  ariaLabel: string;
  items: ActionMenuItem[];
  align?: "right" | "left";
}

export const ActionMenu: React.FC<ActionMenuProps> = ({
  ariaLabel,
  items,
  align = "right",
}) => {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDocDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey, true);
    const firstBtn = menuRef.current?.querySelector<HTMLButtonElement>(
      "button[role='menuitem']:not(:disabled)",
    );
    firstBtn?.focus();
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  const handleMenuKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
    const btns = Array.from(
      e.currentTarget.querySelectorAll<HTMLButtonElement>(
        "button[role='menuitem']:not(:disabled)",
      ),
    );
    if (btns.length === 0) return;
    const idx = btns.indexOf(document.activeElement as HTMLButtonElement);
    e.preventDefault();
    e.stopPropagation();
    let next = 0;
    if (e.key === "ArrowDown") next = idx < btns.length - 1 ? idx + 1 : 0;
    else if (e.key === "ArrowUp") next = idx > 0 ? idx - 1 : btns.length - 1;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = btns.length - 1;
    btns[next]?.focus();
  };

  return (
    <div
      ref={wrapRef}
      style={{ position: "relative", display: "inline-flex" }}
      onClick={(e) => e.stopPropagation()}
    >
      <button
        ref={triggerRef}
        type="button"
        aria-label={ariaLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
        style={{
          width: 28,
          height: 28,
          borderRadius: 6,
          border: open
            ? "1px solid var(--border-strong)"
            : "1px solid transparent",
          background: open ? "var(--border-hairline)" : "transparent",
          color: open ? "var(--ink-primary)" : "var(--ink-secondary)",
          display: "inline-flex",
          alignItems: "center",
          justifyContent: "center",
          cursor: "pointer",
          transition: "background-color 140ms ease, color 140ms ease",
        }}
      >
        <MoreHorizontal size={16} aria-hidden="true" />
      </button>

      {open && (
        <div
          ref={menuRef}
          role="menu"
          onKeyDown={handleMenuKeyDown}
          style={{
            position: "absolute",
            top: "calc(100% + 6px)",
            ...(align === "right" ? { right: 0 } : { left: 0 }),
            minWidth: 205,
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-hairline)",
            borderRadius: 9,
            padding: 6,
            boxShadow: "0 14px 36px rgba(0, 0, 0, 0.5)",
            zIndex: 70,
            display: "grid",
            gap: 2,
          }}
        >
          {items.map((item) => (
            <React.Fragment key={item.id}>
              {item.dividerBefore && (
                <div
                  role="separator"
                  style={{
                    height: 1,
                    background: "var(--border-hairline)",
                    margin: "4px 6px",
                  }}
                />
              )}
              <button
                type="button"
                role="menuitem"
                disabled={item.disabled}
                onClick={(e) => {
                  e.stopPropagation();
                  setOpen(false);
                  triggerRef.current?.focus();
                  item.onSelect();
                }}
                style={{
                  width: "100%",
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  padding: "6.5px 9px",
                  borderRadius: 6,
                  border: "none",
                  background: "transparent",
                  color: item.disabled
                    ? "#6b7280"
                    : item.danger
                      ? "var(--status-danger)"
                      : "var(--ink-primary)",
                  fontSize: "12.75px",
                  fontWeight: 500,
                  textAlign: "left",
                  cursor: item.disabled ? "not-allowed" : "pointer",
                }}
                onMouseEnter={(e) => {
                  if (item.disabled) return;
                  e.currentTarget.style.background = item.danger
                    ? "rgba(248, 113, 113, 0.1)"
                    : "var(--border-hairline)";
                }}
                onMouseLeave={(e) => {
                  e.currentTarget.style.background = "transparent";
                }}
              >
                {item.icon && (
                  <span style={{ display: "inline-flex", opacity: item.danger ? 0.9 : 0.72 }}>
                    {item.icon}
                  </span>
                )}
                <span>{item.label}</span>
              </button>
            </React.Fragment>
          ))}
        </div>
      )}
    </div>
  );
};
