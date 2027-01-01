#!/usr/bin/env bash
set -euo pipefail

DRY_RUN=0
ONLY="all"
SITE_URL=""
CLOUD_URL=""
NEON_AUTH_URL=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --only) ONLY="${2:-}"; shift 2 ;;
    --site-url) SITE_URL="${2:-}"; shift 2 ;;
    --cloud-url) CLOUD_URL="${2:-}"; shift 2 ;;
    --neon-auth-url) NEON_AUTH_URL="${2:-}"; shift 2 ;;
    *) echo "Usage: $0 [--dry-run] [--only site|cloud|admin] [--site-url URL] [--cloud-url URL] [--neon-auth-url URL]" >&2; exit 1 ;;
  esac
done

[[ -n "${SITE_URL}" ]] && export PUBLIC_SITE_URL="${SITE_URL}"
[[ -n "${CLOUD_URL}" ]] && export VITE_CLOUD_URL="${CLOUD_URL}" PUBLIC_CLOUD_URL="${CLOUD_URL}"
[[ -n "${NEON_AUTH_URL}" ]] && export VITE_NEON_AUTH_URL="${NEON_AUTH_URL}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
case "${ONLY}" in
  all) TARGETS=(site cloud admin) ;;
  site|cloud|admin) TARGETS=("${ONLY}") ;;
  *) echo "ERROR: --only must be one of: site, cloud, admin" >&2; exit 1 ;;
esac

for TARGET in "${TARGETS[@]}"; do
  TARGET_DIR="${REPO_ROOT}/${TARGET}"
  WRANGLER_FILE="${TARGET_DIR}/wrangler.jsonc"
  if [[ ! -f "${WRANGLER_FILE}" ]]; then
    echo "ERROR: Missing ${WRANGLER_FILE}" >&2
    exit 1
  fi
  if grep -qE 'CLOUD_DEV_AUTH_BYPASS|ADMIN_DEV_AUTH_BYPASS' "${WRANGLER_FILE}"; then
    echo "SECURITY BLOCK: Dev auth bypass flag found in ${WRANGLER_FILE}" >&2
    exit 1
  fi
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo "==> [${TARGET}] DRY-RUN: would run npm --prefix ${TARGET_DIR} run build && npx --prefix ${TARGET_DIR} wrangler deploy"
    continue
  fi
  if [[ "${TARGET}" == "cloud" || "${TARGET}" == "admin" ]]; then
    if [[ -n "${CLOUD_DEV_AUTH_BYPASS:-}" || -n "${ADMIN_DEV_AUTH_BYPASS:-}" ]]; then
      echo "SECURITY BLOCK: DEV_AUTH_BYPASS env var set!" >&2
      exit 1
    fi
    npx --prefix "${TARGET_DIR}" wrangler whoami >/dev/null
  fi
  npm --prefix "${TARGET_DIR}" run build
  npx --prefix "${TARGET_DIR}" wrangler deploy
done

echo "Done (${TARGETS[*]}, dry_run=${DRY_RUN})."
