import { useState } from "react";
import { NavLink, Outlet } from "react-router-dom";
import { Activity, CheckSquare, Cpu, KeyRound, Layers, ShieldCheck } from "lucide-react";
import { getStoredToken, setStoredToken } from "../api/client";

const NAV_ITEMS = [
  { to: "/", label: "Overview", icon: Activity },
  { to: "/tasks", label: "Tasks & Trace", icon: Layers },
  { to: "/approvals", label: "Approvals", icon: CheckSquare },
  { to: "/workers", label: "Workers & Sandboxes", icon: Cpu },
  { to: "/auth", label: "Tenants & Keys", icon: KeyRound },
  { to: "/audit", label: "Audit Log", icon: ShieldCheck },
];

export function Layout() {
  const [token, setToken] = useState(getStoredToken);

  return (
    <div className="flex min-h-screen bg-[#0B0D12] text-slate-100">
      <aside className="flex w-64 flex-col border-r border-slate-800/80 bg-[#11141C] p-4">
        <div className="mb-6 flex items-center gap-2.5 px-2">
          <div className="h-3 w-3 rounded-full bg-[#38BDF8] shadow-[0_0_12px_#38BDF8]" />
          <span className="text-lg font-semibold tracking-tight text-white">ORBIT Ops</span>
        </div>

        <nav className="flex flex-1 flex-col gap-1">
          {NAV_ITEMS.map(({ to, label, icon: Icon }) => (
            <NavLink
              key={to}
              to={to}
              end={to === "/"}
              className={({ isActive }) =>
                `flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm font-medium transition ${
                  isActive
                    ? "bg-[#38BDF8]/15 text-[#38BDF8]"
                    : "text-slate-400 hover:bg-slate-800/60 hover:text-slate-100"
                }`
              }
            >
              <Icon className="h-4 w-4" />
              {label}
            </NavLink>
          ))}
        </nav>

        <div className="mt-4 border-t border-slate-800 pt-4">
          <label className="mb-1 block text-xs font-medium text-slate-400" htmlFor="orbit-token">
            API Key / Bearer Token
          </label>
          <input
            id="orbit-token"
            type="password"
            placeholder="Local mode (optional)"
            value={token}
            onChange={(e) => {
              setToken(e.target.value);
              setStoredToken(e.target.value);
            }}
            className="w-full rounded-md border border-slate-700 bg-[#0B0D12] px-2.5 py-1.5 text-xs text-slate-200 placeholder-slate-500 focus:border-[#38BDF8] focus:outline-none"
          />
        </div>
      </aside>

      <main className="flex-1 overflow-auto p-6">
        <Outlet />
      </main>
    </div>
  );
}
