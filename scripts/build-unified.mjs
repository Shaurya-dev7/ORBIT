import { execSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const siteDist = path.join(root, "site", "dist");
const cloudDist = path.join(root, "cloud", "dist", "client");
const outDir = path.join(root, "dist", "web-unified");

function run(cmd) {
  console.log(`[build-unified] > ${cmd}`);
  execSync(cmd, { cwd: root, stdio: "inherit" });
}

run("npm --prefix site run build");
run("npm --prefix cloud run build");

if (!fs.existsSync(siteDist)) {
  throw new Error(`Missing site build output: ${siteDist}`);
}
if (!fs.existsSync(cloudDist)) {
  throw new Error(`Missing cloud build output: ${cloudDist}`);
}

fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir, { recursive: true });
fs.cpSync(siteDist, outDir, { recursive: true });

const appDir = path.join(outDir, "app");
fs.mkdirSync(appDir, { recursive: true });
fs.cpSync(cloudDist, appDir, { recursive: true });

const neonOrigin = (() => {
  try {
    const devVars = fs.readFileSync(path.join(root, "cloud", ".dev.vars"), "utf8");
    const m = devVars.match(/NEON_AUTH_BASE_URL\s*=\s*(https?:\/\/[^\s"']+)/);
    if (m) return new URL(m[1]).origin;
  } catch {
    // ignore
  }
  return "https://*.aws.neon.tech";
})();

const headersContent = `/*
  Strict-Transport-Security: max-age=31536000; includeSubDomains; preload
  X-Content-Type-Options: nosniff
  X-Frame-Options: DENY
  Referrer-Policy: strict-origin-when-cross-origin
  Cross-Origin-Opener-Policy: same-origin
  Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()
  Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self' https:; base-uri 'self'; form-action 'self' mailto:; frame-ancestors 'none'; object-src 'none'; upgrade-insecure-requests
  Link: </llms.txt>; rel="describedby"; type="text/markdown"
  Content-Usage: search=y, ai-input=y

/_astro/*
  Cache-Control: public, max-age=31536000, immutable

/app/*
  X-Robots-Tag: noindex, nofollow
  Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(self "https://checkout.razorpay.com"), usb=()
  Content-Security-Policy: default-src 'self'; script-src 'self' https://checkout.razorpay.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self' https://*.neonauth.c-10.us-east-2.aws.neon.tech https://*.aws.neon.tech ${neonOrigin} https:; frame-src 'self' https://api.razorpay.com https://checkout.razorpay.com https://*.dodopayments.com; base-uri 'self'; form-action 'self' https://*.dodopayments.com; frame-ancestors 'none'; object-src 'none'; upgrade-insecure-requests

/app/assets/*
  Cache-Control: public, max-age=31536000, immutable

/og-image.png
  Cache-Control: public, max-age=31536000, immutable

/favicon.svg
  Cache-Control: public, max-age=31536000, immutable

/robots.txt
  Cache-Control: public, max-age=300, must-revalidate

/llms.txt
  Cache-Control: public, max-age=300, must-revalidate

/llms-full.txt
  Cache-Control: public, max-age=300, must-revalidate

/sitemap-index.xml
  Cache-Control: public, max-age=300, must-revalidate
`;

fs.writeFileSync(path.join(outDir, "_headers"), headersContent, "utf8");
console.log(`[build-unified] Unified bundle ready at ${outDir}`);
