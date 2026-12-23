#!/usr/bin/env bash
# ORBIT local health & Oracle Cloud Always-Free idle/resource watchdog
set -euo pipefail

ORBIT_URL="${ORBIT_URL:-http://127.0.0.1:8080}"
ENV_FILE="${ENV_FILE:-/etc/orbit/orbitd.env}"
ALERT_WEBHOOK_URL="${ALERT_WEBHOOK_URL:-}"
TELEGRAM_BOT_TOKEN="${TELEGRAM_BOT_TOKEN:-}"
TELEGRAM_CHAT_ID="${TELEGRAM_CHAT_ID:-}"

if [[ -z "${ORBIT_ADMIN_API_KEY:-}" && -r "${ENV_FILE}" ]]; then
  ORBIT_ADMIN_API_KEY="$(grep -E '^ORBIT_BOOTSTRAP_ADMIN_KEY=' "${ENV_FILE}" | cut -d= -f2- | tr -d '"' | tr -d "'")"
fi

send_alert() {
  local msg="$1"
  echo "ALERT: ${msg}" >&2
  if [[ -n "${ALERT_WEBHOOK_URL}" ]]; then
    curl -fsS -X POST -H "Content-Type: application/json" \
      -d "$(jq -nc --arg text "${msg}" '{text: $text}')" \
      "${ALERT_WEBHOOK_URL}" >/dev/null || true
  fi
  if [[ -n "${TELEGRAM_BOT_TOKEN}" && -n "${TELEGRAM_CHAT_ID}" ]]; then
    curl -fsS -X POST \
      -d "chat_id=${TELEGRAM_CHAT_ID}" \
      --data-urlencode "text=${msg}" \
      "https://api.telegram.org/bot${TELEGRAM_BOT_TOKEN}/sendMessage" >/dev/null || true
  fi
}

if ! curl -fsS --max-time 5 "${ORBIT_URL}/v1/health/ready" >/dev/null; then
  send_alert "ORBIT CRITICAL: ${ORBIT_URL}/v1/health/ready failed!"
  exit 1
fi

if [[ -n "${ORBIT_ADMIN_API_KEY:-}" ]]; then
  VITALS_JSON="$(curl -fsS --max-time 5 -H "X-Api-Key: ${ORBIT_ADMIN_API_KEY}" "${ORBIT_URL}/v1/admin/system/vitals" || true)"
  if [[ -n "${VITALS_JSON}" ]]; then
    WATCHDOG_STATUS="$(echo "${VITALS_JSON}" | jq -r '.oracle_watchdog_status // "unknown"')"
    if [[ "${WATCHDOG_STATUS}" == "at_risk_idle" || "${WATCHDOG_STATUS}" == "resource_pressure" ]]; then
      send_alert "ORBIT WARNING: Oracle VPS vitals status is '${WATCHDOG_STATUS}'."
      exit 2
    fi
  fi
fi

echo "OK: ORBIT ready and vitals healthy."
