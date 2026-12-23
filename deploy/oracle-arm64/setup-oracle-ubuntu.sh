#!/usr/bin/env bash
# Idempotent bootstrap script for ORBIT on Oracle Cloud Always Free ARM64 (Ubuntu 24.04)
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "ERROR: Run as root (sudo bash setup-oracle-ubuntu.sh)" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "[1/7] Updating base packages and installing prerequisites..."
export DEBIAN_FRONTEND=noninteractive
apt-get update -y
apt-get install -y --no-install-recommends \
  ca-certificates curl gnupg lsb-release apt-transport-https \
  ufw chrony openssl jq postgresql-common

echo "[2/7] Enabling chrony NTP synchronization (CERT-In clock compliance)..."
systemctl enable --now chrony
chronyc tracking || true

echo "[3/7] Installing PostgreSQL 17..."
if ! dpkg -s postgresql-17 >/dev/null 2>&1; then
  install -d /usr/share/postgresql-common/pgdg
  curl -fsSL https://www.postgresql.org/media/keys/ACCC4CF8.asc \
    -o /usr/share/postgresql-common/pgdg/apt.postgresql.org.asc
  . /etc/os-release
  echo "deb [signed-by=/usr/share/postgresql-common/pgdg/apt.postgresql.org.asc] https://apt.postgresql.org/pub/repos/apt ${VERSION_CODENAME}-pgdg main" \
    > /etc/apt/sources.list.d/pgdg.list
  apt-get update -y
  apt-get install -y postgresql-17
fi
systemctl enable --now postgresql

# Ensure PostgreSQL listens strictly on localhost
PG_CONF="/etc/postgresql/17/main/postgresql.conf"
if [[ -f "${PG_CONF}" ]]; then
  if ! grep -q "^listen_addresses = '127.0.0.1'" "${PG_CONF}"; then
    sed -i "s/^#*listen_addresses =.*/listen_addresses = '127.0.0.1'/" "${PG_CONF}"
    systemctl restart postgresql
  fi
fi

echo "[4/7] Installing Caddy TLS reverse proxy..."
if ! command -v caddy >/dev/null 2>&1; then
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' | tee /etc/apt/sources.list.d/caddy-stable.list >/dev/null
  apt-get update -y
  apt-get install -y caddy
fi

echo "[5/7] Installing Docker Engine (for Tier-2 hardened OCI sandboxes)..."
if ! command -v docker >/dev/null 2>&1; then
  curl -fsSL https://get.docker.com | sh
fi
systemctl enable --now docker

echo "[6/7] Configuring UFW firewall (22/tcp, 80/tcp, 443/tcp ONLY)..."
ufw --force reset
ufw default deny incoming
ufw default allow outgoing
ufw allow 22/tcp comment 'SSH'
ufw allow 80/tcp comment 'HTTP ACME / redirect'
ufw allow 443/tcp comment 'HTTPS Caddy -> orbitd'
ufw --force enable
ufw status verbose

echo "[7/7] Creating orbit user, directories, and systemd service..."
if ! id -u orbit >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/orbit --shell /usr/sbin/nologin orbit
fi
usermod -aG docker orbit || true

install -d -m 0700 -o orbit -g orbit /etc/orbit
install -d -m 0750 -o orbit -g orbit /var/lib/orbit
install -d -m 0700 -o root -g root /var/backups/orbit

if [[ ! -f /etc/orbit/orbitd.env && -f "${SCRIPT_DIR}/orbitd.env.example" ]]; then
  install -m 0600 -o orbit -g orbit "${SCRIPT_DIR}/orbitd.env.example" /etc/orbit/orbitd.env
  echo "Created /etc/orbit/orbitd.env from template — edit with real secrets before starting orbitd."
fi

if [[ ! -f /etc/orbit/backup.pass ]]; then
  openssl rand -base64 48 > /etc/orbit/backup.pass
  chmod 0600 /etc/orbit/backup.pass
  echo "Generated /etc/orbit/backup.pass for encrypted Postgres backups."
fi

if [[ -f "${SCRIPT_DIR}/orbitd.service" ]]; then
  install -m 0644 "${SCRIPT_DIR}/orbitd.service" /etc/systemd/system/orbitd.service
  systemctl daemon-reload
  systemctl enable orbitd.service
fi

if [[ -f "${SCRIPT_DIR}/Caddyfile" ]]; then
  install -m 0644 "${SCRIPT_DIR}/Caddyfile" /etc/caddy/Caddyfile
  caddy validate --config /etc/caddy/Caddyfile || true
  systemctl enable --now caddy
fi

echo "Bootstrap complete. Next: create Postgres user/db 'orbit', place binary at /usr/local/bin/orbitd, edit /etc/orbit/orbitd.env, and run: systemctl start orbitd"
