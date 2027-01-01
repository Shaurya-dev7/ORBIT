#!/usr/bin/env bash
# Idempotent bootstrap script for ORBIT v1.1.0 on Oracle Cloud Always Free ARM64
# Target: VM.Standard.A1.Flex (2 OCPUs / 12 GB RAM / 50 GB boot volume, Ubuntu 24.04 aarch64)
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "ERROR: Run as root (sudo bash setup-oracle-ubuntu.sh)" >&2
  exit 1
fi

ARCH="$(uname -m)"
echo "==> Detected architecture: ${ARCH}"
if [[ -f /etc/os-release ]]; then
  . /etc/os-release
  echo "==> OS: ${PRETTY_NAME:-unknown}"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "[1/8] Updating base packages and installing prerequisites..."
export DEBIAN_FRONTEND=noninteractive
apt-get update -y
apt-get install -y --no-install-recommends \
  ca-certificates curl git gnupg lsb-release apt-transport-https \
  build-essential pkg-config libssl-dev \
  ufw iptables-persistent chrony openssl jq postgresql-common

echo "[2/8] Configuring 2 GB swapfile safeguard for ARM64 release builds..."
if ! swapon --show | grep -q '/swapfile'; then
  if [[ ! -f /swapfile ]]; then
    fallocate -l 2G /swapfile || dd if=/dev/zero of=/swapfile bs=1M count=2048
    chmod 600 /swapfile
    mkswap /swapfile
  fi
  swapon /swapfile
  grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >> /etc/fstab
fi

echo "[3/8] Enabling chrony NTP synchronization..."
systemctl enable --now chrony
chronyc tracking || true

echo "[4/8] Installing and tuning PostgreSQL 17 (12 GB RAM, loopback-only)..."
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

cat > /etc/postgresql/17/main/conf.d/99-orbit-arm64.conf <<'EOF'
# ORBIT v1.1.0 PostgreSQL 17 tuning for Oracle Always Free A1.Flex (2 OCPU / 12 GB RAM)
listen_addresses = '127.0.0.1'
shared_buffers = 2GB
effective_cache_size = 6GB
work_mem = 16MB
maintenance_work_mem = 256MB
max_connections = 150
synchronous_commit = on
wal_compression = on
EOF
systemctl enable --now postgresql
systemctl restart postgresql

echo "[5/8] Installing Caddy TLS reverse proxy..."
if ! command -v caddy >/dev/null 2>&1; then
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' | tee /etc/apt/sources.list.d/caddy-stable.list >/dev/null
  apt-get update -y
  apt-get install -y caddy
fi

echo "[6/8] Installing Docker Engine (for Tier-2 hardened OCI/gVisor sandboxes)..."
if ! command -v docker >/dev/null 2>&1; then
  curl -fsSL https://get.docker.com | sh
fi
systemctl enable --now docker

echo "[7/8] Configuring Oracle iptables + UFW (22, 80, 443 ONLY; 5432 & 8080 remain loopback)..."
for port in 80 443; do
  if ! iptables -C INPUT -p tcp --dport "${port}" -j ACCEPT 2>/dev/null; then
    iptables -I INPUT 6 -p tcp --dport "${port}" -j ACCEPT || iptables -I INPUT 1 -p tcp --dport "${port}" -j ACCEPT
  fi
done
netfilter-persistent save || true

ufw --force reset
ufw default deny incoming
ufw default allow outgoing
ufw allow 22/tcp comment 'SSH'
ufw allow 80/tcp comment 'HTTP ACME / redirect'
ufw allow 443/tcp comment 'HTTPS Caddy -> orbitd'
ufw --force enable
ufw status verbose

echo "[8/8] Creating orbit user and directories..."
if ! id -u orbit >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/orbit --shell /usr/sbin/nologin orbit
fi
usermod -aG docker orbit || true

install -d -m 0700 -o root -g orbit /etc/orbit
install -d -m 0750 -o orbit -g orbit /var/lib/orbit
install -d -m 0700 -o root -g root /var/backups/orbit

if [[ ! -f /etc/orbit/backup.pass ]]; then
  openssl rand -base64 48 > /etc/orbit/backup.pass
  chmod 0600 /etc/orbit/backup.pass
  echo "Generated /etc/orbit/backup.pass for encrypted Postgres backups."
fi

echo "Bootstrap complete! Next: sudo bash ${SCRIPT_DIR}/deploy-orbit-v11.sh --domain api.<yourdomain.com>"
