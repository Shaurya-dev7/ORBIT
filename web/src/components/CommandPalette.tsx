import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import {
  Activity,
  BarChart3,
  Cpu,
  Database,
  GitBranch,
  Globe,
  Play,
  Search,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  onSimulate: () => void;
}

interface PaletteItem {
  id: string;
  label: string;
  hint: string;
  icon: typeof Activity;
  action: () => void;
}

export function CommandPalette({ open, onClose, onSimulate }: CommandPaletteProps) {
  const navigate = useNavigate();
  const [query, setQuery] = useState("");

  useEffect(() => {
    if (!open) setQuery("");
  }, [open]);

  const items: PaletteItem[] = useMemo(
    () => [
      {
        id: "overview",
        label: "Go to Overview",
        hint: "/",
        icon: Activity,
        action: () => navigate("/"),
      },
      {
        id: "workflows",
        label: "Go to Workflows & Tasks",
        hint: "/workflows",
        icon: GitBranch,
        action: () => navigate("/workflows"),
      },
      {
        id: "analytics",
        label: "Go to Analytics & Savings",
        hint: "/analytics",
        icon: BarChart3,
        action: () => navigate("/analytics"),
      },
      {
        id: "providers",
        label: "Go to LLM Providers & Models",
        hint: "/providers",
        icon: Globe,
        action: () => navigate("/providers"),
      },
      {
        id: "approvals",
        label: "Go to Approvals & Safety",
        hint: "/approvals",
        icon: ShieldAlert,
        action: () => navigate("/approvals"),
      },
      {
        id: "workers",
        label: "Go to Workers & Fleet",
        hint: "/workers",
        icon: Cpu,
        action: () => navigate("/workers"),
      },
      {
        id: "governance",
        label: "Go to Governance & Audit",
        hint: "/governance",
        icon: ShieldCheck,
        action: () => navigate("/governance"),
      },
      {
        id: "memory",
        label: "Go to Memory",
        hint: "/memory",
        icon: Database,
        action: () => navigate("/memory"),
      },
      {
        id: "simulate",
        label: "Simulate $0 Demo Workflow",
        hint: "POST /v1/demo/simulate",
        icon: Play,
        action: onSimulate,
      },
    ],
    [navigate, onSimulate]
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (i) => i.label.toLowerCase().includes(q) || i.hint.toLowerCase().includes(q)
    );
  }, [items, query]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/70 px-4 pt-24 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label="Command palette"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-xl border border-[#2C3547] bg-[#11151E] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-3 border-b border-[#1F2633] px-4 py-3">
          <Search className="h-4 w-4 text-[#64748B]" />
          <input
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") onClose();
              if (e.key === "Enter" && filtered[0]) {
                filtered[0].action();
                onClose();
              }
            }}
            placeholder="Jump to page or run action..."
            className="w-full bg-transparent text-sm text-[#F1F5F9] placeholder-[#64748B] focus:outline-none"
          />
          <button
            type="button"
            onClick={onClose}
            className="rounded p-1 text-[#64748B] hover:bg-[#161B26] hover:text-[#F1F5F9]"
            aria-label="Close command palette"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <ul className="max-h-80 divide-y divide-[#1F2633]/60 overflow-y-auto py-1">
          {filtered.map((item) => {
            const Icon = item.icon;
            return (
              <li key={item.id}>
                <button
                  type="button"
                  onClick={() => {
                    item.action();
                    onClose();
                  }}
                  className="flex w-full items-center justify-between px-4 py-2.5 text-left text-sm text-[#F1F5F9] transition-colors hover:bg-[#161B26]"
                >
                  <span className="flex items-center gap-2.5">
                    <Icon className="h-4 w-4 text-[#60A5FA]" />
                    {item.label}
                  </span>
                  <span className="font-mono text-[11px] text-[#64748B]">
                    {item.hint}
                  </span>
                </button>
              </li>
            );
          })}
          {filtered.length === 0 && (
            <li className="px-4 py-6 text-center text-xs text-[#64748B]">
              No matching commands.
            </li>
          )}
        </ul>
      </div>
    </div>
  );
}
