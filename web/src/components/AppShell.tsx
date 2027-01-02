import { useEffect, useState } from "react";
import { NavLink, Outlet, useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { m } from "motion/react";
import {
  Activity,
  BarChart3,
  Cpu,
  Database,
  FileBadge2,
  FolderGit2,
  GitBranch,
  Globe,
  Menu,
  Play,
  Search,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  X,
} from "lucide-react";
import { ApiError, orbitApi } from "../api/client";
import { useOrbitStream } from "../hooks/useOrbitStream";
import { CommandPalette } from "./CommandPalette";

const NAV_ITEMS = [
  { to: "/", label: "Overview", icon: Activity, end: true },
  { to: "/workflows", label: "Workflows", icon: GitBranch },
  { to: "/workspaces", label: "Workspaces", icon: FolderGit2 },
  { to: "/worker-cards", label: "Worker Cards", icon: FileBadge2 },
  { to: "/analytics", label: "Analytics & Savings", icon: BarChart3 },
  { to: "/providers", label: "LLM Providers", icon: Globe },
  { to: "/memory", label: "Memory", icon: Database },
  { to: "/approvals", label: "Approvals & Safety", icon: ShieldAlert, badge: true },
  { to: "/workers", label: "Workers & Fleet", icon: Cpu },
  { to: "/governance", label: "Governance & Audit", icon: ShieldCheck },
];

export function AppShell() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [mobileNavOpen, setMobileNavOpen] = useState(false);
  const stream = useOrbitStream(50);

  const summaryQuery = useQuery({
    queryKey: ["dashboardSummary"],
    queryFn: orbitApi.dashboardSummary,
    retry: (failureCount, err) =>
      !(err instanceof ApiError && err.status === 401) && failureCount < 2,
    refetchInterval: (q) =>
      stream.status === "unauthorized" ||
      (q.state.error instanceof ApiError && q.state.error.status === 401)
        ? false
        : 4000,
  });

  const simulateMutation = useMutation({
    mutationFn: orbitApi.simulateDemo,
    onSuccess: () => {
      void queryClient.invalidateQueries();
      navigate("/workflows");
    },
  });

  useEffect(() => {
    const onAuthChange = () => {
      void queryClient.invalidateQueries();
    };
    const onStorage = (e: StorageEvent) => {
      if (e.key === "orbit_api_token" || e.key === null) {
        void queryClient.invalidateQueries();
      }
    };
    window.addEventListener("orbit-auth-changed", onAuthChange);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener("orbit-auth-changed", onAuthChange);
      window.removeEventListener("storage", onStorage);
    };
  }, [queryClient]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
      } else if (e.key === "Escape" && mobileNavOpen) {
        setMobileNavOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [mobileNavOpen]);

  const pendingApprovals = summaryQuery.data?.pending_approvals_count ?? 0;
  const tenantId = summaryQuery.data?.tenant_id ?? "default";
  const authMode = summaryQuery.data?.auth_mode ?? "local";

  const renderNavLinks = (onNavigate?: () => void) =>
    NAV_ITEMS.map((item) => {
      const Icon = item.icon;
      return (
        <NavLink
          key={item.to}
          to={item.to}
          end={item.end}
          onClick={onNavigate}
          className={({ isActive }) =>
            `flex items-center justify-between rounded-md px-3 py-2 text-[13px] font-medium transition-colors ${
              isActive
                ? "bg-[#161B26] text-white"
                : "text-[#94A3B8] hover:bg-[#11151E] hover:text-[#F1F5F9]"
            }`
          }
        >
          <span className="flex items-center gap-2.5">
            <Icon className="h-4 w-4 shrink-0" />
            {item.label}
          </span>
          {item.badge && pendingApprovals > 0 && (
            <span className="rounded-full bg-[#F59E0B]/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-[#FBBF24] tabular-nums">
              {pendingApprovals}
            </span>
          )}
        </NavLink>
      );
    });

  return (
    <div className="flex min-h-screen bg-[#0B0D12] text-[#F1F5F9]">
      {/* Desktop Sidebar */}
      <aside className="hidden w-60 shrink-0 flex-col border-r border-[#1F2633] bg-[#0D1017] lg:flex">
        <div className="flex h-14 items-center gap-2.5 border-b border-[#1F2633] px-5">
          <div className="flex h-7 w-7 items-center justify-center rounded-md border border-[#3B82F6]/30 bg-[#3B82F6]/15 text-[#60A5FA]">
            <Terminal className="h-4 w-4" />
          </div>
          <div>
            <span className="text-sm font-semibold tracking-tight text-white">
              ORBIT
            </span>
            <span className="ml-2 rounded border border-[#1F2633] bg-[#161B26] px-1.5 py-0.5 font-mono text-[10px] text-[#94A3B8]">
              KERNEL
            </span>
          </div>
        </div>

        <nav className="flex-1 space-y-1 p-3" aria-label="Primary navigation">
          {renderNavLinks()}
        </nav>

        <div className="border-t border-[#1F2633] p-4 text-xs text-[#94A3B8]">
          <div className="flex items-center justify-between">
            <span>Tenant</span>
            <span className="font-mono text-[#CBD5E1]">{tenantId}</span>
          </div>
          <div className="mt-1 flex items-center justify-between">
            <span>Auth Mode</span>
            <span className="font-mono text-[#CBD5E1]">{authMode}</span>
          </div>
        </div>
      </aside>

      {/* Mobile Drawer */}
      {mobileNavOpen && (
        <div
          className="fixed inset-0 z-40 bg-black/60 lg:hidden"
          onClick={() => setMobileNavOpen(false)}
        >
          <aside
            className="flex h-full w-64 flex-col border-r border-[#1F2633] bg-[#0D1017] p-4"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mb-4 flex items-center justify-between">
              <span className="text-sm font-semibold text-white">ORBIT</span>
              <button
                type="button"
                aria-label="Close navigation menu"
                onClick={() => setMobileNavOpen(false)}
                className="flex min-h-11 min-w-11 items-center justify-center rounded-md text-[#94A3B8] hover:bg-[#161B26] hover:text-white"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <nav className="space-y-1">
              {renderNavLinks(() => setMobileNavOpen(false))}
            </nav>
          </aside>
        </div>
      )}

      {/* Main Content Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-30 flex h-14 items-center justify-between gap-3 border-b border-[#1F2633] bg-[#0B0D12]/90 px-4 backdrop-blur-md lg:px-6">
          <div className="flex items-center gap-3">
            <button
              type="button"
              onClick={() => setMobileNavOpen(true)}
              className="rounded-md border border-[#1F2633] p-1.5 text-[#94A3B8] hover:text-white lg:hidden"
              aria-label="Open menu"
            >
              <Menu className="h-4 w-4" />
            </button>
            <button
              type="button"
              onClick={() => setPaletteOpen(true)}
              className="flex items-center gap-2 rounded-md border border-[#1F2633] bg-[#11151E] px-3 py-1.5 text-xs text-[#94A3B8] transition-colors hover:border-[#2C3547] hover:text-[#F1F5F9]"
            >
              <Search className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Command Palette</span>
              <kbd className="rounded border border-[#1F2633] bg-[#0B0D12] px-1.5 py-0.5 font-mono text-[10px] text-[#64748B]">
                Ctrl+K
              </kbd>
            </button>
          </div>

          <div className="flex items-center gap-3">
            <div
              className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[11px] font-medium ${
                stream.status === "connected"
                  ? "border-[#10B981]/30 bg-[#10B981]/10 text-[#34D399]"
                  : stream.status === "unauthorized"
                    ? "border-[#EF4444]/30 bg-[#EF4444]/10 text-[#F87171]"
                    : stream.status === "reconnecting"
                      ? "border-[#F59E0B]/30 bg-[#F59E0B]/10 text-[#FBBF24]"
                      : "border-[#334155] bg-[#161B26] text-[#94A3B8]"
              }`}
            >
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  stream.status === "connected"
                    ? "animate-pulse bg-[#10B981]"
                    : stream.status === "unauthorized"
                      ? "bg-[#EF4444]"
                      : stream.status === "reconnecting"
                        ? "bg-[#F59E0B]"
                        : "bg-[#64748B]"
                }`}
              />
              {stream.status === "connected"
                ? "Live"
                : stream.status === "unauthorized"
                  ? "Auth Required"
                  : stream.status === "reconnecting"
                    ? "Reconnecting"
                    : "Disconnected"}
            </div>

            <button
              type="button"
              onClick={() => simulateMutation.mutate()}
              disabled={simulateMutation.isPending}
              className="inline-flex items-center gap-1.5 rounded-md bg-[#3B82F6] px-3 py-1.5 text-xs font-medium text-white transition-colors hover:bg-[#2563EB] disabled:opacity-50"
            >
              <Play className="h-3.5 w-3.5" />
              {simulateMutation.isPending ? "Simulating..." : "Simulate Workflow"}
            </button>
          </div>
        </header>

        <main className="mx-auto w-full max-w-[1440px] flex-1 p-4 lg:p-6">
          <m.div
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.2 }}
          >
            <Outlet context={stream} />
          </m.div>
        </main>
      </div>

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onSimulate={() => simulateMutation.mutate()}
      />
    </div>
  );
}
