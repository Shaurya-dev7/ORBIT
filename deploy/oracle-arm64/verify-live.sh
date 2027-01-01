#!/usr/bin/env bash
set -euo pipefail

DOMAIN="${1:-}"

echo "==> Checking orbit CLI version & offline guide..."
VER="$(orbit --version)"
echo "    ${VER}"
echo "${VER}" | grep -q "1.1.0" || { echo "ERROR: Expected orbit 1.1.0, got ${VER}" >&2; exit 1; }
orbit guide --list >/dev/null

echo "==> Checking systemd services..."
for svc in postgresql orbitd; do
  systemctl is-active --quiet "${svc}" || { echo "ERROR: service ${svc} is not active" >&2; exit 1; }
  echo "    ${svc}: active"
done
if [[ -n "${DOMAIN}" ]]; then
  systemctl is-active --quiet caddy || { echo "ERROR: service caddy is not active" >&2; exit 1; }
  echo "    caddy: active"
fi

echo "==> Checking loopback /v1/health/ready..."
HEALTH="$(curl -sf http://127.0.0.1:8080/v1/health/ready)"
echo "    ${HEALTH}"
echo "${HEALTH}" | grep -q '"postgres"' || { echo "ERROR: Expected postgres backend in health response" >&2; exit 1; }

echo "==> Confirming ports 5432 and 8080 are strictly loopback-only..."
if ss -tulpn | grep -E ':(5432|8080)\s' | grep -vqE '127\.0\.0\.1|\[::1\]'; then
  echo "ERROR: Port 5432 or 8080 is exposed on a non-loopback interface!" >&2
  ss -tulpn | grep -E ':(5432|8080)\s' >&2
  exit 1
fi
echo "    Loopback isolation OK."

if [[ -n "${DOMAIN}" ]]; then
  echo "==> Checking public HTTPS https://${DOMAIN}/v1/health/ready..."
  curl -sf "https://${DOMAIN}/v1/health/ready" >/dev/null
  echo "    HTTPS check OK."
fi

echo "==> ORBIT v1.1.0 live verification PASSED!"
