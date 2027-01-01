#!/usr/bin/env bash
# 1-command idempotent ORBIT v1.1.0 installer for Oracle Cloud Always Free ARM64.
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "ERROR: Run as root (sudo bash deploy-orbit-v11.sh --domain api.yourdomain.com)" >&2
  exit 1
fi

DOMAIN=""
REPO_URL="https://github.com/Shaurya-dev7/ORBIT.git"
TAG="v1.1.0"
TUNNEL_MODE=0
SKIP_BUILD=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --domain) DOMAIN="${2:-}"; shift 2 ;;
    --repo) REPO_URL="${2:-}"; shift 2 ;;
    --tag) TAG="${2:-}"; shift 2 ;;
    --tunnel) TUNNEL_MODE=1; shift ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --help|-h)
      echo "Usage: deploy-orbit-v11.sh [--domain api.yourdomain.com | --tunnel] [--repo URL] [--tag v1.1.0] [--skip-build]"
      exit 0
      ;;
    *) echo "Unknown flag: $1" >&2; exit 1 ;;
  esac
done

if [[ "${TUNNEL_MODE}" -eq 0 && -z "${DOMAIN}" ]]; then
  echo "ERROR: Provide --domain <api.yourdomain.com> or --tunnel" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC_DIR="/opt/orbit-src"

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  echo "[1/5] Building ORBIT ${TAG} release binaries (-j 2 for 2 ARM OCPUs)..."
  if ! command -v cargo >/dev/null 2>&1; then
    su - "${SUDO_USER:-ubuntu}" -c "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y" || {
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    }
  fi
  export PATH="${HOME}/.cargo/bin:/home/${SUDO_USER:-ubuntu}/.cargo/bin:${PATH}"

  if [[ ! -d "${SRC_DIR}" ]]; then
    git clone --branch "${TAG}" --depth 1 "${REPO_URL}" "${SRC_DIR}"
  else
    git -C "${SRC_DIR}" fetch --tags origin
    git -C "${SRC_DIR}" checkout "${TAG}"
  fi

  (cd "${SRC_DIR}" && cargo build --release -j 2 -p orbitd --bin orbitd -p orbit-cli --bin orbit)
  install -m 0755 "${SRC_DIR}/target/release/orbitd" /usr/local/bin/orbitd
  install -m 0755 "${SRC_DIR}/target/release/orbit" /usr/local/bin/orbit
else
  echo "[1/5] Skipping binary build (--skip-build)."
fi

echo "[2/5] Ensuring PostgreSQL role & database 'orbit' exist..."
DB_PASS="$(openssl rand -hex 24)"
if ! sudo -u postgres psql -tAc "SELECT 1 FROM pg_roles WHERE rolname='orbit'" | grep -q 1; then
  sudo -u postgres psql -v ON_ERROR_STOP=1 -c "CREATE USER orbit WITH PASSWORD '${DB_PASS}';"
fi
if ! sudo -u postgres psql -tAc "SELECT 1 FROM pg_database WHERE datname='orbit'" | grep -q 1; then
  sudo -u postgres psql -v ON_ERROR_STOP=1 -c "CREATE DATABASE orbit OWNER orbit;"
fi

echo "[3/5] Writing /etc/orbit/orbitd.env if missing..."
if [[ ! -f /etc/orbit/orbitd.env ]]; then
  VAULT_KEY="$(openssl rand -hex 32)"
  ADMIN_KEY="orb_admin_$(openssl rand -hex 24)"
  cat > /etc/orbit/orbitd.env <<EOF
ORBIT_BIND_ADDR=127.0.0.1:8080
ORBIT_DATA_DIR=/var/lib/orbit
ORBIT_DATABASE_URL=postgres://orbit:${DB_PASS}@127.0.0.1:5432/orbit
ORBIT_VAULT_MASTER_KEY=${VAULT_KEY}
ORBIT_BOOTSTRAP_ADMIN_KEY=${ADMIN_KEY}
ORBIT_REQUIRE_TENANT_BYOK=1
ORBIT_AUTH_MODE=api_key
ORBIT_SHUTDOWN_GRACE_SECS=20
ORBIT_MAX_CONCURRENCY=8
RUST_LOG=info,orbit_api=info
EOF
  chmod 0600 /etc/orbit/orbitd.env
  chown root:orbit /etc/orbit/orbitd.env
  echo "==> IMPORTANT (save this once for Cloudflare set-secrets.ps1):"
  echo "    ORBIT_BOOTSTRAP_ADMIN_KEY=${ADMIN_KEY}"
fi

echo "[4/5] Installing systemd service and Caddyfile..."
install -m 0644 "${SCRIPT_DIR}/orbitd.service" /etc/systemd/system/orbitd.service
systemctl daemon-reload
systemctl enable orbitd.service
systemctl restart orbitd.service

if [[ "${TUNNEL_MODE}" -eq 0 ]]; then
  sed "s|{\\$ORBIT_API_DOMAIN:api.orbitkernel.dev}|${DOMAIN}|g" "${SCRIPT_DIR}/Caddyfile" > /etc/caddy/Caddyfile
  caddy validate --config /etc/caddy/Caddyfile
  systemctl enable caddy
  systemctl restart caddy
else
  echo "==> Tunnel mode enabled: skipping public Caddy TLS bind."
fi

echo "[5/5] Running live verification..."
if [[ -n "${DOMAIN}" ]]; then
  bash "${SCRIPT_DIR}/verify-live.sh" "${DOMAIN}"
else
  bash "${SCRIPT_DIR}/verify-live.sh"
fi
