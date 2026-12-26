import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";

const CLOUD_ROOT = path.resolve(import.meta.dirname, "..");
const DIST_DIR = path.join(CLOUD_ROOT, "dist", "client");

const SIDEBAR_KEYS = [
  "profile",
  "dashboard",
  "console",
  "runs",
  "approvals",
  "api-keys",
  "provider-keys",
  "projects",
  "mcp",
  "guardrails",
  "credits",
  "billing",
  "members",
  "general",
  "security",
  "notifications",
  "privacy",
];

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
    srv.on("error", reject);
  });
}

function findBrowserExe() {
  const envPath = process.env.CHROME_PATH?.trim();
  if (envPath && fs.existsSync(envPath)) return envPath;
  if (process.platform !== "win32") {
    for (const bin of ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"]) {
      try {
        const resolved = execFileSync("which", [bin], {
          encoding: "utf8",
          stdio: ["ignore", "pipe", "ignore"],
        }).trim();
        if (resolved && fs.existsSync(resolved)) return resolved;
      } catch {
        // next
      }
    }
  }
  const candidates = [
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  ];
  return candidates.find((p) => fs.existsSync(p)) || null;
}

class CdpClient {
  constructor(wsUrl) {
    this.wsUrl = wsUrl;
    this.nextId = 1;
    this.pending = new Map();
    this.events = [];
    this.ws = null;
  }

  async connect() {
    this.ws = new WebSocket(this.wsUrl);
    await new Promise((resolve, reject) => {
      this.ws.addEventListener("open", resolve, { once: true });
      this.ws.addEventListener("error", reject, { once: true });
    });
    this.ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else if (msg.method) {
        this.events.push(msg);
      }
    });
  }

  send(method, params = {}, sessionId = undefined) {
    const id = this.nextId++;
    const payload = sessionId ? { id, method, params, sessionId } : { id, method, params };
    this.ws.send(JSON.stringify(payload));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error(`CDP timeout (15s) on ${method}`));
        }
      }, 15_000);
      this.pending.set(id, {
        resolve: (v) => {
          clearTimeout(timer);
          resolve(v);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
    });
  }

  close() {
    this.ws?.close();
  }
}

async function waitForHttp(url, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(url);
      if (r.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

async function evalJs(cdp, sessionId, expression) {
  const res = await cdp.send(
    "Runtime.evaluate",
    { expression, awaitPromise: true, returnByValue: true, userGesture: true },
    sessionId,
  );
  if (res.exceptionDetails) {
    throw new Error(`JS Eval error: ${JSON.stringify(res.exceptionDetails)}`);
  }
  return res.result?.value;
}

async function waitUntil(cdp, sessionId, predicateExpr, timeoutMs = 12000, label = "condition") {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const ok = await evalJs(cdp, sessionId, predicateExpr);
    if (ok) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  const snippet = await evalJs(cdp, sessionId, `document.body.innerText.slice(0, 400)`);
  throw new Error(`Timed out waiting for ${label}. Body snippet:\n${snippet}`);
}

function createMockServer() {
  const state = {
    signedIn: false,
    bootstrapFailuresRemaining: 0,
    bootstrapForce503: false,
    apiKeyMintDelayMs: 0,
    apiKeyMintCalls: [],
    providerKeySaveCalls: [],
    profile: {
      onboarding_completed: true,
      account_type: "organization",
      full_name: "Shaurya Rai",
      display_name: "Shaurya Rai",
      workspace_name: "ORBIT Core",
      workspace_slug: "orbit-core",
      organization_name: "ORBIT Systems",
      role_title: "founder",
      team_size: "2-10",
      compliance_preset: "dpdp",
      billing: {
        country_code: "IN",
        state_code: "21",
        legal_entity_name: "ORBIT Systems Pvt Ltd",
        gstin: "21ABCDE1234F1Z5",
        billing_email: "shaurya@orbit.example",
        phone: "+919999999999",
        billing_address: "Bhubaneswar, Odisha",
      },
      notification_preferences: {
        low_balance_alerts: true,
        billing_receipts: true,
        security_key_alerts: true,
        weekly_usage_digest: false,
      },
      consent: {
        accepted: true,
        version: "v2026-12-v1",
        accepted_at: "2026-12-20T10:00:00Z",
      },
    },
    apiKeys: [
      {
        key_id: "ak_demo_1",
        name: "Default SDK Key",
        key_prefix: "orb_live_1234",
        created_at: "2026-12-20T10:00:00Z",
        last_used_at: null,
        revoked_at: null,
      },
    ],
    providerKeys: [
      {
        key_id: "pvk_1",
        name: "OpenAI Primary",
        provider: "openai",
        key_hint: "sk-...9999",
        priority_rank: 1,
        enabled: true,
        role_tags: ["planner"],
        last_health_status: "live",
        last_health_checked_at: "2026-12-26T09:00:00Z",
      },
    ],
    projects: [
      {
        project_id: "proj_default",
        name: "Default Project",
        daily_cap_nano_usd: 10_000_000_000,
        spent_today_nano_usd: 250_000_000,
        protection_enabled: true,
        pii_preset: "dpdp",
      },
    ],
    invoices: [
      {
        invoice_id: "inv_1",
        invoice_number: "ORB-2026-0001",
        tenant_id: "u_cef64d2fe2f4",
        document_kind: "tax_invoice",
        issued_at: "2026-12-20T10:00:00Z",
        fy_code: "2026-27",
        external_payment_id: "pay_mock_123",
        place_of_supply: "Odisha (21)",
        line_description: "ORBIT Cloud Prepaid Execution Credits",
        sac_code: "998314",
        currency: "INR",
        taxable_minor_units: 169492,
        cgst_minor_units: 15254,
        sgst_minor_units: 15254,
        igst_minor_units: 0,
        total_minor_units: 200000,
        reverse_charge: false,
        credited_nano_usd: 25_000_000_000,
        supplier_snapshot_json: {
          legal_name: "ORBIT Systems",
          address: "Bhubaneswar, Odisha 751001, India",
          state_name: "Odisha",
          state_code: "21",
        },
        buyer_snapshot_json: {
          legal_name: "ORBIT Systems Pvt Ltd",
          billing_address: "Bhubaneswar, Odisha",
          gstin: "21ABCDE1234F1Z5",
        },
      },
    ],
  };

  const mimeMap = {
    ".html": "text/html; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
    ".json": "application/json; charset=utf-8",
    ".woff2": "font/woff2",
  };

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url || "/", "http://127.0.0.1");
    const pathname = url.pathname;

    const sendJson = (status, body, extraHeaders = {}) => {
      res.writeHead(status, {
        "content-type": "application/json; charset=utf-8",
        "cache-control": "no-store",
        ...extraHeaders,
      });
      res.end(JSON.stringify(body));
    };

    const readBody = async () => {
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const text = Buffer.concat(chunks).toString("utf8");
      try {
        return text ? JSON.parse(text) : {};
      } catch {
        return {};
      }
    };

    // Health endpoints
    if (pathname === "/v1/health" || pathname === "/api/public/status") {
      return sendJson(200, { ok: true, status: "healthy" });
    }

    // Neon Auth mock
    if (pathname === "/api/neon-auth/get-session") {
      if (!state.signedIn) {
        return sendJson(200, null);
      }
      return sendJson(
        200,
        {
          session: { id: "sess_1", userId: "user_1" },
          user: { id: "user_1", email: "shaurya@orbit.example", name: "Shaurya Rai" },
        },
        { "set-auth-jwt": "eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJ1c2VyXzEiLCJlbWFpbCI6InNoYXVyeWFAb3JiaXQuZXhhbXBsZSJ9.mock_sig" },
      );
    }

    if (pathname === "/api/neon-auth/token") {
      if (!state.signedIn) return sendJson(401, { error: "UNAUTHORIZED" });
      return sendJson(200, { token: "eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJ1c2VyXzEiLCJlbWFpbCI6InNoYXVyeWFAb3JiaXQuZXhhbXBsZSJ9.mock_sig" });
    }

    if (pathname === "/api/neon-auth/sign-out") {
      state.signedIn = false;
      return sendJson(200, { success: true });
    }

    // Cloud API mocks
    if (pathname === "/api/cloud/bootstrap" && req.method === "POST") {
      if (state.bootstrapForce503) {
        return sendJson(503, { error: "LOCAL_BFF_STARTING", message: "Simulated outage" });
      }
      if (state.bootstrapFailuresRemaining > 0) {
        state.bootstrapFailuresRemaining -= 1;
        return sendJson(503, { error: "LOCAL_BFF_STARTING", message: "Simulated transient 503" });
      }
      return sendJson(200, {
        tenant_id: "u_cef64d2fe2f4",
        email: "shaurya@orbit.example",
        onboarding_completed: state.profile.onboarding_completed,
        profile: state.profile,
        credits: {
          balance_nano_usd: 100_000_000_000,
          hard_stop_active: false,
          in_flight_reserved_nano_usd: 0,
        },
        guardrails: { preset: "dpdp", mode: "enforce" },
        capabilities: [],
      });
    }

    if (pathname === "/api/cloud/profile" && req.method === "PUT") {
      const body = await readBody();
      state.profile = { ...state.profile, ...body };
      return sendJson(200, { profile: state.profile, onboarding_completed: true });
    }

    if (pathname === "/api/cloud/workspaces") {
      return sendJson(200, {
        workspaces: [
          {
            tenant_id: "u_cef64d2fe2f4",
            name: state.profile.workspace_name,
            role: "owner",
            account_type: state.profile.account_type,
          },
        ],
      });
    }

    if (pathname === "/api/cloud/api-keys" && req.method === "GET") {
      return sendJson(200, { keys: state.apiKeys });
    }

    if (pathname === "/api/cloud/api-keys" && req.method === "POST") {
      const body = await readBody();
      state.apiKeyMintCalls.push({
        body,
        idempotencyKey: req.headers["idempotency-key"] || null,
      });
      if (state.apiKeyMintDelayMs > 0) {
        await new Promise((r) => setTimeout(r, state.apiKeyMintDelayMs));
      }
      const created = {
        key_id: `ak_${state.apiKeys.length + 1}`,
        name: body.name || "Minted Key",
        key_prefix: "orb_live_9999",
        created_at: new Date().toISOString(),
        last_used_at: null,
        revoked_at: null,
      };
      state.apiKeys.unshift(created);
      return sendJson(200, { key: created, plaintext_key: "orb_live_9999_mock_secret" });
    }

    if (pathname === "/api/cloud/console/summary") {
      return sendJson(200, {
        tenant_id: "u_cef64d2fe2f4",
        wallet: {
          balance_nano_usd: 100_000_000_000,
          balance_coins: 100_000,
          hard_stop_active: false,
          auto_failover_active: state.providerKeys.length >= 2,
        },
        provider_keys: state.providerKeys,
        projects: state.projects,
        api_keys: state.apiKeys,
      });
    }

    if (pathname === "/api/cloud/console/dashboard") {
      return sendJson(200, {
        range: "7d",
        totals: {
          total_calls: 12,
          orbit_coins_spent: 24,
          approx_provider_bill_nano_usd: 420_000_000,
          prevented_crashes: 2,
        },
        series: [],
        recent_calls: [],
        crashes: [],
        provider_keys: state.providerKeys,
        projects: state.projects,
        api_keys: state.apiKeys,
      });
    }

    if (pathname === "/api/cloud/console/connect-kit") {
      return sendJson(200, {
        base_url: "http://127.0.0.1:8080/v1",
        mcp_url: `${url.origin}/api/mcp`,
        sample_key_prefix: "orb_live_1234",
      });
    }

    if (pathname === "/api/cloud/approvals/pending") {
      return sendJson(200, {
        outcome_unknown_effects: [],
        pending_plans: [],
        quarantined_tools: [],
      });
    }

    if (pathname === "/api/cloud/workflows") {
      return sendJson(200, { workflows: [] });
    }

    if (pathname === "/api/cloud/invoices") {
      return sendJson(200, { invoices: state.invoices });
    }

    if (pathname === "/api/cloud/activation") {
      return sendJson(200, { steps: [], completed: 4, total: 4 });
    }

    if (pathname === "/api/cloud/team") {
      return sendJson(200, {
        members: [
          {
            member_id: "mem_1",
            email: "shaurya@orbit.example",
            role: "owner",
            joined_at: "2026-12-20T10:00:00Z",
          },
        ],
        invites: [],
      });
    }

    if (pathname === "/api/cloud/events/stream") {
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-cache",
        connection: "close",
      });
      res.write(": connected\n\n");
      const t = setTimeout(() => {
        if (!res.writableEnded) res.end();
      }, 400);
      req.on("close", () => {
        clearTimeout(t);
        if (!res.writableEnded) res.end();
      });
      return;
    }

    if (pathname.startsWith("/api/")) {
      return sendJson(200, { ok: true });
    }

    // Serve built cloud SPA at /app/*
    if (pathname === "/app" || pathname.startsWith("/app/")) {
      const sub = pathname === "/app" ? "/" : pathname.slice("/app".length);
      let filePath = path.join(DIST_DIR, sub === "/" ? "index.html" : sub);
      if (!fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
        filePath = path.join(DIST_DIR, "index.html");
      }
      const ext = path.extname(filePath).toLowerCase();
      res.writeHead(200, { "content-type": mimeMap[ext] || "application/octet-stream" });
      fs.createReadStream(filePath).pipe(res);
      return;
    }

    res.writeHead(404);
    res.end("Not found");
  });

  return { server, state };
}

async function run() {
  assert.ok(fs.existsSync(DIST_DIR), "cloud/dist/client missing — run npm --prefix cloud run build first");
  const browserExe = findBrowserExe();
  if (!browserExe) {
    console.warn("No Chrome/Edge executable found — skipping headless browser E2E.");
    return;
  }

  const { server, state } = createMockServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const baseUrl = `http://127.0.0.1:${port}`;

  const cdpPort = await getFreePort();
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "orbit-cloud-e2e-"));
  const browser = spawn(
    browserExe,
    [
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${userDataDir}`,
      "--headless=new",
      "--disable-gpu",
      "--no-sandbox",
      "--no-first-run",
      "--no-default-browser-check",
      "about:blank",
    ],
    { stdio: "ignore" },
  );

  let cdp = null;
  const consoleErrors = [];
  const pageErrors = [];

  try {
    await waitForHttp(`http://127.0.0.1:${cdpPort}/json/version`);
    const targets = await (await fetch(`http://127.0.0.1:${cdpPort}/json/list`)).json();
    const pageTarget = targets.find((t) => t.type === "page") || targets[0];
    assert.ok(pageTarget?.webSocketDebuggerUrl, "No CDP page target found");

    cdp = new CdpClient(pageTarget.webSocketDebuggerUrl);
    await cdp.connect();
    const { sessionId } = await cdp.send("Target.attachToTarget", {
      targetId: pageTarget.id,
      flatten: true,
    });
    await cdp.send("Page.enable", {}, sessionId);
    await cdp.send("Runtime.enable", {}, sessionId);

    cdp.ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.method === "Runtime.exceptionThrown") {
        pageErrors.push(JSON.stringify(msg.params?.exceptionDetails?.text || msg.params));
      } else if (msg.method === "Runtime.consoleAPICalled" && msg.params?.type === "error") {
        const text = (msg.params.args || []).map((a) => a.value ?? a.description ?? "").join(" ");
        if (!text.includes("Failed to load resource")) {
          consoleErrors.push(text);
        }
      }
    });

    // ── Scenario A: Cold Boot & Unauthenticated Landing ──
    await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId);
    await cdp.send("Page.navigate", { url: `${baseUrl}/app/` }, sessionId);
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("ORBIT")`, 10000, "landing page");
    const overflowA = await evalJs(cdp, sessionId, `document.documentElement.scrollWidth > window.innerWidth`);
    assert.equal(overflowA, false, "Scenario A: Desktop horizontal overflow on /app/");
    console.log("PASS Scenario A: Cold Boot & Unauthenticated Landing");

    // ── Scenario B: Transient 503 Chaos & Auto-Recovery ──
    state.signedIn = true;
    state.bootstrapFailuresRemaining = 2;
    await cdp.send("Page.navigate", { url: `${baseUrl}/app/profile` }, sessionId);
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("PROFILE") && !document.body.innerText.includes("Workspace Connection Issue")`, 15000, "503 auto-recovery into Profile");
    assert.equal(state.bootstrapFailuresRemaining, 0, "Expected 2 transient 503s to be retried automatically");
    console.log("PASS Scenario B: Transient 503 Chaos & Auto-Recovery");

    // ── Scenario C: 17-Section Left-Sidebar Audit (Desktop 1440x900 & Mobile 390x844) ──
    for (const key of SIDEBAR_KEYS) {
      await evalJs(
        cdp,
        sessionId,
        `(() => {
          const btn = document.querySelector('button[data-nav-key="${key}"]') || Array.from(document.querySelectorAll('.acct-rail-list button')).find(b => b.dataset.navKey === "${key}");
          if (btn) btn.click();
        })()`,
      );
      // Fallback: click by sidebar text / navigate cleanly
      await cdp.send("Page.navigate", { url: `${baseUrl}/app/${key}` }, sessionId);
      await waitUntil(
        cdp,
        sessionId,
        `document.querySelector('.acct-main') && document.querySelector('.acct-main').innerText.trim().length > 20`,
        10000,
        `desktop section ${key}`,
      );
      const hasOverflow = await evalJs(cdp, sessionId, `document.documentElement.scrollWidth > window.innerWidth`);
      assert.equal(hasOverflow, false, `Desktop 1440x900 horizontal overflow on /app/${key}`);
    }

    // Tablet 768x1024 & Mobile 390x844 checks across key sections
    for (const vp of [
      { name: "Tablet 768x1024", width: 768, height: 1024, mobile: false },
      { name: "Mobile 390x844", width: 390, height: 844, mobile: true },
    ]) {
      await cdp.send("Emulation.setDeviceMetricsOverride", { width: vp.width, height: vp.height, deviceScaleFactor: vp.mobile ? 2 : 1, mobile: vp.mobile }, sessionId);
      for (const key of ["profile", "dashboard", "console", "billing"]) {
        await cdp.send("Page.navigate", { url: `${baseUrl}/app/${key}` }, sessionId);
        await waitUntil(
          cdp,
          sessionId,
          `document.querySelector('.acct-main') && document.querySelector('.acct-main').innerText.trim().length > 20`,
          10000,
          `${vp.name} section ${key}`,
        );
        const hasOverflow = await evalJs(cdp, sessionId, `document.documentElement.scrollWidth > window.innerWidth`);
        assert.equal(hasOverflow, false, `${vp.name} horizontal overflow on /app/${key}`);
      }
    }
    await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId);
    console.log("PASS Scenario C: 17-Section Sidebar Audit (Desktop 1440x900, Tablet 768x1024 & Mobile 390x844)");

    // ── Scenario D: Duplicate-Click & Idempotency-Key Lock ──
    state.apiKeyMintDelayMs = 200;
    state.apiKeyMintCalls = [];
    await cdp.send("Page.navigate", { url: `${baseUrl}/app/api-keys` }, sessionId);
    await waitUntil(
      cdp,
      sessionId,
      `Array.from(document.querySelectorAll('button')).some(b => b.textContent?.includes('+ Generate API Key') && !b.disabled)`,
      10000,
      "api-keys page enabled button",
    );
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const btn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('+ Generate API Key'));
        if (btn) { btn.click(); btn.click(); btn.click(); }
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("orb_live_9999_mock_secret")`, 10000, "minted key reveal");
    assert.equal(state.apiKeyMintCalls.length, 1, `Expected 1 API key mint call on rapid triple-click, got ${state.apiKeyMintCalls.length}`);
    assert.ok(state.apiKeyMintCalls[0].idempotencyKey, "Expected Idempotency-Key header on + Generate API Key");
    console.log("PASS Scenario D: Duplicate-Click & Idempotency-Key Lock");

    // ── Scenario E: Dirty-Form Navigation Guard & Invoice Modal Accessibility ──
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const navBtn = Array.from(document.querySelectorAll('.acct-rail-list button')).find(b => b.textContent?.trim() === 'Profile');
        navBtn?.click();
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("EDIT DETAILS")`, 10000, "profile EDIT DETAILS");
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const editBtn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('EDIT DETAILS'));
        editBtn?.click();
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.getElementById('prof-fullname') !== null`, 5000, "edit details inputs");
    await evalJs(cdp, sessionId, `document.getElementById('prof-fullname').focus()`);
    await cdp.send("Input.insertText", { text: " Modified" }, sessionId);
    await new Promise((r) => setTimeout(r, 150));
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const navBtn = Array.from(document.querySelectorAll('.acct-rail-list button')).find(b => b.textContent?.includes('Dashboard'));
        navBtn?.click();
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("Unsaved Profile Changes")`, 5000, "unsaved changes modal");
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const discardBtn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('Discard Changes'));
        discardBtn?.click();
      })()`,
    );
    await waitUntil(
      cdp,
      sessionId,
      `window.location.pathname.includes('/dashboard') && document.querySelector('.acct-breadcrumb')?.textContent === 'DASHBOARD'`,
      10000,
      "discard navigated to dashboard",
    );

    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const navBtn = Array.from(document.querySelectorAll('.acct-rail-list button')).find(b => /plan & billing/i.test(b.textContent || ''));
        if (!navBtn) throw new Error('Plan & billing button not found');
        navBtn.click();
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("ORB-2026-0001")`, 10000, "plan invoice row");
    await evalJs(
      cdp,
      sessionId,
      `(() => {
        const viewBtn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('View / Print'));
        viewBtn?.click();
      })()`,
    );
    await waitUntil(cdp, sessionId, `document.querySelector('[role="dialog"]') !== null`, 5000, "invoice dialog open");
    const closeColors = await evalJs(
      cdp,
      sessionId,
      `(() => {
        const btn = Array.from(document.querySelectorAll('[role="dialog"] button')).find(b => b.textContent?.trim() === 'Close');
        if (!btn) return null;
        const cs = getComputedStyle(btn);
        return { bg: cs.backgroundColor, color: cs.color };
      })()`,
    );
    assert.ok(closeColors && closeColors.bg.includes("255, 255, 255"), `Expected light Close button bg, got ${JSON.stringify(closeColors)}`);
    console.log("PASS Scenario E: Dirty-Form Navigation Guard & Invoice Modal Accessibility");

    // ── Scenario F: Cold-Start Fallback Recovery ──
    state.bootstrapForce503 = true;
    await cdp.send("Page.navigate", { url: `${baseUrl}/app/profile` }, sessionId);
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("Workspace Connection Issue")`, 25000, "cold-start fallback card");
    const fallbackChecks = await evalJs(
      cdp,
      sessionId,
      `({
        signOutCount: Array.from(document.querySelectorAll('button')).filter(b => b.textContent?.trim() === 'Sign Out').length,
        hasRetryNow: Array.from(document.querySelectorAll('button')).some(b => b.textContent?.trim() === 'Retry Now'),
        hasHealthPills: document.body.innerText.includes('Cloud BFF (8787)') && document.body.innerText.includes('ORBIT Kernel (8080)'),
      })`,
    );
    assert.equal(fallbackChecks.signOutCount, 1, `Expected strictly 1 Sign Out button, got ${fallbackChecks.signOutCount}`);
    assert.equal(fallbackChecks.hasRetryNow, true, "Expected Retry Now button");
    assert.equal(fallbackChecks.hasHealthPills, true, "Expected service health pills");

    state.bootstrapForce503 = false;
    await evalJs(
      cdp,
      sessionId,
      `Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim() === 'Retry Now')?.click()`,
    );
    await waitUntil(cdp, sessionId, `document.body.innerText.includes("PROFILE")`, 10000, "recovery from cold-start card");
    console.log("PASS Scenario F: Cold-Start Fallback Recovery");

    assert.equal(consoleErrors.length, 0, `Unexpected console errors: ${consoleErrors.join(" | ")}`);
    assert.equal(pageErrors.length, 0, `Unexpected uncaught page errors: ${pageErrors.join(" | ")}`);
    console.log("ALL E2E SCENARIOS (A-F) PASSED WITH 0 CONSOLE/PAGE ERRORS.");
  } finally {
    try { cdp?.close(); } catch {}
    try { browser.kill("SIGKILL"); } catch {}
    try { server.close(); } catch {}
    await new Promise((r) => setTimeout(r, 250));
    try {
      fs.rmSync(userDataDir, { recursive: true, force: true });
    } catch {
      // Windows Chrome file lock cleanup best-effort
    }
  }
}

run().catch((err) => {
  console.error("E2E FAILED:", err);
  process.exit(1);
});
