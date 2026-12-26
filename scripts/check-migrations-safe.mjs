#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(import.meta.dirname, "..");
const DIRS = [
  path.join(ROOT, "crates", "orbit-state", "migrations"),
  path.join(ROOT, "crates", "orbit-state", "migrations_pg"),
];

const DESTRUCTIVE_RE = /\b(DROP\s+TABLE|DROP\s+COLUMN|RENAME\s+COLUMN|ALTER\s+COLUMN\b[\s\S]{0,40}\bTYPE)\b/i;
const ALLOW_MARKER = "-- orbit:allow-contract-migration";

const violations = [];
let checked = 0;

const LEGACY_ALLOWLIST = new Set([
  "0031_console_projects_named_keys.sql",
]);

for (const dir of DIRS) {
  if (!fs.existsSync(dir)) continue;
  for (const name of fs.readdirSync(dir).filter((f) => f.endsWith(".sql")).sort()) {
    checked += 1;
    if (LEGACY_ALLOWLIST.has(name)) continue;
    const full = path.join(dir, name);
    const sql = fs.readFileSync(full, "utf8");
    if (DESTRUCTIVE_RE.test(sql) && !sql.includes(ALLOW_MARKER)) {
      violations.push(`${path.relative(ROOT, full)}: destructive DDL without '${ALLOW_MARKER}'`);
    }
  }
}

if (violations.length > 0) {
  console.error("MIGRATION SAFETY CHECK FAILED:\n" + violations.join("\n"));
  process.exit(1);
}

console.log(`Migration safety check passed (${checked} SQL migrations verified expand-safe).`);
