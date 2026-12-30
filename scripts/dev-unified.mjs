import { spawn, execSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const isPreview = process.argv.includes("--preview");
const noOpen = process.argv.includes("--no-open") || process.env.CI === "true";
const isWin = process.platform === "win32";
const npmCmd = isWin ? "npm.cmd" : "npm";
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

function ensureNodeModules(dirName) {
  const pkgDir = path.join(root, dirName);
  const nmDir = path.join(pkgDir, "node_modules");
  if (fs.existsSync(nmDir)) return;
  console.log(`[orbit] Installing dependencies in ${dirName}/ (first-time setup)...`);
  const cmd = isWin ? `cmd.exe /d /c "${npmCmd} install --no-audit --no-fund"` : `${npmCmd} install --no-audit --no-fund`;
  execSync(cmd, { cwd: pkgDir, stdio: "inherit" });
}

function hasCommand(cmd) {
  try {
    execSync(isWin ? `where ${cmd}` : `command -v ${cmd}`, { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

function openBrowser(targetUrl) {
  if (noOpen) return;
  try {
    if (isWin) {
      spawn("cmd.exe", ["/d", "/c", "start", "", targetUrl], { detached: true, stdio: "ignore" }).unref();
    } else if (process.platform === "darwin") {
      spawn("open", [targetUrl], { detached: true, stdio: "ignore" }).unref();
    } else {
      spawn("xdg-open", [targetUrl], { detached: true, stdio: "ignore" }).unref();
    }
  } catch {
    // Non-fatal: user can open the printed URL manually
  }
}

const MAX_PREFIX_BUF_BYTES = 64 * 1024;

function prefixStream(stream, label, colorCode) {
  let buf = "";
  stream.on("data", (chunk) => {
    buf += chunk.toString();
    if (buf.length > MAX_PREFIX_BUF_BYTES) {
      buf = buf.slice(buf.length - MAX_PREFIX_BUF_BYTES);
    }
    const lines = buf.split(/\r?\n/);
    buf = lines.pop() ?? "";
    for (const l of lines) {
      if (!l.trim()) continue;
      // Suppress raw internal Vite/Astro localhost URLs so users always open http://localhost:3000/
      if (
        (label === "cloud" || label === "site") &&
        (l.includes(`:${CLOUD_VITE_PORT}`) || l.includes(`:${SITE_ASTRO_PORT}`)) &&
        /Local:|Network:|http:\/\/(127\.0\.0\.1|localhost):/i.test(l)
      ) {
        continue;
      }
      console.log(`\x1b[${colorCode}m[${label}]\x1b[0m ${l}`);
    }
  });
}

function spawnManaged(label, cmd, args, cwd, extraEnv, colorCode, autoRestart = false, attempt = 0) {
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
  const startedAt = Date.now();
  prefixStream(proc.stdout, label, colorCode);
  prefixStream(proc.stderr, label, colorCode);
  proc.on("exit", (code) => {
    const idx = children.indexOf(proc);
    if (idx !== -1) {
      children.splice(idx, 1);
    }
    if (!shuttingDown && code !== 0 && code !== null) {
      console.error(`[${label}] exited with code ${code}`);
    }
    if (!shuttingDown && autoRestart) {
      const uptimeMs = Date.now() - startedAt;
      const nextAttempt = uptimeMs >= 30_000 ? 0 : attempt + 1;
      const delayMs = Math.min(1500 * 2 ** Math.min(nextAttempt, 5), 30_000);
      console.log(`[${label}] restarting in ${delayMs}ms (attempt ${nextAttempt})...`);
      const timer = setTimeout(() => {
        if (!shuttingDown) {
          spawnManaged(label, cmd, args, cwd, extraEnv, colorCode, true, nextAttempt);
        }
      }, delayMs);
      timer.unref?.();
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

const PROXY_AGENT = new http.Agent({ keepAlive: true, maxSockets: 64 });

function proxyHttp(req, res, targetPort, overridePath) {
  const fwdHeaders = { ...req.headers, host: `127.0.0.1:${targetPort}` };
  const proxyReq = http.request(
    {
      hostname: "127.0.0.1",
      port: targetPort,
      path: overridePath ?? req.url,
      method: req.method,
      headers: fwdHeaders,
      agent: PROXY_AGENT,
      timeout: 30_000,
    },
    (proxyRes) => {
      res.writeHead(proxyRes.statusCode || 502, proxyRes.headers);
      proxyRes.pipe(res);
    },
  );
  proxyReq.on("timeout", () => {
    proxyReq.destroy(new Error("Upstream proxy request timed out after 30s"));
  });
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
  const localDefaults = {
    ORBIT_API_BASE_URL: `http://127.0.0.1:${ORBITD_PORT}`,
    ORBIT_AUTH_MODE: "local",
    SITE_URL: `http://localhost:${GATEWAY_PORT}`,
    PUBLIC_CLOUD_PORTAL_URL: "/app/",
  };
  const devEnv = {
    ...localDefaults,
    ...loadEnvFile(path.join(root, ".env.local")),
    ...loadEnvFile(path.join(root, "cloud", ".dev.vars")),
  };

  if (!isPreview) {
    ensureNodeModules("site");
    ensureNodeModules("cloud");
  }

  let orbitdStartedOrHealthy = false;
  if (!(await isHealthy(`http://127.0.0.1:${ORBITD_PORT}/v1/health`))) {
    const envBin = process.env.ORBITD_BIN ? path.resolve(process.env.ORBITD_BIN) : null;
    const relBin = path.join(root, "target", "release", isWin ? "orbitd.exe" : "orbitd");
    const dbgBin = path.join(root, "target", "debug", isWin ? "orbitd.exe" : "orbitd");
    const hasRel = fs.existsSync(relBin);
    const hasDbg = fs.existsSync(dbgBin);
    let bin = null;
    if (envBin && fs.existsSync(envBin)) {
      bin = envBin;
    } else if (hasRel && hasDbg) {
      bin = fs.statSync(relBin).mtimeMs >= fs.statSync(dbgBin).mtimeMs ? relBin : dbgBin;
    } else if (hasRel) {
      bin = relBin;
    } else if (hasDbg) {
      bin = dbgBin;
    }
    if (envBin && !fs.existsSync(envBin)) {
      console.warn(`[orbitd] WARNING: ORBITD_BIN=${envBin} does not exist; falling back.`);
    }
    if (!bin && hasCommand("cargo")) {
      console.log("[orbitd] No binary found yet — building `cargo build --bin orbitd`...");
      execSync("cargo build --bin orbitd", { cwd: root, stdio: "inherit" });
      bin = fs.existsSync(dbgBin) ? dbgBin : null;
    }
    if (!bin) {
      console.warn(
        "[orbitd] WARNING: Rust/cargo not found and no orbitd binary exists. Starting site/, cloud/, and BFF without orbitd (install Rust to enable live kernel API calls).",
      );
    } else {
      const binStat = fs.statSync(bin);
      console.log(`[orbitd] Using ${bin} (mtime: ${binStat.mtime.toISOString()})`);
      const dataDir = path.join(root, "target", "local_self_test");
      fs.mkdirSync(dataDir, { recursive: true });
      const vaultKeyFile = path.join(dataDir, ".vault_master_key");
      let vaultMasterKey;
      if (fs.existsSync(vaultKeyFile)) {
        vaultMasterKey = fs.readFileSync(vaultKeyFile, "utf8").trim();
      } else {
        vaultMasterKey =
          devEnv.ORBIT_VAULT_MASTER_KEY ||
          (await import("node:crypto")).randomBytes(32).toString("hex");
        fs.writeFileSync(vaultKeyFile, vaultMasterKey, { mode: 0o600 });
      }
      spawnManaged(
        "orbitd",
        bin,
        ["--auth-mode", "api_key"],
        root,
        {
          ORBIT_BIND_ADDR: `127.0.0.1:${ORBITD_PORT}`,
          ORBIT_DATA_DIR: dataDir,
          ORBIT_REQUIRE_TENANT_BYOK: "1",
          ORBIT_CLOUD_CREDITS_ENABLED: "1",
          ORBIT_ENFORCE_CREDITS: "1",
          ORBIT_MAX_CONCURRENCY:
            process.env.ORBIT_MAX_CONCURRENCY || devEnv.ORBIT_MAX_CONCURRENCY || "16",
          ORBIT_VAULT_MASTER_KEY: vaultMasterKey,
          ORBIT_API_KEY: devEnv.ORBIT_ADMIN_API_KEY || "orb_dev_local_admin",
          ORBIT_BOOTSTRAP_ADMIN_KEY: devEnv.ORBIT_ADMIN_API_KEY || "orb_dev_local_admin",
        },
        "33",
        true,
      );
      await waitForUrl(`http://127.0.0.1:${ORBITD_PORT}/v1/health`, "orbitd");
      orbitdStartedOrHealthy = true;
    }
  } else {
    orbitdStartedOrHealthy = true;
    console.log("[orbitd] Reusing healthy instance on 127.0.0.1:8080");
  }

  if (!(await isHealthy(`http://127.0.0.1:${WORKER_PORT}/api/public/status`))) {
    spawnManaged(
      "bff",
      "npx",
      ["wrangler", "dev", "--port", String(WORKER_PORT), "--ip", "127.0.0.1"],
      path.join(root, "cloud"),
      {
        ORBIT_API_BASE_URL: devEnv.ORBIT_API_BASE_URL,
        ORBIT_AUTH_MODE: devEnv.ORBIT_AUTH_MODE,
        SITE_URL: devEnv.SITE_URL,
      },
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
        npmCmd,
        ["run", "dev", "--", "--port", String(CLOUD_VITE_PORT), "--strictPort", "--host", "127.0.0.1"],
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
        npmCmd,
        ["run", "dev", "--", "--port", String(SITE_ASTRO_PORT), "--strictPort", "--host", "127.0.0.1"],
        path.join(root, "site"),
        { PUBLIC_CLOUD_PORTAL_URL: devEnv.PUBLIC_CLOUD_PORTAL_URL },
        "32",
      );
    } else {
      console.log("[site] Reusing healthy instance on 127.0.0.1:4321");
    }
    await Promise.all([
      waitForUrl(`http://127.0.0.1:${CLOUD_VITE_PORT}/app/`, "Cloud Vite"),
      waitForUrl(`http://127.0.0.1:${SITE_ASTRO_PORT}/`, "Site Astro"),
    ]);
    // Background warm-up so the first B2B -> Cloud click is pre-transformed in Vite
    void fetch(`http://127.0.0.1:${CLOUD_VITE_PORT}/app/`).catch(() => {});
    void fetch(`http://127.0.0.1:${CLOUD_VITE_PORT}/app/docs`).catch(() => {});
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
      res.writeHead(302, { location: `/app/${reqUrl.search}` });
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
    if (p === "/profile") {
      res.writeHead(302, { location: `/app/profile${reqUrl.search}` });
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
    // Unify human docs routes onto Cloud Docs (/app/docs) while preserving /docs/*.json
    if (!p.endsWith(".json")) {
      if (p === "/docs" || p === "/docs/") {
        res.writeHead(302, { location: `/app/docs${reqUrl.search}` });
        res.end();
        return;
      }
      if (p === "/docs/quickstart" || p === "/docs/quickstart/") {
        res.writeHead(302, { location: `/app/docs${reqUrl.search}#quickstart` });
        res.end();
        return;
      }
      if (p === "/docs/capabilities" || p === "/docs/capabilities/") {
        res.writeHead(302, { location: `/app/docs${reqUrl.search}#capabilities` });
        res.end();
        return;
      }
      if (p === "/docs/errors" || p === "/docs/errors/") {
        res.writeHead(302, { location: `/app/docs${reqUrl.search}#errors` });
        res.end();
        return;
      }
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
    void (async () => {
      await Promise.all([
        waitForUrl(`http://localhost:${GATEWAY_PORT}/`, "Unified B2B Site"),
        waitForUrl(`http://localhost:${GATEWAY_PORT}/app/`, "Unified Cloud App"),
        waitForUrl(`http://localhost:${GATEWAY_PORT}/api/health`, "Unified API Gateway"),
      ]);
      console.log(`
ORBIT Unified Site + Cloud Ready:
  Website (B2B):   http://localhost:${GATEWAY_PORT}/
  Cloud Home:      http://localhost:${GATEWAY_PORT}/app/
  Cloud Login:     http://localhost:${GATEWAY_PORT}/app/login
  Dashboard:       http://localhost:${GATEWAY_PORT}/app/dashboard
  API Health:      http://localhost:${GATEWAY_PORT}/api/health${orbitdStartedOrHealthy ? "" : "\n  Kernel (orbitd): not started (install Rust/cargo for live kernel calls)"}
Press Ctrl+C to stop all services cleanly.
`);
      openBrowser(`http://localhost:${GATEWAY_PORT}/`);
    })().catch((err) => {
      console.error("[orbit] Readiness check failed:", err);
    });
  });
}

main().catch((err) => {
  console.error("[orbit] Fatal startup error:", err);
  shutdown();
});
