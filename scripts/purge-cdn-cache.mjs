#!/usr/bin/env node
/**
 * Targeted Cloudflare CDN cache invalidation script for ORBIT.
 * Purges public HTML + edge JSON URLs cleanly without nuking the entire zone
 * unless `--all` is explicitly passed. Safe dry-run by default when credentials
 * are absent or `--dry-run` is specified.
 */
const args = new Set(process.argv.slice(2));
const dryRun = args.has("--dry-run") || !process.env.CF_ZONE_ID || !process.env.CF_API_TOKEN;
const purgeAll = args.has("--all");
const origin = (process.env.ORBIT_PUBLIC_ORIGIN || "https://orbit-ai.dev").replace(/\/+$/, "");

const TARGET_PATHS = [
  "/",
  "/pricing/",
  "/docs/",
  "/blogs/",
  "/compliance/",
  "/contact/",
  "/robots.txt",
  "/llms.txt",
  "/llms-full.txt",
  "/sitemap-index.xml",
  "/api/public/status",
  "/api/public/site-config",
  "/api/public/flags",
];

const payload = purgeAll
  ? { purge_everything: true }
  : { files: TARGET_PATHS.map((p) => `${origin}${p}`) };

if (dryRun) {
  console.log(
    JSON.stringify(
      {
        mode: "dry-run",
        reason: args.has("--dry-run")
          ? "explicit --dry-run"
          : "CF_ZONE_ID or CF_API_TOKEN not set",
        payload,
      },
      null,
      2,
    ),
  );
  process.exit(0);
}

const zoneId = process.env.CF_ZONE_ID;
const apiToken = process.env.CF_API_TOKEN;

const res = await fetch(`https://api.cloudflare.com/client/v4/zones/${zoneId}/purge_cache`, {
  method: "POST",
  headers: {
    Authorization: `Bearer ${apiToken}`,
    "Content-Type": "application/json",
  },
  body: JSON.stringify(payload),
});

const data = await res.json().catch(() => ({}));
if (!res.ok || !data?.success) {
  console.error("Cloudflare cache purge failed:", res.status, JSON.stringify(data));
  process.exit(1);
}

console.log(
  `Cloudflare cache purged (${purgeAll ? "full-zone" : `${TARGET_PATHS.length} targeted URLs`}).`,
);
