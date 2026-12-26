#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(import.meta.dirname, "..");
const TARGET_DIRS = [
  path.join(ROOT, "cloud", "dist"),
  path.join(ROOT, "site", "dist"),
];

const FORBIDDEN_PATTERNS = [
  { name: "ORBIT_ADMIN_API_KEY", re: /\bORBIT_ADMIN_API_KEY\b/ },
  { name: "ORBIT_VAULT_MASTER_KEY", re: /\bORBIT_VAULT_MASTER_KEY\b/ },
  { name: "RESEND_API_KEY", re: /\bRESEND_API_KEY\b/ },
  { name: "RAZORPAY_KEY_SECRET", re: /\bRAZORPAY_KEY_SECRET\b/ },
  { name: "DODO_API_KEY", re: /\bDODO_API_KEY\b/ },
  { name: "NEON_DATABASE_URL", re: /\bNEON_DATABASE_URL\b/ },
  { name: "Stripe/Live secret prefix", re: /\bsk_live_[A-Za-z0-9]{12,}/ },
  { name: "Real ORBIT live key", re: /\borb_live_[A-Za-z0-9]{20,}/ },
];

function walkFiles(dir) {
  if (!fs.existsSync(dir)) return [];
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkFiles(full));
    else if (/\.(js|mjs|css|html)$/i.test(entry.name)) out.push(full);
  }
  return out;
}

const findings = [];
let scannedFiles = 0;

for (const dir of TARGET_DIRS) {
  for (const file of walkFiles(dir)) {
    scannedFiles += 1;
    const text = fs.readFileSync(file, "utf8");
    for (const pat of FORBIDDEN_PATTERNS) {
      if (pat.re.test(text)) {
        findings.push(`${path.relative(ROOT, file)} matched ${pat.name}`);
      }
    }
  }
}

if (findings.length > 0) {
  console.error("CLIENT BUNDLE SECRET LEAK DETECTED:\n" + findings.join("\n"));
  process.exit(1);
}

console.log(`Bundle secret scan passed (${scannedFiles} files scanned, 0 leaks).`);
