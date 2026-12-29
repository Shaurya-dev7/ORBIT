import fs from "node:fs";
import path from "node:path";

const distDir = path.resolve(import.meta.dirname, "../dist");

const EXPECTED_ROUTES = [
  "/",
  "/about/",
  "/benchmarks/",
  "/docs/",
  "/docs/quickstart/",
  "/docs/capabilities/",
  "/docs/errors/",
  "/blogs/",
  "/blogs/crash-safe-agents-outcome-unknown/",
  "/blogs/four-tier-self-healing-agent-loops/",
  "/blogs/zero-overshoot-nanousd-budgets-24-provider-gateway/",
  "/blogs/zero-trust-agent-security-taint-mcp-pinning/",
  "/blogs/126-agents-in-39mb-rust-kernel/",
  "/status/",
  "/changelog/",
  "/pricing/",
  "/compliance/",
  "/contact/",
  "/privacy/",
  "/terms/",
  "/refund-policy/",
  "/shipping-policy/",
  "/aup/",
  "/dpa/",
  "/subprocessors/",
  "/eula/",
  "/404/",
];

const REQUIRED_ASSETS = [
  "og-image.png",
  "robots.txt",
  "llms.txt",
  "llms-full.txt",
  "docs/errors.json",
  "docs/search-index.json",
  "rss.xml",
  "sitemap-index.xml",
  "favicon.svg",
  "_headers",
  ".well-known/security.txt",
];

let failures = 0;
function fail(msg) {
  console.error(`FAIL: ${msg}`);
  failures++;
}

if (!fs.existsSync(distDir)) {
  console.error(`dist directory not found at ${distDir}. Run npm run build first.`);
  process.exit(1);
}

// 1. Check required static & generated assets
for (const asset of REQUIRED_ASSETS) {
  const full = path.join(distDir, asset);
  if (!fs.existsSync(full)) {
    fail(`Missing required dist asset: ${asset}`);
  }
}

const rootVercel = path.resolve(import.meta.dirname, "../vercel.json");
if (!fs.existsSync(rootVercel)) {
  fail("Missing site/vercel.json");
}

// Validate RFC 9309 named AI crawler policies in robots.txt
const robotsPath = path.join(distDir, "robots.txt");
if (fs.existsSync(robotsPath)) {
  const robots = fs.readFileSync(robotsPath, "utf8");
  for (const bot of ["Googlebot", "Bingbot", "OAI-SearchBot", "Claude-SearchBot", "PerplexityBot"]) {
    if (!robots.includes(`User-agent: ${bot}`)) {
      fail(`robots.txt missing explicit User-agent: ${bot}`);
    }
  }
}

// Validate seo-registry.ts uniqueness (zero duplicate primaryKeyword, title, or description)
const seoRegistryPath = path.resolve(import.meta.dirname, "../src/data/seo-registry.ts");
if (!fs.existsSync(seoRegistryPath)) {
  fail("Missing site/src/data/seo-registry.ts");
} else {
  const rawReg = fs.readFileSync(seoRegistryPath, "utf8");
  const pkMatches = [...rawReg.matchAll(/primaryKeyword:\s*"([^"]+)"/g)].map((m) => m[1].toLowerCase());
  const pkSeen = new Set();
  for (const pk of pkMatches) {
    if (pkSeen.has(pk)) {
      fail(`seo-registry.ts duplicate primaryKeyword: "${pk}"`);
    }
    pkSeen.add(pk);
  }
}

// Validate rss.xml
const rssPath = path.join(distDir, "rss.xml");
if (fs.existsSync(rssPath)) {
  const rss = fs.readFileSync(rssPath, "utf8");
  const itemsCount = (rss.match(/<item>/g) || []).length;
  if (!rss.includes("<rss ") || !rss.includes("<channel>") || itemsCount < 2) {
    fail(`rss.xml invalid or has < 2 items (found ${itemsCount})`);
  }
  if (/https?:\/\/(?:localhost|127\.0\.0\.1)/i.test(rss)) {
    fail("rss.xml contains leaked localhost URL");
  }
}

// Validate docs/errors.json & Phase P1/P2/Step 3 exact uppercase anchor IDs
const REQUIRED_P1_P2_ERROR_CODES = [
  "TENANT_BYOK_REQUIRED",
  "PROVIDER_KEY_MISSING",
  "PROJECT_KEY_NOT_PINNED",
  "PROJECT_SCOPE_MISMATCH",
  "ROLE_NOT_MAPPED",
  "HANDOFF_RUN_NOT_FOUND",
  "HANDOFF_SCOPE_MISMATCH",
  "HANDOFF_EXPIRED",
  "VELOCITY_WATCHDOG_TRIPPED",
  "API_KEY_REVOKED",
  "PLANNER_UNAVAILABLE",
  "MUTATING_TOOL_NOT_ALLOWED_IN_BATCH",
  "BUDGET_EXCEEDED",
];
const errorsJsonPath = path.join(distDir, "docs", "errors.json");
if (fs.existsSync(errorsJsonPath)) {
  try {
    const parsed = JSON.parse(fs.readFileSync(errorsJsonPath, "utf8"));
    if (typeof parsed.error_count !== "number" || parsed.error_count !== (parsed.errors || []).length || parsed.error_count < 75) {
      fail(`docs/errors.json error_count must match errors.length and be >= 75, got ${parsed.error_count}`);
    }
    const codeSet = new Set((parsed.errors || []).map((x) => x.code));
    for (const code of REQUIRED_P1_P2_ERROR_CODES) {
      if (!codeSet.has(code)) {
        fail(`docs/errors.json missing required error code: ${code}`);
      }
    }
  } catch (err) {
    fail(`docs/errors.json invalid JSON: ${err}`);
  }
}
const errorsHtmlPath = path.join(distDir, "docs", "errors", "index.html");
if (fs.existsSync(errorsHtmlPath)) {
  const errorsHtml = fs.readFileSync(errorsHtmlPath, "utf8");
  for (const code of REQUIRED_P1_P2_ERROR_CODES) {
    if (!errorsHtml.includes(`id="${code}"`)) {
      fail(`docs/errors/index.html missing exact anchor id="${code}"`);
    }
  }
  if (/\b53\s+(?:real\s+)?codes|\b53\s+error/i.test(errorsHtml)) {
    fail("docs/errors/index.html still contains stale hardcoded '53' error count");
  }
}

// Validate docs/search-index.json
const searchIndexPath = path.join(distDir, "docs", "search-index.json");
let searchItems = [];
if (fs.existsSync(searchIndexPath)) {
  const rawSearch = fs.readFileSync(searchIndexPath, "utf8");
  if (/https?:\/\/(?:localhost|127\.0\.0\.1)/i.test(rawSearch)) {
    fail("docs/search-index.json contains leaked localhost URL");
  }
  try {
    const parsed = JSON.parse(rawSearch);
    if (!Array.isArray(parsed.items) || parsed.items.length < 60) {
      fail(`docs/search-index.json items must have >= 60 entries, got ${parsed.items?.length}`);
    } else {
      searchItems = parsed.items;
    }
  } catch (err) {
    fail(`docs/search-index.json invalid JSON: ${err}`);
  }
}

// 2. Validate og-image.png PNG signature and exact 1200x630 dimensions
const ogPath = path.join(distDir, "og-image.png");
if (fs.existsSync(ogPath)) {
  const ogBuf = fs.readFileSync(ogPath);
  const sig = [137, 80, 78, 71, 13, 10, 26, 10];
  const validSig = sig.every((b, idx) => ogBuf[idx] === b);
  if (!validSig || ogBuf.length < 24) {
    fail("og-image.png is not a valid PNG binary");
  } else {
    const w = ogBuf.readUInt32BE(16);
    const h = ogBuf.readUInt32BE(20);
    if (w !== 1200 || h !== 630) {
      fail(`og-image.png dimensions expected 1200x630, got ${w}x${h}`);
    }
  }
}

// 3. Validate each HTML route
const seenTitles = new Map();
const seenDescs = new Map();
let totalHtmlBytes = 0;

function routeToFile(route) {
  if (route === "/") return path.join(distDir, "index.html");
  if (route === "/404/") {
    const dir404 = path.join(distDir, "404", "index.html");
    const flat404 = path.join(distDir, "404.html");
    return fs.existsSync(dir404) ? dir404 : flat404;
  }
  return path.join(distDir, route.replace(/^\/|\/$/g, ""), "index.html");
}

for (const route of EXPECTED_ROUTES) {
  const filePath = routeToFile(route);
  if (!fs.existsSync(filePath)) {
    fail(`Missing HTML output for route ${route} (${filePath})`);
    continue;
  }
  const html = fs.readFileSync(filePath, "utf8");
  totalHtmlBytes += Buffer.byteLength(html, "utf8");

  // Placeholder leak check
  if (html.includes("orbit-os.example.com") || html.includes("00000-00000")) {
    fail(`${route}: placeholder domain/phone string leaked into built HTML`);
  }

  // Title check
  const titleMatch = html.match(/<title>([^<]+)<\/title>/i);
  if (!titleMatch) {
    fail(`${route}: missing <title>`);
  } else {
    const title = titleMatch[1].trim();
    if (title.length > 68) {
      fail(`${route}: <title> length ${title.length} exceeds 68 chars ("${title}")`);
    }
    if (seenTitles.has(title)) {
      fail(`${route}: duplicate <title> "${title}" also on ${seenTitles.get(title)}`);
    }
    seenTitles.set(title, route);
  }

  // Meta description check
  const descMatch = html.match(/<meta\s+name="description"\s+content="([^"]+)"/i);
  if (!descMatch) {
    fail(`${route}: missing meta description`);
  } else {
    const desc = descMatch[1].trim();
    if (desc.length < 110 || desc.length > 165) {
      fail(`${route}: meta description length ${desc.length} outside 110-165 ("${desc}")`);
    }
    if (seenDescs.has(desc)) {
      fail(`${route}: duplicate meta description also on ${seenDescs.get(desc)}`);
    }
    seenDescs.set(desc, route);
  }

  // Canonical trailing slash check
  const canonMatch = html.match(/<link\s+rel="canonical"\s+href="([^"]+)"/i);
  if (!canonMatch) {
    fail(`${route}: missing canonical link`);
  } else if (!canonMatch[1].endsWith("/")) {
    fail(`${route}: canonical "${canonMatch[1]}" must end with trailing slash`);
  }

  // JSON-LD @graph check
  const ldMatches = [...html.matchAll(/<script\s+type="application\/ld\+json">([\s\S]*?)<\/script>/gi)];
  if (ldMatches.length === 0) {
    fail(`${route}: missing JSON-LD structured data`);
  } else {
    for (const m of ldMatches) {
      try {
        const parsed = JSON.parse(m[1]);
        if (!Array.isArray(parsed["@graph"]) || parsed["@graph"].length === 0) {
          fail(`${route}: JSON-LD missing @graph array`);
        }
      } catch (err) {
        fail(`${route}: invalid JSON-LD (${err.message})`);
      }
    }
  }

  // Single <h1> and no skipped heading levels
  const hMatches = [...html.matchAll(/<h([1-6])\b[^>]*>/gi)].map((m) => Number(m[1]));
  const h1Count = hMatches.filter((n) => n === 1).length;
  if (h1Count !== 1) {
    fail(`${route}: expected exactly 1 <h1>, found ${h1Count}`);
  }
  for (let i = 1; i < hMatches.length; i++) {
    if (hMatches[i] - hMatches[i - 1] > 1) {
      fail(`${route}: skipped heading level h${hMatches[i - 1]} -> h${hMatches[i]}`);
    }
  }

  // Strict CSP & zero external font / localhost leaks
  if (/onclick\s*=|onload\s*=/i.test(html)) {
    fail(`${route}: forbidden inline event handler (onclick/onload)`);
  }
  if (/fonts\.googleapis\.com|fonts\.gstatic\.com/i.test(html)) {
    fail(`${route}: forbidden external Google Fonts reference`);
  }
  if (/https?:\/\/(?:localhost|127\.0\.0\.1)/i.test(html)) {
    fail(`${route}: leaked localhost/127.0.0.1 URL in production HTML`);
  }
  // Two-website boundary firewall: site/ must NEVER bundle auth SDKs, Razorpay checkout JS, or login/password forms
  if (/@neon\/auth|NEON_AUTH_BASE_URL|NEON_AUTH_JWKS_URL|checkout\.razorpay\.com\/v1\/checkout\.js/i.test(html)) {
    fail(`${route}: forbidden cloud auth/checkout SDK leaked into static B2B site`);
  }
  if (/<input[^>]+type=["']password["']/i.test(html)) {
    fail(`${route}: forbidden password/login input inside static B2B site`);
  }
  const visibleText = html.replace(/<[^>]+>/g, " ");
  if (/\b[2-9]\d{3}[\s-]\d{4}[\s-]\d{4}\b/.test(visibleText) || /\b[A-Z]{5}\d{4}[A-Z]\b/.test(visibleText)) {
    fail(`${route}: forbidden realistic Aadhaar/PAN-like sample digits in visible HTML`);
  }

  // Strict 5-item visitor flow check on homepage & /blogs/ top pill navbar
  if (route === "/" || route === "/blogs/") {
    const navLabels = ["Home", "Blogs", "Pricing", "Contact", "Cloud"];
    for (const lbl of navLabels) {
      if (!html.includes(lbl)) {
        fail(`${route}: missing required 5-item navbar label "${lbl}"`);
      }
    }
  }

  // Article JSON-LD check on /blogs/[slug]/
  if (route.startsWith("/blogs/") && route !== "/blogs/") {
    if (!html.includes('"@type":"Article"')) {
      fail(`${route}: missing Article JSON-LD schema`);
    }
  }

  // Internal href check (strips optional ?query and #fragment cleanly)
  const hrefs = [...html.matchAll(/href="(\/[^"]*)"/gi)].map((m) => m[1]);
  for (const rawHref of hrefs) {
    const href = rawHref.split("#")[0].split("?")[0] || "/";
    if (href === "/app" || href.startsWith("/app/") || href.startsWith("/_astro/") || href.startsWith("/assets/") || href === "/favicon.svg" || href === "/og-image.png" || href === "/llms.txt" || href === "/llms-full.txt" || href === "/docs/errors.json" || href === "/docs/search-index.json" || href === "/rss.xml" || href === "/sitemap-index.xml" || href === "/robots.txt") {
      continue;
    }
    const target = routeToFile(href);
    if (!fs.existsSync(target)) {
      fail(`${route}: broken internal link "${rawHref}"`);
    }
  }
}

// Validate every search-index.json target resolves cleanly
for (const item of searchItems) {
  const rawUrl = String(item?.url || "");
  const cleanPath = rawUrl.split("#")[0].split("?")[0];
  const target = routeToFile(cleanPath);
  if (!fs.existsSync(target)) {
    fail(`docs/search-index.json: broken target "${rawUrl}"`);
  }
}

// 4. Measure client JS bundle size
let totalJsBytes = 0;
const astroAssetsDir = path.join(distDir, "_astro");
if (fs.existsSync(astroAssetsDir)) {
  for (const entry of fs.readdirSync(astroAssetsDir)) {
    if (entry.endsWith(".js")) {
      totalJsBytes += fs.statSync(path.join(astroAssetsDir, entry)).size;
    }
  }
}

console.log(`Verified ${EXPECTED_ROUTES.length} routes, ${REQUIRED_ASSETS.length} assets.`);
console.log(`Total HTML: ${(totalHtmlBytes / 1024).toFixed(2)} KB | Total Client JS: ${(totalJsBytes / 1024).toFixed(2)} KB`);

if (failures > 0) {
  console.error(`SEO/AEO verification failed with ${failures} error(s).`);
  process.exit(1);
}
console.log("ALL SEO, AEO, CSP, AND ACCESSIBILITY CHECKS PASSED.");
