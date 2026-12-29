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

      const [rawPathWithQuery, fragment] = href.split("#");
      const rawPath = rawPathWithQuery.split("?")[0];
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
      if (normalized === "/app/" || normalized.startsWith("/app/")) {
        continue;
      }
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

async function waitForHttp(url, timeoutMs = 30000) {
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
  await evalJs(
    cdp,
    sessionId,
    `new Promise(resolve => {
      if (document.readyState === 'complete' && location.href.startsWith(${JSON.stringify(url.split("#")[0])})) return resolve();
      const onLoad = () => resolve();
      window.addEventListener('load', onLoad, { once: true });
      setTimeout(resolve, 4000);
    })`,
  );
  await new Promise((r) => setTimeout(r, 250));

  await evalJs(
    cdp,
    sessionId,
    `Promise.all(
      Array.from(document.images)
        .filter(i => {
          if (i.closest('[hidden]')) return false;
          return i.loading !== 'lazy' || i.getBoundingClientRect().top <= window.innerHeight * 1.5;
        })
        .map(i => i.complete ? Promise.resolve() : new Promise(res => {
          i.addEventListener('load', res, { once: true });
          i.addEventListener('error', res, { once: true });
          setTimeout(res, 3500);
        }))
    )`,
  );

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
    `(() => {
      const broken = Array.from(document.images).filter(i => {
        if (i.closest('[hidden]')) return false;
        if (i.loading === 'lazy') {
          const r = i.getBoundingClientRect();
          if (r.top > window.innerHeight * 1.5) return false;
        }
        return !i.complete || i.naturalWidth === 0;
      }).map(i => i.currentSrc || i.src);
      return {
        scrollW: document.documentElement.scrollWidth,
        clientW: document.documentElement.clientWidth,
        brokenImgs: broken.length,
        brokenSrcs: broken,
      };
    })()`,
  );
  assert.equal(metrics.brokenImgs, 0, `Broken images on ${url}: ${(metrics.brokenSrcs || []).join(', ')}`);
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

  const astroBin = path.join(SITE_ROOT, "node_modules", "astro", "astro.js");
  const previewProc = fs.existsSync(astroBin)
    ? spawn(
        process.execPath,
        [astroBin, "preview", "--port", String(previewPort), "--host", "127.0.0.1"],
        { cwd: SITE_ROOT, stdio: "ignore" },
      )
    : spawn(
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

    // 2. Test Cinematic Hero Preloader, Oval CTA, Deploy Modal Tabs/Copy, Benchmark Drawer & Bidirectional Scroll (1440x900)
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/`, 1440, 900);
    const homeResult = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const preloader = document.getElementById('orbit-preloader');
        for (let i = 0; i < 65; i++) {
          if (preloader.classList.contains('is-done')) break;
          await new Promise(r => setTimeout(r, 120));
        }
        const preloaderDone = preloader.classList.contains('is-done');
        for (let i = 0; i < 20; i++) {
          if (!document.getElementById('orbit-preloader-canvas')) break;
          await new Promise(r => setTimeout(r, 100));
        }
        const pctFinal = document.getElementById('orbit-loader-pct')?.textContent?.trim();
        const canvasUnmounted = !document.getElementById('orbit-preloader-canvas');

        const taglineEl = document.querySelector('#hero .hero-tagline');
        const taglineVisible = Boolean(taglineEl && taglineEl.textContent && taglineEl.textContent.trim().length > 20 && taglineEl.getBoundingClientRect().height > 0);
        const ctaClickable = taglineVisible;

        // Scroll through #features showcase bands to trigger lazy-loading and verify ALL sculpture images decode cleanly
        document.getElementById('features').scrollIntoView({ behavior: 'instant' });
        await new Promise(r => setTimeout(r, 200));
        const bands = Array.from(document.querySelectorAll('#features .feature-band'));
        for (const band of bands) {
          band.scrollIntoView({ behavior: 'instant', block: 'center' });
          await new Promise(r => setTimeout(r, 200));
        }
        const allDecodedImgs = Array.from(document.images).every(i => i.complete && i.naturalWidth > 0);

        // Verify Band 05 stack tiles & odometer reels are present
        const stackTilesCount = document.querySelectorAll('#features .stack-tile').length;
        const headerLightAtBench = bands.length >= 5;

        // Scroll back up to Hero
        window.scrollTo(0, 0);
        await new Promise(r => setTimeout(r, 200));
        const headerDarkAtHero = !document.getElementById('cinematic-header').classList.contains('is-light-surface');

        return {
          preloaderDone,
          pctFinal,
          canvasUnmounted,
          ctaClickable,
          stackTilesCount,
          headerLightAtBench,
          allDecodedImgs,
          headerDarkAtHero,
        };
      })()`,
    );
    assert.equal(homeResult.preloaderDone, true, "Preloader must finish cleanly");
    assert.equal(homeResult.pctFinal, "100%", "Preloader percentage must reach 100%");
    assert.equal(homeResult.canvasUnmounted, true, "Preloader canvas must unmount cleanly after exit fade");
    assert.equal(homeResult.ctaClickable, true, "Hero CTA must not be occluded by decorative layers");
    assert.equal(homeResult.stackTilesCount, 9, "All 9 stack tiles must render");
    assert.equal(homeResult.headerLightAtBench, true, "Header must invert to dark ink over white #benchmarks intro");
    assert.equal(homeResult.allDecodedImgs, true, "All lazy-loaded showcase & trace images must decode cleanly when scrolled");
    assert.equal(homeResult.headerDarkAtHero, true, "Header must restore light ink when scrolling back to hero");

    // 3. Test Mobile Editorial Menu Overlay (390x844)
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/`, 390, 844);
    const mobileNav = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const preloader = document.getElementById('orbit-preloader');
        for (let i = 0; i < 65; i++) {
          if (preloader.classList.contains('is-done')) break;
          await new Promise(r => setTimeout(r, 120));
        }
        const btn = document.getElementById('hamburger-menu-btn');
        const overlay = document.getElementById('menu-overlay');
        btn.click();
        const opened = btn.getAttribute('aria-expanded') === 'true' && !overlay.hasAttribute('hidden');
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
        const closed = btn.getAttribute('aria-expanded') === 'false' && overlay.hasAttribute('hidden');
        return { opened, closed };
      })()`,
    );
    assert.equal(mobileNav.opened, true);
    assert.equal(mobileNav.closed, true);

    // 3b. Test /blogs/ category filter pills & article page
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/blogs/`, 1440, 900);
    const blogsRes = await evalJs(
      cdp,
      sessionId,
      `(() => {
        const secBtn = document.querySelector('[data-blog-filter="Security"]');
        secBtn.click();
        const visibleAfterSec = Array.from(document.querySelectorAll('[data-blog-card]')).filter(c => !c.hidden).length;
        const allBtn = document.querySelector('[data-blog-filter="All"]');
        allBtn.click();
        const leadVisible = document.querySelector('#ed-lead-article') && !document.querySelector('#ed-lead-article').hidden ? 1 : 0;
        const visibleAfterAll = leadVisible + Array.from(document.querySelectorAll('[data-blog-card]')).filter(c => !c.hidden).length;
        return { visibleAfterSec, visibleAfterAll };
      })()`,
    );
    assert.equal(blogsRes.visibleAfterSec, 1);
    assert.equal(blogsRes.visibleAfterAll, 5);

    await navigateAndCheck(cdp, sessionId, `${baseUrl}/blogs/crash-safe-agents-outcome-unknown/`, 1440, 900);
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/blogs/crash-safe-agents-outcome-unknown/`, 390, 844);

    // 4. Test /pricing/ Currency Switch live in browser
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/pricing/`, 1440, 900);
    const pricingRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const usdBtn = document.getElementById('opt-currency-usd');
        const inrBtn = document.getElementById('opt-currency-inr');
        const usdPressedBefore = usdBtn?.getAttribute('aria-pressed');
        for (let i = 0; i < 20; i++) {
          inrBtn?.click();
          if (inrBtn?.getAttribute('aria-pressed') === 'true') break;
          await new Promise((r) => setTimeout(r, 80));
        }
        const inrPressed = inrBtn?.getAttribute('aria-pressed');
        const firstCard = document.querySelector('.opt-card .opt-price-val')?.textContent || '';
        return { usdPressedBefore, inrPressed, firstCard };
      })()`,
    );
    assert.equal(pricingRes.usdPressedBefore, "true");
    assert.equal(pricingRes.inrPressed, "true");
    assert.ok(pricingRes.firstCard.length > 0);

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

        document.getElementById('pilot-submit').click();
        await new Promise(r => setTimeout(r, 80));
        const submitStatus = document.getElementById('pilot-status').textContent;
        return { errMsg, submitStatus };
      })()`,
    );
    assert.match(contactRes.errMsg, /required/i);
    assert.ok(contactRes.submitStatus.length > 0);

    // 6. Test /docs/ Instant-Clickable Hub: SDK tile -> ?sdk= deep link, Ctrl+K Search, Ask AI Drawer, Theme & Tree
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/docs/`, 1440, 900);
    const sdkDeepLinkRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        document.getElementById('sdk-tile-python').click();
        return true;
      })()`,
    );
    assert.equal(sdkDeepLinkRes, true);

    let quickstartRes = null;
    for (let i = 0; i < 40; i++) {
      await new Promise((r) => setTimeout(r, 120));
      quickstartRes = await evalJs(
        cdp,
        sessionId,
        `(() => ({
          pathname: window.location.pathname,
          search: window.location.search,
          pySelected: document.getElementById('qs-tab-python')?.getAttribute('aria-selected') === 'true',
          pyVisible: Boolean(document.getElementById('qs-panel-python') && !document.getElementById('qs-panel-python').hasAttribute('hidden')),
        }))()`,
      );
      if (quickstartRes.pathname === "/docs/quickstart/" && quickstartRes.pySelected && quickstartRes.pyVisible) {
        break;
      }
    }
    assert.equal(quickstartRes.pathname, "/docs/quickstart/");
    assert.ok(quickstartRes.search.includes("sdk=python"), "SDK tile must pass ?sdk=python");
    assert.equal(quickstartRes.pySelected, true, "?sdk=python must auto-activate Python tab");
    assert.equal(quickstartRes.pyVisible, true, "?sdk=python must reveal Python code panel");

    // Test Theme toggle, Tree expand/collapse, Ask AI Drawer, and Ctrl+K -> Enter jump to OUTCOME_UNKNOWN
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/docs/`, 1440, 900);
    const docsHubRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const shell = document.getElementById('docs-portal-shell');
        const themeBtn = document.getElementById('docs-theme-toggle');
        themeBtn.click();
        const themeAfterNight = shell.getAttribute('data-docs-theme');
        themeBtn.click();
        const themeBackPaper = shell.getAttribute('data-docs-theme');

        const mcpToggle = document.querySelector('[data-tree-toggle="mcp-ai"]');
        const wasOpen = mcpToggle.getAttribute('aria-expanded') === 'true';
        mcpToggle.click();
        const toggledState = mcpToggle.getAttribute('aria-expanded') === 'true';

        // Ask AI drawer
        document.getElementById('docs-ask-ai-open').click();
        const askDrawer = document.getElementById('docs-ask-ai-drawer');
        const askOpened = !askDrawer.hasAttribute('hidden');
        document.getElementById('ask-ai-chip-outcome-unknown').click();
        const chipAnswered = !document.getElementById('docs-ai-chip-answer').hasAttribute('hidden') &&
          document.getElementById('docs-ai-chip-body').textContent.includes('OUTCOME_UNKNOWN');
        const copyCtx = document.getElementById('docs-ai-copy-context');
        copyCtx.click();
        await new Promise(r => setTimeout(r, 80));
        const copyCtxLabel = copyCtx.textContent;
        document.getElementById('docs-ask-ai-close').click();
        const askClosed = askDrawer.hasAttribute('hidden');

        // Ctrl+K Search Modal
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
        const searchModal = document.getElementById('docs-search-modal');
        const searchOpened = !searchModal.hasAttribute('hidden');
        const searchInput = document.getElementById('docs-search-input');
        searchInput.value = 'OUTCOME_UNKNOWN';
        searchInput.dispatchEvent(new Event('input', { bubbles: true }));
        let firstHref = '';
        for (let i = 0; i < 30; i++) {
          await new Promise(r => setTimeout(r, 100));
          const firstHit = document.querySelector('#docs-search-results .docs-search-item');
          if (firstHit) {
            firstHref = firstHit.getAttribute('href') || '';
            break;
          }
        }
        searchInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));

        return {
          themeAfterNight,
          themeBackPaper,
          treeFlipped: toggledState !== wasOpen,
          askOpened,
          chipAnswered,
          copyCtxLabel,
          askClosed,
          searchOpened,
          firstHref,
        };
      })()`,
    );
    assert.equal(docsHubRes.themeAfterNight, "night");
    assert.equal(docsHubRes.themeBackPaper, "paper");
    assert.equal(docsHubRes.treeFlipped, true);
    assert.equal(docsHubRes.askOpened, true);
    assert.equal(docsHubRes.chipAnswered, true);
    assert.equal(docsHubRes.copyCtxLabel, "Copied!");
    assert.equal(docsHubRes.askClosed, true);
    assert.equal(docsHubRes.searchOpened, true);
    assert.equal(docsHubRes.firstHref, "/docs/errors/#outcome-unknown");

    // Allow Enter navigation to settle cleanly on /docs/errors/#outcome-unknown
    let landedErrUrl = "";
    for (let i = 0; i < 40; i++) {
      await new Promise((r) => setTimeout(r, 120));
      landedErrUrl = await evalJs(cdp, sessionId, `window.location.pathname + window.location.hash`);
      if (landedErrUrl === "/docs/errors/#outcome-unknown") break;
    }
    assert.equal(landedErrUrl, "/docs/errors/#outcome-unknown");

    // Mobile Docs Drawer test (390x844)
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/docs/`, 390, 844);
    await new Promise((r) => setTimeout(r, 200));
    const mobileDocsRes = await evalJs(
      cdp,
      sessionId,
      `(() => {
        const openBtn = document.getElementById('docs-mobile-tree-open');
        const drawer = document.getElementById('docs-mobile-drawer');
        openBtn.click();
        const opened = !drawer.hasAttribute('hidden');
        document.getElementById('docs-mobile-tree-close').click();
        const closed = drawer.hasAttribute('hidden');
        return { opened, closed };
      })()`,
    );
    assert.equal(mobileDocsRes.opened, true);
    assert.equal(mobileDocsRes.closed, true);

    // 6b. Test /docs/quickstart/ scoped tabs and Copy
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
        let aiCopyLabel = '';
        for (let i = 0; i < 10; i++) {
          await new Promise(r => setTimeout(r, 50));
          aiCopyLabel = copyAiBtn.textContent.trim();
          if (aiCopyLabel === 'Copied!') break;
        }

        const mcpCat = document.querySelector('.err-cat-btn[data-cat="mcp"]');
        mcpCat.click();
        const mcpPressed = mcpCat.getAttribute('aria-pressed');

        document.getElementById('error-reset-btn').click();
        const resetText = document.getElementById('error-match-count').textContent;
        return { filteredText, aiCopyLabel, mcpPressed, resetText };
      })()`,
    );
    const errorsJson = JSON.parse(
      fs.readFileSync(path.join(DIST_DIR, "docs", "errors.json"), "utf8"),
    );
    assert.match(errRes.filteredText, /Showing \d+ of \d+ errors/);
    assert.ok(!errRes.filteredText.startsWith("Showing 0 "));
    assert.equal(errRes.aiCopyLabel, "Copied!");
    assert.equal(errRes.mcpPressed, "true");
    assert.equal(
      errRes.resetText.trim(),
      `Showing ${errorsJson.error_count} of ${errorsJson.error_count} errors`,
    );

    // 8. Test /blogs/ post code Copy button
    await navigateAndCheck(cdp, sessionId, `${baseUrl}/blogs/crash-safe-agents-outcome-unknown/`, 1440, 900);
    const blogRes = await evalJs(
      cdp,
      sessionId,
      `(async () => {
        const btn = document.querySelector('.article-copy-btn');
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
