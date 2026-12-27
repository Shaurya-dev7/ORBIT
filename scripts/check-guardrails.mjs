#!/usr/bin/env node
/**
 * ORBIT Static Anti-Regression Guardrail Scanner
 *
 * Exits non-zero with exact file:line diagnostics if any known cross-layer
 * regression reappears:
 *   1. Hardcoded "default" tenant assignment in tenant-scoped Rust API handlers
 *   2. Plaintext key banners or raw orb_proj_/orb_ws_ key literals in cloud/src/
 *   3. Dead UI stubs (onClick={() => {}}, href="#", alert(...) ) in cloud/src/
 *   4. Client bundle secret leaks (delegates to scripts/scan-bundle-secrets.mjs)
 */
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";

const ROOT = path.resolve(import.meta.dirname, "..");
const violations = [];

function addViolation(rule, file, line, snippet) {
  const rel = path.relative(ROOT, file).replaceAll("\\", "/");
  violations.push(`[${rule}] ${rel}:${line} -> ${snippet.trim()}`);
}

function walkFiles(dir, filterFn) {
  if (!fs.existsSync(dir)) return [];
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name === "dist" || entry.name === "tests") {
        continue;
      }
      out.push(...walkFiles(full, filterFn));
    } else if (!filterFn || filterFn(full)) {
      out.push(full);
    }
  }
  return out;
}

function isCommentLine(trimmed, ext) {
  if (ext === ".rs" || ext === ".ts" || ext === ".tsx" || ext === ".js" || ext === ".mjs") {
    return trimmed.startsWith("//") || trimmed.startsWith("/*") || trimmed.startsWith("*");
  }
  return false;
}

// ---------------------------------------------------------------------------
// 1. No accidental hardcoded "default" tenant assignment in API handlers
// ---------------------------------------------------------------------------
const HANDLERS_DIR = path.join(ROOT, "crates", "orbit-api", "src", "handlers");
const HANDLER_TARGETS = new Set([
  "agents.rs",
  "plans.rs",
  "tasks.rs",
  "gateway.rs",
  "cloud.rs",
  "coord.rs",
]);
const TENANT_DEFAULT_PATTERNS = [
  /TenantId::default\s*\(/,
  /tenant_id\s*[:=]\s*["']default["']/,
  /unwrap_or(?:_else)?\([^)]*(?:default_tenant|["']default["'])/,
];

for (const file of walkFiles(HANDLERS_DIR, (f) => HANDLER_TARGETS.has(path.basename(f)))) {
  const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (isCommentLine(trimmed, ".rs")) continue;
    // Allow explicit AuthMode::Local checks and DEFAULT_TENANT_ID comparisons
    if (/AuthMode::Local/.test(line)) continue;
    for (const re of TENANT_DEFAULT_PATTERNS) {
      if (re.test(line)) {
        addViolation("NO_DEFAULT_TENANT", file, i + 1, line);
      }
    }
  }
}

// ---------------------------------------------------------------------------
// 2. No plaintext key banners or raw orb_proj_/orb_ws_ literals in cloud/src/
// ---------------------------------------------------------------------------
const CLOUD_SRC = path.join(ROOT, "cloud", "src");
const UI_SECRET_PATTERNS = [
  { rule: "NO_PLAINTEXT_KEY_BANNER", re: /Copy now \(shown once\)/i },
  { rule: "NO_MINTED_SECRET_STATE", re: /\bmintedSecret\b/ },
  { rule: "NO_RAW_ORB_KEY_LITERAL", re: /\borb_(?:proj|ws)_[A-Za-z0-9]{12,}/ },
];

for (const file of walkFiles(CLOUD_SRC, (f) => /\.(ts|tsx|js|jsx)$/.test(f))) {
  if (/\.test\.(ts|tsx|js|jsx)$/.test(file)) continue;
  const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (isCommentLine(trimmed, path.extname(file))) continue;
    for (const { rule, re } of UI_SECRET_PATTERNS) {
      if (re.test(line)) {
        addViolation(rule, file, i + 1, line);
      }
    }
  }
}

// ---------------------------------------------------------------------------
// 3. No dead UI stubs in cloud/src/
// ---------------------------------------------------------------------------
const DEAD_STUB_PATTERNS = [
  { rule: "NO_EMPTY_ONCLICK", re: /onClick=\{\(\)\s*=>\s*\{\s*\}\}/ },
  { rule: "NO_HASH_HREF", re: /href\s*=\s*["']#["']/ },
  { rule: "NO_WINDOW_ALERT", re: /\b(?:window\.)?alert\s*\(/ },
];

for (const file of walkFiles(CLOUD_SRC, (f) => /\.(ts|tsx|js|jsx)$/.test(f))) {
  if (/\.test\.(ts|tsx|js|jsx)$/.test(file)) continue;
  const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (isCommentLine(trimmed, path.extname(file))) continue;
    for (const { rule, re } of DEAD_STUB_PATTERNS) {
      if (re.test(line)) {
        addViolation(rule, file, i + 1, line);
      }
    }
  }
}

// ---------------------------------------------------------------------------
// 4. Delegate client bundle secret scan when cloud/dist exists
// ---------------------------------------------------------------------------
const cloudDist = path.join(ROOT, "cloud", "dist");
if (fs.existsSync(cloudDist)) {
  const res = spawnSync(process.execPath, [path.join(ROOT, "scripts", "scan-bundle-secrets.mjs")], {
    stdio: "inherit",
  });
  if (res.status !== 0) {
    violations.push("[BUNDLE_SECRET_SCAN] scripts/scan-bundle-secrets.mjs exited non-zero");
  }
}

if (violations.length > 0) {
  console.error(`\nGuardrail check FAILED (${violations.length} violation(s)):\n`);
  for (const v of violations) {
    console.error(`  - ${v}`);
  }
  process.exit(1);
}

console.log("Guardrail check PASSED (0 violations across Rust handlers, cloud/src, and dist bundle).");
