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

function attachAdminBffErrorHandler(proxyServer: any) {
  proxyServer.on("error", (_err: unknown, _req: any, res: any) => {
    if (!res || res.headersSent || res.writableEnded) {
      return;
    }
    if (typeof res.writeHead === "function") {
      res.writeHead(502, {
        "Content-Type": "application/json; charset=utf-8",
        "Cache-Control": "no-store",
      });
    }
    if (typeof res.end === "function") {
      res.end(
        JSON.stringify({
          code: "ADMIN_BFF_UNREACHABLE",
          error: "ADMIN_BFF_UNREACHABLE",
          message:
            "Admin Worker BFF is not running on http://127.0.0.1:8788. Start it with: npm --prefix admin run dev:worker",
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

  proxy["/api/admin"] = {
    target: "http://127.0.0.1:8788",
    changeOrigin: true,
    configure: attachAdminBffErrorHandler,
  };

  proxy["/api"] = {
    target: "http://127.0.0.1:8788",
    changeOrigin: true,
    configure: attachAdminBffErrorHandler,
  };

  return {
    plugins: [react()],
    build: {
      outDir: "dist/client",
      emptyOutDir: true,
    },
    server: {
      port: 5175,
      proxy,
    },
  };
});
