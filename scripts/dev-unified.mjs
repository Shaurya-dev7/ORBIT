import { spawn, execSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const isPreview = process.argv.includes("--preview");
const GATEWAY_PORT = 3000;
const ORBITD_PORT = 8080;
const WORKER_PORT = 8787;
const CLOUD_VITE_PORT = 5173;
const SITE_ASTRO_PORT = 4321;

const children = [];
let shuttingDown = false;

function loadEnvFile(filePath) {
  const out = {};
  if (!fs.existsSync(filePath)) return out;
  for (const line of fs.readFileSync(filePath, "utf8").split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const eq = trimmed.indexOf("=");
    if (eq <= 0) continue;
    const k = trimmed.slice(0, eq).trim();
    let v = trimmed.slice(eq + 1).trim();
    if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) {
      v = v.slice(1, -1);
    }
    out[k] = v;
  }
  return out;
}

function prefixStream(stream, label, colorCode) {
  let buf = "";
  stream.on("data", (chunk) => {
    buf += chunk.toString();
    const lines = buf.split(/\r?\n/);
    buf = lines.pop() ?? "";
    for (const l of lines) {
      if (l.trim()) console.log(`\x1b[${colorCode}m[${label}]\x1b[0m ${l}`);
    }
  });
}

function spawnManaged(label, cmd, args, cwd, extraEnv, colorCode, autoRestart = false) {
  const isWinBatch = process.platform === "win32" && !cmd.toLowerCase().endsWith(".exe");
  const spawnCmd = isWinBatch ? "cmd.exe" : cmd;
  const spawnArgs = isWinBatch ? ["/d", "/c", cmd, ...args] : args;
  const proc = spawn(spawnCmd, spawnArgs, {
    cwd,
    env: { ...process.env, ...extraEnv },
    shell: false,
    stdio: ["ignore", "pipe", "pipe"],
  });
  children.push(proc);
  prefixStream(proc.stdout, label, colorCode);
  prefixStream(proc.stderr, label, colorCode);
  proc.on("exit", (code) => {
    if (!shuttingDown && code !== 0 && code !== null) {
      console.error(`[${label}] exited with code ${code}`);
    }
    if (!shuttingDown && autoRestart) {
      console.log(`[${label}] restarting in 1500ms...`);
      setTimeout(() => {
        if (!shuttingDown) {
          spawnManaged(label, cmd, args, cwd, extraEnv, colorCode, true);
        }
      }, 1500);
    }
  });
  return proc;
}

async function isHealthy(url) {
  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(1200) });
    return res.status < 500;
  } catch {
    return false;
  }
}

async function waitForUrl(url, label, timeoutMs = 45_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await isHealthy(url)) return;
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error(`${label} did not become ready at ${url} within ${timeoutMs}ms`);
}

function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  console.log("\n[orbit] Shutting down all services cleanly...");
  for (const proc of children) {
    if (!proc.pid) continue;
    try {
      if (process.platform === "win32") {
        execSync(`taskkill /PID ${proc.pid} /T /F`, { stdio: "ignore" });
      } else {
        proc.kill("SIGTERM");
      }
    } catch {
      // already exited
    }
  }
  process.exit(0);
}

process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".webp": "image/webp",
  ".jpg": "image/jpeg",
  ".xml": "application/xml; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".woff2": "font/woff2",
};

function serveUnifiedStatic(req, res) {
  const unifiedDir = path.join(root, "dist", "web-unified");
  const reqUrl = new URL(req.url || "/", `http://127.0.0.1:${GATEWAY_PORT}`);
  const pathname = decodeURIComponent(reqUrl.pathname);

  const isApp = pathname.startsWith("/app/");
  let candidate = path.join(unifiedDir, pathname.replace(/^\/+/, ""));
  if (fs.existsSync(candidate) && fs.statSync(candidate).isDirectory()) {
    candidate = path.join(candidate, "index.html");
  }
  let status = 200;
  if (!fs.existsSync(candidate) || !fs.statSync(candidate).isFile()) {
    if (isApp && !path.basename(pathname).includes(".")) {
      candidate = path.join(unifiedDir, "app", "index.html");
    } else {
      const notFound = path.join(unifiedDir, "404.html");
      if (fs.existsSync(notFound)) {
        candidate = notFound;
        status = 404;
      } else {
        res.writeHead(404, { "content-type": "text/plain" });
        res.end("Not Found");
        return;
      }
    }
  }

  const ext = path.extname(candidate).toLowerCase();
  const headers = {
    "content-type": MIME[ext] || "application/octet-stream",
    "x-content-type-options": "nosniff",
    "x-frame-options": "DENY",
    "referrer-policy": "strict-origin-when-cross-origin",
  };
  if (isApp) {
    headers["x-robots-tag"] = "noindex, nofollow";
  }
  if (pathname.startsWith("/_astro/") || pathname.startsWith("/app/assets/")) {
    headers["cache-control"] = "public, max-age=31536000, immutable";
  }
  res.writeHead(status, headers);
  fs.createReadStream(candidate).pipe(res);
}

function proxyHttp(req, res, targetPort, overridePath) {
  const fwdHeaders = { ...req.headers, host: `127.0.0.1:${targetPort}` };
  const proxyReq = http.request(
    {
      hostname: "127.0.0.1",
      port: targetPort,
      path: overridePath ?? req.url,
      method: req.method,
      headers: fwdHeaders,
    },
    (proxyRes) => {
      res.writeHead(proxyRes.statusCode || 502, proxyRes.headers);
      proxyRes.pipe(res);
    },
  );
  proxyReq.on("error", (err) => {
    if (!res.headersSent) {
      res.writeHead(502, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "BAD_GATEWAY", message: err.message }));
    }
  });
  req.pipe(proxyReq);
}

function proxyWs(req, socket, head, targetPort) {
  const upstream = net.connect(targetPort, "127.0.0.1", () => {
    const rawHeaders = Object.entries(req.headers)
      .map(([k, v]) => `${k}: ${Array.isArray(v) ? v.join(", ") : v}`)
      .join("\r\n");
    upstream.write(`${req.method} ${req.url} HTTP/${req.httpVersion}\r\n${rawHeaders}\r\n\r\n`);
    if (head?.length) upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on("error", () => socket.destroy());
  socket.on("error", () => upstream.destroy());
}

async function main() {
  const devEnv = {
    ...loadEnvFile(path.join(root, ".env.local")),
    ...loadEnvFile(path.join(root, "cloud", ".dev.vars")),
  };

  if (!(await isHealthy(`http://127.0.0.1:${ORBITD_PORT}/v1/health`))) {
    const relBin = path.join(root, "target", "release", process.platform === "win32" ? "orbitd.exe" : "orbitd");
    const dbgBin = path.join(root, "target", "debug", process.platform === "win32" ? "orbitd.exe" : "orbitd");
    const bin = fs.existsSync(relBin) ? relBin : fs.existsSync(dbgBin) ? dbgBin : null;
    if (!bin) {
      throw new Error("orbitd binary not found in target/release or target/debug. Run `cargo build --release -p orbitd` first.");
    }
    const dataDir = path.join(root, "target", "local_self_test");
    fs.mkdirSync(dataDir, { recursive: true });
    const vaultKeyFile = path.join(dataDir, ".vault_master_key");
    const vaultMasterKey = fs.existsSync(vaultKeyFile)
      ? fs.readFileSync(vaultKeyFile, "utf8").trim()
      : devEnv.ORBIT_VAULT_MASTER_KEY ||
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    spawnManaged(
      "orbitd",
      bin,
      ["--auth-mode", "api_key"],
      root,
      {
        ORBIT_BIND_ADDR: `127.0.0.1:${ORBITD_PORT}`,
        ORBIT_DATA_DIR: dataDir,
        ORBIT_REQUIRE_TENANT_BYOK: "1",
        ORBIT_ENFORCE_CREDITS: "1",
        ORBIT_VAULT_MASTER_KEY: vaultMasterKey,
        ORBIT_API_KEY: devEnv.ORBIT_ADMIN_API_KEY || "orb_dev_local_admin",
        ORBIT_BOOTSTRAP_ADMIN_KEY: devEnv.ORBIT_ADMIN_API_KEY || "orb_dev_local_admin",
      },
      "33",
      true,
    );
    await waitForUrl(`http://127.0.0.1:${ORBITD_PORT}/v1/health`, "orbitd");
  } else {
    console.log("[orbitd] Reusing healthy instance on 127.0.0.1:8080");
  }

  if (!(await isHealthy(`http://127.0.0.1:${WORKER_PORT}/api/public/status`))) {
    spawnManaged(
      "bff",
      "npx",
      ["wrangler", "dev", "--port", String(WORKER_PORT), "--ip", "127.0.0.1"],
      path.join(root, "cloud"),
      {},
      "36",
      true,
    );
    await waitForUrl(`http://127.0.0.1:${WORKER_PORT}/api/public/status`, "Cloud Worker BFF");
  } else {
    console.log("[bff] Reusing healthy instance on 127.0.0.1:8787");
  }

  if (!isPreview) {
    if (!(await isHealthy(`http://127.0.0.1:${CLOUD_VITE_PORT}/app/`))) {
      spawnManaged(
        "cloud",
        "npm",
        ["run", "dev", "--", "--port", String(CLOUD_VITE_PORT), "--host", "127.0.0.1"],
        path.join(root, "cloud"),
        {},
        "35",
      );
    } else {
      console.log("[cloud] Reusing healthy instance on 127.0.0.1:5173");
    }
    if (!(await isHealthy(`http://127.0.0.1:${SITE_ASTRO_PORT}/`))) {
      spawnManaged(
        "site",
        "npm",
        ["run", "dev", "--", "--port", String(SITE_ASTRO_PORT), "--host", "127.0.0.1"],
        path.join(root, "site"),
        {},
        "32",
      );
    } else {
      console.log("[site] Reusing healthy instance on 127.0.0.1:4321");
    }
    await Promise.all([
      waitForUrl(`http://127.0.0.1:${CLOUD_VITE_PORT}/app/`, "Cloud Vite"),
      waitForUrl(`http://127.0.0.1:${SITE_ASTRO_PORT}/`, "Site Astro"),
    ]);
  } else if (!fs.existsSync(path.join(root, "dist", "web-unified", "index.html"))) {
    throw new Error("Unified build missing. Run `npm run build:web` before `npm run preview:unified`.");
  }

  const server = http.createServer((req, res) => {
    const reqUrl = new URL(req.url || "/", `http://localhost:${GATEWAY_PORT}`);
    const p = reqUrl.pathname;

    if (p === "/api/health") {
      return proxyHttp(req, res, WORKER_PORT, "/api/public/status");
    }
    if (p.startsWith("/api/")) {
      return proxyHttp(req, res, WORKER_PORT);
    }
    if (p === "/app") {
      res.writeHead(301, { location: `/app/${reqUrl.search}` });
      res.end();
      return;
    }
    if (p === "/console") {
      res.writeHead(302, { location: `/app/console${reqUrl.search}` });
      res.end();
      return;
    }
    if (p === "/dashboard") {
      res.writeHead(302, { location: `/app/dashboard${reqUrl.search}` });
      res.end();
      return;
    }
    if (p === "/login") {
      res.writeHead(302, { location: `/app/${reqUrl.search}` });
      res.end();
      return;
    }
    if (p === "/onboarding" || p === "/onboarding/") {
      res.writeHead(302, { location: `/app/onboarding${reqUrl.search}` });
      res.end();
      return;
    }
    if (isPreview) {
      return serveUnifiedStatic(req, res);
    }
    if (p.startsWith("/app/")) {
      return proxyHttp(req, res, CLOUD_VITE_PORT);
    }
    return proxyHttp(req, res, SITE_ASTRO_PORT);
  });

  server.on("upgrade", (req, socket, head) => {
    if (isPreview) return socket.destroy();
    const p = new URL(req.url || "/", `http://localhost:${GATEWAY_PORT}`).pathname;
    if (p.startsWith("/app/")) {
      return proxyWs(req, socket, head, CLOUD_VITE_PORT);
    }
    return proxyWs(req, socket, head, SITE_ASTRO_PORT);
  });

  server.listen(GATEWAY_PORT, "127.0.0.1", () => {
    console.log(`
ORBIT Unified Site + Cloud Ready:
  Website (B2B):   http://localhost:${GATEWAY_PORT}/
  Cloud Console:   http://localhost:${GATEWAY_PORT}/app/
  Dashboard:       http://localhost:${GATEWAY_PORT}/app/dashboard
  API Health:      http://localhost:${GATEWAY_PORT}/api/health
Press Ctrl+C to stop all services cleanly.
`);
  });
}

main().catch((err) => {
  console.error("[orbit] Fatal startup error:", err);
  shutdown();
});
