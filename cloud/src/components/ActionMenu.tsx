import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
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

interface MenuCoords {
  top: number;
  left: number;
  placement: "bottom" | "top";
}

const VIEWPORT_MARGIN = 8;
const TRIGGER_GAP = 6;
const ESTIMATED_ITEM_HEIGHT = 34;

export const ActionMenu: React.FC<ActionMenuProps> = ({
  ariaLabel,
  items,
  align = "right",
}) => {
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<MenuCoords | null>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const computeCoords = useCallback((): MenuCoords | null => {
    const trigger = triggerRef.current;
    if (!trigger || typeof window === "undefined") return null;

    const triggerRect = trigger.getBoundingClientRect();
    const menuEl = menuRef.current;
    const menuHeight =
      menuEl?.offsetHeight && menuEl.offsetHeight > 0
        ? menuEl.offsetHeight
        : items.length * ESTIMATED_ITEM_HEIGHT + 16;
    const menuWidth =
      menuEl?.offsetWidth && menuEl.offsetWidth > 0 ? menuEl.offsetWidth : 210;

    const spaceBelow = window.innerHeight - triggerRect.bottom;
    const flipUp =
      triggerRect.bottom + menuHeight + 12 > window.innerHeight &&
      triggerRect.top - menuHeight - TRIGGER_GAP >= VIEWPORT_MARGIN;

    const placement: "bottom" | "top" =
      flipUp || (spaceBelow < menuHeight + 12 && triggerRect.top > spaceBelow)
        ? "top"
        : "bottom";

    let top =
      placement === "top"
        ? triggerRect.top - menuHeight - TRIGGER_GAP
        : triggerRect.bottom + TRIGGER_GAP;
    top = Math.max(
      VIEWPORT_MARGIN,
      Math.min(top, window.innerHeight - menuHeight - VIEWPORT_MARGIN),
    );

    let left =
      align === "right" ? triggerRect.right - menuWidth : triggerRect.left;
    left = Math.max(
      VIEWPORT_MARGIN,
      Math.min(left, window.innerWidth - menuWidth - VIEWPORT_MARGIN),
    );

    return { top, left, placement };
  }, [align, items.length]);

  useLayoutEffect(() => {
    if (!open) {
      setCoords(null);
      return;
    }
    const next = computeCoords();
    if (next) setCoords(next);
  }, [open, computeCoords]);

  useEffect(() => {
    if (!open) return;

    const closeMenu = () => setOpen(false);

    const onPointerDown = (e: PointerEvent | MouseEvent) => {
      const target = e.target as Node;
      if (wrapRef.current?.contains(target)) return;
      if (menuRef.current?.contains(target)) return;
      setOpen(false);
    };

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };

    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKey, true);
    window.addEventListener("scroll", closeMenu, true);
    window.addEventListener("resize", closeMenu);

    const rafId = window.requestAnimationFrame(() => {
      const firstBtn = menuRef.current?.querySelector<HTMLButtonElement>(
        "button[role='menuitem']:not(:disabled)",
      );
      firstBtn?.focus();
    });

    return () => {
      window.cancelAnimationFrame(rafId);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", closeMenu, true);
      window.removeEventListener("resize", closeMenu);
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

  const menuNode = open ? (
    <div
      ref={menuRef}
      role="menu"
      data-placement={coords?.placement ?? "bottom"}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={handleMenuKeyDown}
      style={{
        position: "fixed",
        top: coords?.top ?? 0,
        left: coords?.left ?? 0,
        visibility: coords ? "visible" : "hidden",
        minWidth: 210,
        background: "var(--glass-bg-elevated, var(--bg-elevated))",
        backdropFilter: "blur(var(--glass-blur, 18px)) saturate(140%)",
        WebkitBackdropFilter: "blur(var(--glass-blur, 18px)) saturate(140%)",
        border: "1px solid var(--glass-border-strong, var(--border-strong))",
        borderRadius: 10,
        padding: 6,
        boxShadow: "var(--shadow-popover, 0 18px 44px rgba(0, 0, 0, 0.5))",
        zIndex: 90,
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
                ? "var(--ink-muted)"
                : item.danger
                  ? "var(--status-danger)"
                  : "var(--ink-primary)",
              fontSize: "12.75px",
              fontWeight: 500,
              textAlign: "left",
              cursor: item.disabled ? "not-allowed" : "pointer",
              transition: "background-color 120ms ease",
            }}
            onMouseEnter={(e) => {
              if (item.disabled) return;
              e.currentTarget.style.background = item.danger
                ? "var(--status-danger-bg, rgba(248, 113, 113, 0.12))"
                : "var(--border-hairline)";
            }}
            onMouseLeave={(e) => {
              e.currentTarget.style.background = "transparent";
            }}
          >
            {item.icon && (
              <span style={{ display: "inline-flex", opacity: item.danger ? 0.92 : 0.78 }}>
                {item.icon}
              </span>
            )}
            <span>{item.label}</span>
          </button>
        </React.Fragment>
      ))}
    </div>
  ) : null;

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

      {open &&
        (typeof document !== "undefined"
          ? createPortal(menuNode, document.body)
          : menuNode)}
    </div>
  );
};
