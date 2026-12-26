import fs from "node:fs";
import path from "node:path";
import { spawn, execSync } from "node:child_process";

const siteDir = path.resolve(import.meta.dirname, "..");
const repoRoot = path.resolve(siteDir, "..");

const VALID_ROUTES = [
  "/",
  "/pricing/",
  "/benchmarks/",
  "/compliance/",
  "/contact/",
  "/llms.txt",
  "/llms-full.txt",
  "/robots.txt",
  "/sitemap-index.xml",
  "/og-image.png",
];

const PROBE_ROUTES = ["/nonexistent-route-xyz", "/../../etc/passwd"];

function wait(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function checkHeaderParity() {
  const headersRaw = fs.readFileSync(path.join(siteDir, "public", "_headers"), "utf8");
  const vercelRaw = fs.readFileSync(path.join(siteDir, "vercel.json"), "utf8");
  const vercel = JSON.parse(vercelRaw);

  const required = ["Content-Security-Policy", "X-Frame-Options", "X-Content-Type-Options"];
  for (const h of required) {
    if (!headersRaw.includes(h)) {
      throw new Error(`site/public/_headers missing ${h}`);
    }
    const inVercel = JSON.stringify(vercel.headers || []).includes(h);
    if (!inVercel) {
      throw new Error(`site/vercel.json missing ${h}`);
    }
  }
}

function checkNoTrackedSecretEnvFiles() {
  const tracked = execSync("git ls-files", { cwd: repoRoot, encoding: "utf8" })
    .split(/\r?\n/)
    .filter(Boolean);
  for (const f of tracked) {
    if (!f.endsWith(".example") && /(?:^|\/)(?:\.env(?:\..+)?|\.dev\.vars|.*\.(?:key|pem))$/i.test(f)) {
      throw new Error(`Secret file tracked in Git: ${f}`);
    }
  }
}

async function main() {
  checkHeaderParity();
  checkNoTrackedSecretEnvFiles();

  const port = 4399;
  const baseUrl = `http://127.0.0.1:${port}`;
  const astroBin = path.join(siteDir, "node_modules", ".bin", process.platform === "win32" ? "astro.cmd" : "astro");
  const srv = spawn(astroBin, ["preview", "--host", "127.0.0.1", "--port", String(port)], {
    cwd: siteDir,
    stdio: "ignore",
    shell: process.platform === "win32",
  });

  try {
    let ready = false;
    for (let i = 0; i < 40; i++) {
      try {
        const r = await fetch(`${baseUrl}/`);
        if (r.ok) {
          ready = true;
          break;
        }
      } catch {
        // wait
      }
      await wait(250);
    }
    if (!ready) {
      throw new Error("astro preview failed to start within 10s");
    }

    const total = 200;
    const concurrency = 20;
    const results = [];
    for (let offset = 0; offset < total; offset += concurrency) {
      const batch = [];
      for (let i = offset; i < Math.min(total, offset + concurrency); i++) {
        const isProbe = i >= 180;
        const route = isProbe
          ? PROBE_ROUTES[i % PROBE_ROUTES.length]
          : VALID_ROUTES[i % VALID_ROUTES.length];
        batch.push(
          (async () => {
            const t0 = performance.now();
            const res = await fetch(`${baseUrl}${route}`);
            await res.arrayBuffer();
            return {
              route,
              isProbe,
              status: res.status,
              ms: performance.now() - t0,
            };
          })(),
        );
      }
      results.push(...(await Promise.all(batch)));
    }
    const latencies = results.map((r) => r.ms).sort((a, b) => a - b);
    const p50 = latencies[Math.floor(latencies.length * 0.5)];
    const p95 = latencies[Math.floor(latencies.length * 0.95)];

    for (const r of results) {
      if (r.status >= 500) {
        throw new Error(`500 error on ${r.route}: ${r.status}`);
      }
      if (!r.isProbe && r.status !== 200) {
        throw new Error(`Expected 200 on ${r.route}, got ${r.status}`);
      }
      if (r.isProbe && r.status !== 404) {
        throw new Error(`Expected 404 on probe ${r.route}, got ${r.status}`);
      }
    }

    if (p95 >= 1000) {
      throw new Error(`p95 latency too high: ${p95.toFixed(2)}ms (>= 1000ms)`);
    }

    console.log(
      `SITE_STRESS_PASS: 200 requests (180 valid 200 OK, 20 probes 404), p50=${p50.toFixed(2)}ms, p95=${p95.toFixed(2)}ms, header_parity=OK, git_secrets=0`,
    );
  } finally {
    srv.kill();
  }
}

main().catch((err) => {
  console.error("SITE_STRESS_FAIL:", err);
  process.exit(1);
});
