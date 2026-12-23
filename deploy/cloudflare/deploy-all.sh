#!/usr/bin/env bash
set -euo pipefail

DRY_RUN=0
ONLY="all"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --only)
      ONLY="${2:-}"
      shift 2
      ;;
    *)
      echo "Usage: $0 [--dry-run] [--only site|cloud|admin]" >&2
      exit 1
      ;;
  esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

case "${ONLY}" in
  all) TARGETS=(site cloud admin) ;;
  site|cloud|admin) TARGETS=("${ONLY}") ;;
  *)
    echo "ERROR: --only must be one of: site, cloud, admin" >&2
    exit 1
    ;;
esac

for TARGET in "${TARGETS[@]}"; do
  TARGET_DIR="${REPO_ROOT}/${TARGET}"
  WRANGLER_FILE="${TARGET_DIR}/wrangler.jsonc"
  if [[ ! -f "${WRANGLER_FILE}" ]]; then
    echo "ERROR: Missing ${WRANGLER_FILE}" >&2
    exit 1
  fi

  echo "==> [${TARGET}] Validating wrangler.jsonc..."
  node -e '
    const fs = require("fs");
    const raw = fs.readFileSync(process.argv[1], "utf8");
    const clean = raw.split(/\r?\n/).filter((l) => !/^\s*\/\//.test(l)).join("\n");
    const cfg = JSON.parse(clean);
    if (!cfg.name) throw new Error("Missing worker name");
    console.log("    Worker name:", cfg.name);
  ' "${WRANGLER_FILE}"

  echo "==> [${TARGET}] Building..."
  npm --prefix "${TARGET_DIR}" run build

  if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo "==> [${TARGET}] DRY-RUN: would execute: npx --prefix ${TARGET_DIR} wrangler deploy"
  else
    echo "==> [${TARGET}] Deploying to Cloudflare Workers..."
    npx --prefix "${TARGET_DIR}" wrangler deploy
  fi
done

echo "Done (${TARGETS[*]}, dry_run=${DRY_RUN})."
