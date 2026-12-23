import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

const SITE_ROOT = path.resolve(import.meta.dirname, "..");
const DIST_DIR = path.join(SITE_ROOT, "dist");

function collectHtmlFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...collectHtmlFiles(full));
    else if (entry.isFile() && entry.name.endsWith(".html")) out.push(full);
  }
  return out;
}

function routeFromHtmlPath(filePath) {
  const rel = path.relative(DIST_DIR, filePath).replace(/\\/g, "/");
  if (rel === "index.html") return "/";
  if (rel === "404.html") return "/404.html";
  if (rel.endsWith("/index.html")) return `/${rel.slice(0, -"index.html".length)}`;
  return `/${rel}`;
}

// ── Part A: Static Link, Fragment & Button Integrity ──────────────────────────
function runStaticAudit() {
  assert.ok(fs.existsSync(DIST_DIR), "site/dist missing — run npm run build first");
  const htmlFiles = collectHtmlFiles(DIST_DIR);
  assert.ok(htmlFiles.length >= 18, `Expected >=18 HTML files, got ${htmlFiles.length}`);

  const routeIds = new Map();
  const routeLinks = new Map();

  for (const file of htmlFiles) {
    const route = routeFromHtmlPath(file);
    const html = fs.readFileSync(file, "utf8");

    const ids = new Set();
    for (const m of html.matchAll(/\bid="([^"]+)"/g)) {
      ids.add(m[1]);
    }
    routeIds.set(route, ids);

    const links = [];
    for (const m of html.matchAll(/<a\b[^>]*\bhref="([^"]*)"/g)) {
      links.push(m[1]);
    }
    routeLinks.set(route, links);

    // Check every <button> has an intentional action (type="submit", id, data-*, or role="tab")
    for (const m of html.matchAll(/<button\b([^>]*)>/g)) {
      const attrs = m[1];
      const hasAction =
        /\btype="submit"/.test(attrs) ||
        /\bid="/.test(attrs) ||
        /\bdata-/.test(attrs) ||
        /\brole="tab"/.test(attrs);
      assert.ok(hasAction, `Dead button without action hook on ${route}: <button${attrs}>`);
    }
  }

  for (const [route, links] of routeLinks.entries()) {
    for (const href of links) {
      assert.notEqual(href, "", `Empty href="" on ${route}`);
      assert.notEqual(href, "#", `Bare href="#" on ${route}`);
      if (
        href.startsWith("http://") ||
        href.startsWith("https://") ||
        href.startsWith("mailto:") ||
        href.startsWith("tel:")
      ) {
        continue;
      }

      const [rawPath, fragment] = href.split("#");
      const targetRoute = rawPath === "" ? route : rawPath;
      if (
        targetRoute.endsWith(".xml") ||
        targetRoute.endsWith(".txt") ||
        targetRoute.endsWith(".json") ||
        targetRoute.endsWith(".svg") ||
        targetRoute.endsWith(".png")
      ) {
        const assetPath = path.join(DIST_DIR, targetRoute.replace(/^\//, ""));
        assert.ok(fs.existsSync(assetPath), `Missing linked asset ${targetRoute} from ${route}`);
        continue;
      }

      const normalized =
        targetRoute.endsWith("/") || targetRoute.endsWith(".html")
          ? targetRoute
          : `${targetRoute}/`;
      assert.ok(
        routeIds.has(normalized),
        `Broken internal link "${href}" on ${route} (resolved ${normalized})`,
      );
      if (fragment) {
        const targetIds = routeIds.get(normalized);
        assert.ok(
          targetIds.has(fragment),
          `Broken #fragment "${href}" on ${route} (missing id="${fragment}" on ${normalized})`,
        );
      }
    }
  }

  console.log(`Static link/fragment/button audit passed (${htmlFiles.length} routes).`);
  return Array.from(routeIds.keys()).filter((r) => r !== "/404.html");
}

// ── Part B: Live Headless Browser Audit (Zero-Dep Native Node WebSocket CDP) ──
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
  if (envPath && fs.existsSync(envPath)) {
    return envPath;
  }

  if (process.platform !== "win32") {
    for (const bin of ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"]) {
      try {
        const resolved = execFileSync("which", [bin], {
          encoding: "utf8",
          stdio: ["ignore", "pipe", "ignore"],
        }).trim();
        if (resolved && fs.existsSync(resolved)) {
          return resolved;
        }
      } catch {
        // try next binary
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
      this.pending.set(id, { resolve, reject });
    });
  }

  close() {
    this.ws?.close();
  }
}

async function waitForHttp(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(url);
      if (r.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 200));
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

async function navigateAndCheck(cdp, sessionId, url, width, height) {
  await cdp.send(
    "Emulation.setDeviceMetricsOverride",
    { width, height, deviceScaleFactor: 1, mobile: width < 500 },
    sessionId,
  );
  cdp.events.length = 0;
  await cdp.send("Page.navigate", { url }, sessionId);
  await new Promise((r) => setTimeout(r, 450));

  const errors = [];
  for (const ev of cdp.events) {
    if (ev.method === "Runtime.exceptionThrown") {
      errors.push(JSON.stringify(ev.params.exceptionDetails));
    }
    if (ev.method === "Runtime.consoleAPICalled" && ev.params.type === "error") {
      errors.push(JSON.stringify(ev.params.args));
    }
  }
  assert.equal(errors.length, 0, `Console/runtime errors on ${url} (${width}x${height}): ${errors.join("; ")}`);

  const metrics = await evalJs(
    cdp,
    sessionId,
    `(() => ({
      scrollW: document.documentElement.scrollWidth,
      clientW: document.documentElement.clientWidth,
      brokenImgs: Array.from(document.images).filter(i => !i.complete || i.naturalWidth === 0).length
    }))()`,
  );
  assert.equal(metrics.brokenImgs, 0, `Broken images on ${url}`);
  assert.ok(
    metrics.scrollW <= metrics.clientW + 1,
    `Horizontal overflow on ${url} (${width}x${height}): ${metrics.scrollW} > ${metrics.clientW}`,
  );
}

async function runBrowserAudit(routes) {
  const browserExe = findBrowserExe();
  assert.ok(browserExe, "Chrome or Edge executable is required for live browser audit");

  const previewPort = await getFreePort();
  const cdpPort = await getFreePort();
  const baseUrl = `http://127.0.0.1:${previewPort}`;
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "orbit-site-cdp-"));

  const previewProc = spawn(
    process.platform === "win32" ? "npx.cmd" : "npx",
    ["astro", "preview", "--port", String(previewPort), "--host", "127.0.0.1"],
    { cwd: SITE_ROOT, stdio: "ignore", shell: process.platform === "win32" },
  );

  const browserProc = spawn(
    browserExe,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-first-run",
      "--no-default-browser-check",
      ...(process.platform === "linux" ? ["--no-sandbox", "--disable-dev-shm-usage"] : []),
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${userDataDir}`,
      "about:blank",
    ],
    { stdio: "ignore" },
  );

  let cdp = null;
  try {
    await waitForHttp(`${baseUrl}/`);
    await waitForHttp(`http://127.0.0.1:${cdpPort}/json/version`);
    const ver = await (await fetch(`http://127.0.0.1:${cdpPort}/json/version`)).json();
    cdp = new CdpClient(ver.webSocketDebuggerUrl);
    await cdp.connect();

    const { targetId } = await cdp.send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
    await cdp.send("Page.enable", {}, sessionId);
    await cdp.send("Runtime.enable", {}, sessionId);

    // 1. Visit EVERY route at Desktop (1440x900) and Mobile (390x844)
    for (const route of routes) {
      await navigateAndCheck(cdp, sessionId, `${baseUrl}${route}`, 1440, 900);
      await navigateAndCheck(cdp, sessionId, `${baseUrl}${route}`, 390, 844);
    }

    // 2. Test Hero CTA clickability, Tabs, Copy, and FAQ <details> on / (1440x900)
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/`, 1440, 900);
    const homeResult = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const cta = document.querySelector('a.btn-primary[href]');
        const rect = cta.getBoundingClientRect();
        const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
        const ctaClickable = Boolean(hit && (hit === cta || cta.contains(hit)));

        const pyTab = document.getElementById('hero-tab-python');
        pyTab.click();
        const pySelected = pyTab.getAttribute('aria-selected') === 'true';
        const pyVisible = !document.getElementById('snippet-python').hasAttribute('hidden');
        const cliHidden = document.getElementById('snippet-cli').hasAttribute('hidden');

        pyTab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
        const tsSelected = document.getElementById('hero-tab-ts').getAttribute('aria-selected') === 'true';

        const copyBtn = document.getElementById('copy-snippet-btn');
        copyBtn.click();
        await new Promise(r => setTimeout(r, 80));
        const copyTextAfter = copyBtn.textContent;

        const faq = document.querySelectorAll('details.faq-details')[1];
        const beforeOpen = faq.open;
        faq.querySelector('summary').click();
        const afterOpen = faq.open;

        return { ctaClickable, pySelected, pyVisible, cliHidden, tsSelected, copyTextAfter, beforeOpen, afterOpen };
      })()`,
    );
    assert.equal(homeResult.ctaClickable, true, "Hero CTA must not be occluded by decorative layers");
    assert.equal(homeResult.pySelected, true);
    assert.equal(homeResult.pyVisible, true);
    assert.equal(homeResult.cliHidden, true);
    assert.equal(homeResult.tsSelected, true);
    assert.equal(homeResult.copyTextAfter, "Copied");
    assert.equal(homeResult.beforeOpen, false);
    assert.equal(homeResult.afterOpen, true);

    // 3. Test Mobile Drawer (390x844)
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/`, 390, 844);
    const mobileNav = await evalJs(
      cdp,
      sessionId,
      `(() => {
        const btn = document.getElementById('mobile-menu-toggle');
        const drawer = document.getElementById('mobile-drawer');
        btn.click();
        const opened = btn.getAttribute('aria-expanded') === 'true' && !drawer.hasAttribute('hidden');
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
        const closed = btn.getAttribute('aria-expanded') === 'false' && drawer.hasAttribute('hidden');
        return { opened, closed };
      })()`,
    );
    assert.equal(mobileNav.opened, true);
    assert.equal(mobileNav.closed, true);

    // 4. Test /pricing/ Calculator live in browser
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/pricing/`, 1440, 900);
    const pricingRes = await evalJs(
      cdp,
      sessionId,
      `(() => {
        const calls = document.getElementById('calc-calls');
        calls.value = '200000';
        calls.dispatchEvent(new Event('input', { bubbles: true }));
        const usdTotal = document.getElementById('calc-primary').textContent;

        document.getElementById('currency-inr').click();
        const inrTotal = document.getElementById('calc-primary').textContent;
        const inrPressed = document.getElementById('currency-inr').getAttribute('aria-pressed');

        calls.value = '-50';
        calls.dispatchEvent(new Event('input', { bubbles: true }));
        const clamped = document.getElementById('calc-primary').textContent;
        return { usdTotal, inrTotal, inrPressed, clamped };
      })()`,
    );
    assert.equal(pricingRes.usdTotal, "$188.88");
    assert.ok(pricingRes.inrTotal.startsWith("₹"));
    assert.equal(pricingRes.inrPressed, "true");
    assert.ok(!pricingRes.clamped.includes("NaN") && !pricingRes.clamped.includes("-"));

    // 5. Test /contact/ Form Validation, Copy Brief, Mailto, and Submit
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/contact/`, 1440, 900);
    const contactRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        document.getElementById('pilot-submit').click();
        await new Promise(r => setTimeout(r, 30));
        const errMsg = document.getElementById('pilot-status').textContent;

        document.getElementById('pilot-company').value = 'Acme Labs';
        document.getElementById('pilot-contact-name').value = 'Shaurya';
        document.getElementById('pilot-email').value = 'founder@acme.test';
        document.getElementById('pilot-tier').value = 'hybrid';
        document.getElementById('pilot-tier').dispatchEvent(new Event('change', { bubbles: true }));
        document.getElementById('pilot-agents').value = '150';
        document.getElementById('pilot-agents').dispatchEvent(new Event('input', { bubbles: true }));

        const mailtoHref = document.getElementById('pilot-mailto').getAttribute('href');
        const copyBtn = document.getElementById('pilot-copy');
        copyBtn.click();
        await new Promise(r => setTimeout(r, 80));
        const copyLabel = copyBtn.textContent;

        document.getElementById('pilot-submit').click();
        await new Promise(r => setTimeout(r, 80));
        const submitStatus = document.getElementById('pilot-status').textContent;
        return { errMsg, mailtoHref, copyLabel, submitStatus };
      })()`,
    );
    assert.match(contactRes.errMsg, /required/i);
    assert.ok(contactRes.mailtoHref.includes("Acme%20Labs"));
    assert.ok(contactRes.mailtoHref.includes("hybrid"));
    assert.equal(contactRes.copyLabel, "Copied");
    assert.ok(contactRes.submitStatus.length > 0);

    // 6. Test /docs/quickstart/ scoped tabs and Copy
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/docs/quickstart/`, 1440, 900);
    const qsRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const claudeTab = document.getElementById('qs-tab-claude');
        claudeTab.click();
        const claudeSelected = claudeTab.getAttribute('aria-selected') === 'true';
        const claudeVisible = !document.getElementById('qs-panel-claude').hasAttribute('hidden');
        const copyBtn = document.getElementById('qs-copy-btn');
        copyBtn.click();
        await new Promise(r => setTimeout(r, 80));
        return { claudeSelected, claudeVisible, copyLabel: copyBtn.textContent };
      })()`,
    );
    assert.equal(qsRes.claudeSelected, true);
    assert.equal(qsRes.claudeVisible, true);
    assert.equal(qsRes.copyLabel, "Copied");

    // 7. Test /docs/errors/ live search, category pills, AI Fix Prompt copy, and reset
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/docs/errors/`, 1440, 900);
    const errRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const input = document.getElementById('error-search');
        input.value = 'OUTCOME_UNKNOWN';
        input.dispatchEvent(new Event('input', { bubbles: true }));
        const filteredText = document.getElementById('error-match-count').textContent;

        const copyAiBtn = document.querySelector('#outcome-unknown .copy-ai-fix-btn');
        copyAiBtn.click();
        await new Promise(r => setTimeout(r, 80));
        const aiCopyLabel = copyAiBtn.textContent;

        const mcpCat = document.querySelector('.err-cat-btn[data-cat="mcp"]');
        mcpCat.click();
        const mcpPressed = mcpCat.getAttribute('aria-pressed');

        document.getElementById('error-reset-btn').click();
        const resetText = document.getElementById('error-match-count').textContent;
        return { filteredText, aiCopyLabel, mcpPressed, resetText };
      })()`,
    );
    assert.match(errRes.filteredText, /Showing \d+ of \d+ errors/);
    assert.ok(!errRes.filteredText.startsWith("Showing 0 "));
    assert.equal(errRes.aiCopyLabel, "Copied!");
    assert.equal(errRes.mcpPressed, "true");
    assert.match(errRes.resetText, /Showing 53 of 53 errors/);

    // 8. Test /blog/ post code Copy button
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/blog/outcome-unknown-crash-recovery/`, 1440, 900);
    const blogRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const btn = document.querySelector('.blog-copy-btn');
        btn.click();
        await new Promise(r => setTimeout(r, 80));
        return btn.textContent;
      })()`,
    );
    assert.equal(blogRes, "Copied");

    console.log(`Live headless browser audit passed across ${routes.length} routes (Desktop 1440x900 + Mobile 390x844).`);
  } finally {
    try {
      await cdp?.send("Browser.close");
    } catch {}
    cdp?.close();
    try {
      browserProc.kill("SIGKILL");
    } catch {}
    try {
      previewProc.kill("SIGKILL");
    } catch {}
    await new Promise((r) => setTimeout(r, 300));
    try {
      fs.rmSync(userDataDir, { recursive: true, force: true, maxRetries: 3, retryDelay: 100 });
    } catch {}
  }
}

const routes = runStaticAudit();
await runBrowserAudit(routes);
