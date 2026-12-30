import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";

function rewriteLocalSetCookie(raw: string): string {
  let out = raw
    .replace(/;\s*domain=[^;]*/gi, "")
    .replace(/;\s*path=[^;]*/gi, "; Path=/")
    .replace(/;\s*samesite=none/gi, "; SameSite=Lax")
    .replace(/;\s*secure\b/gi, "")
    .replace(/;\s*partitioned\b/gi, "")
    .replace(/^__Secure-/i, "__orbit_sec_")
    .replace(/^__Host-/i, "__orbit_host_");
  if (!/;\s*path=/i.test(out)) {
    out += "; Path=/";
  }
  return out;
}

function attachLocalBffErrorHandler(proxyServer: any) {
  proxyServer.on("error", (_err: unknown, _req: any, res: any) => {
    if (!res || res.headersSent || res.writableEnded) {
      return;
    }
    if (typeof res.writeHead === "function") {
      res.writeHead(503, {
        "Content-Type": "application/json; charset=utf-8",
        "Cache-Control": "no-store",
      });
    }
    if (typeof res.end === "function") {
      res.end(
        JSON.stringify({
          error: "LOCAL_BFF_STARTING",
          service: "worker_8787",
          message: "Cloud Worker BFF is starting on 127.0.0.1:8787",
        }),
      );
    }
  });
}

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, ".", "");
  const neonAuthTarget = (env.VITE_NEON_AUTH_URL || "").replace(/\/+$/, "");

  const proxy: Record<string, any> = {};

  if (neonAuthTarget) {
    const parsed = new URL(neonAuthTarget);
    const basePath = parsed.pathname.replace(/\/+$/, "");
    proxy["/api/neon-auth"] = {
      target: parsed.origin,
      changeOrigin: true,
      rewrite: (p: string) => `${basePath}${p.replace(/^\/api\/neon-auth/, "")}`,
      configure: (proxyServer: any) => {
        proxyServer.on("proxyReq", (proxyReq: any, req: any) => {
          const cookie = req.headers?.cookie;
          if (typeof cookie === "string") {
            proxyReq.setHeader(
              "cookie",
              cookie
                .replace(/(^|;\s*)__orbit_sec_/g, "$1__Secure-")
                .replace(/(^|;\s*)__orbit_host_/g, "$1__Host-"),
            );
          }
        });
        proxyServer.on("proxyRes", (proxyRes: any) => {
          const sc = proxyRes.headers?.["set-cookie"];
          if (Array.isArray(sc)) {
            proxyRes.headers["set-cookie"] = sc.map(rewriteLocalSetCookie);
          }
        });
      },
    };
  }

  // Stream SSE without buffering
  proxy["/api/cloud/events/stream"] = {
    target: "http://127.0.0.1:8787",
    changeOrigin: true,
    timeout: 0,
    proxyTimeout: 0,
    configure: attachLocalBffErrorHandler,
  };

  // Fallback for /api/cloud/* and /api/mcp (must come AFTER more specific /api/neon-auth)
  proxy["/api"] = {
    target: "http://127.0.0.1:8787",
    changeOrigin: true,
    configure: attachLocalBffErrorHandler,
  };

  return {
    base: "/app/",
    appType: "spa",
    plugins: [react()],
    optimizeDeps: {
      include: ["react", "react-dom", "lucide-react"],
    },
    build: {
      outDir: "dist/client",
      emptyOutDir: true,
      rollupOptions: {
        output: {
          manualChunks(id) {
            if (id.includes("node_modules/react/") || id.includes("node_modules/react-dom/")) {
              return "vendor-react";
            }
            if (id.includes("node_modules/lucide-react/")) {
              return "vendor-icons";
            }
            if (id.includes("/components/OrbitCloudDocs")) {
              return "chunk-docs";
            }
            if (id.includes("/components/OrbitAuthPage")) {
              return "chunk-auth";
            }
            if (id.includes("/components/OrbitCloudLanding")) {
              return "chunk-landing";
            }
            if (
              id.includes("/components/ConfirmActionModal") ||
              id.includes("/components/ToastProvider") ||
              id.includes("/components/ActionMenu") ||
              id.includes("/components/OrbitB2BFooter") ||
              id.includes("/components/SectionErrorBoundary") ||
              id.includes("/components/ThemeToggle") ||
              id.includes("/components/VirtualList")
            ) {
              return "chunk-ui";
            }
            if (id.includes("/components/DashboardView") || id.includes("/components/DashboardCharts")) {
              return "chunk-dashboard";
            }
            if (id.includes("/components/ConsoleView") || id.includes("/components/LiveRunsView") || id.includes("/components/ApprovalsView")) {
              return "chunk-ops";
            }
            if (id.includes("/components/AccountLayout") || id.includes("/components/ProfileSettingsView") || id.includes("/components/OnboardingProfile")) {
              return "chunk-account";
            }
          },
        },
      },
    },
    server: {
      port: 5173,
      strictPort: true,
      host: "127.0.0.1",
      warmup: {
        clientFiles: [
          "./src/main.tsx",
          "./src/App.tsx",
          "./src/components/OrbitCloudLanding.tsx",
          "./src/components/OrbitCloudDocs.tsx",
          "./src/components/AccountLayout.tsx",
          "./src/components/DashboardView.tsx",
        ],
      },
      proxy,
    },
  };
});
