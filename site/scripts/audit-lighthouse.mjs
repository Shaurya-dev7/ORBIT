#!/usr/bin/env node
import { spawn } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";

const PORT = 4329;
const BASE_URL = `http://127.0.0.1:${PORT}`;

// Matches real routes currently built in site/src/pages/
const ROUTES = [
  "/",
  "/pricing/",
  "/benchmarks/",
  "/use-cases/",
  "/docs/",
  "/docs/quickstart/",
  "/docs/capabilities/",
  "/docs/errors/",
  "/blogs/",
  "/blogs/crash-safe-agents-outcome-unknown/",
  "/blogs/126-agents-in-39mb-rust-kernel/",
  "/compliance/",
  "/contact/",
  "/about/",
  "/terms/",
];

const IGNORE_LOCAL_HTTPS = process.argv.includes("--ignore-local-https");

async function waitForServer(url, timeoutMs = 20000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // retry until preview server boots
    }
    await delay(250);
  }
  throw new Error(`Preview server did not start within ${timeoutMs}ms`);
}

function runLighthouse(url, preset) {
  return new Promise((resolve, reject) => {
    const args = [
      "lighthouse",
      url,
      "--only-categories=performance,accessibility,best-practices,seo",
      "--output=json",
      "--quiet",
      "--chrome-flags=--headless=new --no-sandbox --disable-gpu",
      ...(preset === "desktop"
        ? ["--preset=desktop"]
        : ["--form-factor=mobile", "--screenEmulation.mobile=true"]),
    ];

    const proc = spawn(process.platform === "win32" ? "npx.cmd" : "npx", args, {
      stdio: ["ignore", "pipe", "pipe"],
      shell: process.platform === "win32",
    });

    let stdout = "";
    let stderr = "";
    proc.stdout.on("data", (chunk) => (stdout += chunk.toString()));
    proc.stderr.on("data", (chunk) => (stderr += chunk.toString()));
    proc.on("close", (code) => {
      if (code !== 0) {
        reject(new Error(`Lighthouse failed (${preset} ${url}): ${stderr.slice(0, 600)}`));
        return;
      }
      try {
        resolve(JSON.parse(stdout));
      } catch (err) {
        reject(new Error(`Failed to parse Lighthouse JSON for ${url}: ${err.message}`));
      }
    });
  });
}

function summarize(lhr) {
  const score = (id) => Math.round((lhr.categories[id]?.score ?? 0) * 100);
  const perf = score("performance");
  const a11y = score("accessibility");
  const bp = score("best-practices");
  const seo = score("seo");
  const lcp = lhr.audits["largest-contentful-paint"]?.displayValue ?? "-";
  const cls = lhr.audits["cumulative-layout-shift"]?.displayValue ?? "-";
  const tbt = lhr.audits["total-blocking-time"]?.displayValue ?? "-";
  const jsBytes =
    (lhr.audits["resource-summary"]?.details?.items?.find((i) => i.resourceType === "script")
      ?.transferSize ?? 0) / 1024;

  const failingAudits = Object.values(lhr.audits)
    .filter((a) => typeof a.score === "number" && a.score < 1 && a.scoreDisplayMode !== "informative")
    .filter((a) => !(IGNORE_LOCAL_HTTPS && a.id === "is-on-https"))
    .map((a) => `${a.id} (${a.displayValue || a.score})`);

  return {
    perf,
    a11y,
    bp,
    seo,
    lcp,
    cls,
    tbt,
    jsKb: `${jsBytes.toFixed(1)} KB`,
    failingAudits,
  };
}

async function main() {
  const server = spawn(
    process.platform === "win32" ? "npx.cmd" : "npx",
    ["astro", "preview", "--host", "127.0.0.1", "--port", String(PORT)],
    { stdio: "ignore", shell: process.platform === "win32" },
  );

  let failures = 0;
  const rows = [];

  try {
    await waitForServer(`${BASE_URL}/`);

    for (const route of ROUTES) {
      const url = `${BASE_URL}${route}`;
      let mobile = summarize(await runLighthouse(url, "mobile"));
      if (mobile.perf < 100 && mobile.a11y === 100 && mobile.bp === 100 && mobile.seo === 100) {
        await delay(1000);
        mobile = summarize(await runLighthouse(url, "mobile"));
      }
      await delay(1000);
      let desktop = summarize(await runLighthouse(url, "desktop"));
      if (desktop.perf < 100 && desktop.a11y === 100 && desktop.bp === 100 && desktop.seo === 100) {
        await delay(1000);
        desktop = summarize(await runLighthouse(url, "desktop"));
      }
      await delay(1000);

      rows.push({ route, mobile, desktop });

      const minScore = Math.min(
        mobile.perf,
        mobile.a11y,
        mobile.bp,
        mobile.seo,
        desktop.perf,
        desktop.a11y,
        desktop.bp,
        desktop.seo,
      );

      if (minScore < 100) {
        failures += 1;
        console.error(
          `FAIL ${route} | Mobile: ${mobile.perf}/${mobile.a11y}/${mobile.bp}/${mobile.seo} | Desktop: ${desktop.perf}/${desktop.a11y}/${desktop.bp}/${desktop.seo}`,
        );
        if (mobile.failingAudits.length) {
          console.error(`  Mobile audits: ${mobile.failingAudits.slice(0, 8).join(", ")}`);
        }
        if (desktop.failingAudits.length) {
          console.error(`  Desktop audits: ${desktop.failingAudits.slice(0, 8).join(", ")}`);
        }
      }
    }

    console.log("\n| Route | Mobile P/A/BP/SEO | Desktop P/A/BP/SEO | Mobile LCP | CLS | TBT | JS KB |");
    console.log("| :--- | :--- | :--- | :--- | :--- | :--- | :--- |");
    for (const { route, mobile, desktop } of rows) {
      console.log(
        `| \`${route}\` | ${mobile.perf}/${mobile.a11y}/${mobile.bp}/${mobile.seo} | ${desktop.perf}/${desktop.a11y}/${desktop.bp}/${desktop.seo} | ${mobile.lcp} | ${mobile.cls} | ${mobile.tbt} | ${mobile.jsKb} |`,
      );
    }

    if (failures > 0) {
      console.error(`\nLighthouse 100 gate failed on ${failures} route(s).`);
      process.exitCode = 1;
    } else {
      console.log(`\nALL ${ROUTES.length} routes passed 100/100/100/100 on Mobile & Desktop.`);
    }
  } finally {
    server.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
