# ORBIT on Oracle Cloud Always Free ARM64 (Ubuntu 24.04)

Production single-node deployment kit for **ORBIT `v1.0.0`** on an Oracle Cloud Infrastructure (OCI) Ampere A1 ARM64 VM (e.g., `2 OCPUs / 12 GB RAM` within Always Free `4 OCPUs / 24 GB RAM / 200 GB` limits), backed by PostgreSQL 17, Caddy automatic TLS, and Docker OCI sandboxing.

---

## 1. Oracle VCN Security List (Required Ports)
In your OCI VCN Subnet Security List, allow **ONLY** these inbound TCP ports:
- `22/tcp` (SSH — restrict to your IP or Bastion CIDR)
- `80/tcp` (HTTP ACME challenge + HTTPS redirect)
- `443/tcp` (HTTPS TLS via Caddy -> `127.0.0.1:8080`)

**Never expose `8080` or `5432` to the public internet.** `orbitd` and PostgreSQL bind strictly to `127.0.0.1`.

---

## 2. Bootstrap the Ubuntu 24.04 ARM64 VM
```bash
sudo bash deploy/oracle-arm64/setup-oracle-ubuntu.sh
```

Create the PostgreSQL role and database:
```bash
sudo -u postgres psql -c "CREATE USER orbit WITH PASSWORD '<REPLACE_WITH_DB_PASSWORD>';"
sudo -u postgres psql -c "CREATE DATABASE orbit OWNER orbit;"
```

---

## 3. Build `orbitd` for Linux ARM64 (`aarch64-unknown-linux-gnu`)
Either build natively on the ARM64 VM (`cargo build --release --bin orbitd --bin orbit_mock_worker --bin orbit`) or cross-compile from x86_64:
```bash
# Native on the ARM64 VM:
cargo build --release --bin orbitd --bin orbit_mock_worker --bin orbit
sudo install -m 0755 target/release/orbitd /usr/local/bin/orbitd
sudo install -m 0755 target/release/orbit_mock_worker /usr/local/bin/orbit_mock_worker
sudo install -m 0755 target/release/orbit /usr/local/bin/orbit
```

For commercial builds locked to your Ed25519 public key:
```bash
export ORBIT_BUILD_LICENSE_PUBKEY_HEX="<REPLACE_WITH_64_HEX_PUBLIC_KEY>"
cargo build --profile commercial --bin orbitd --features commercial
```

---

## 4. Configure Secrets & Start Services
Edit `/etc/orbit/orbitd.env` (`chmod 0600`, owned by `orbit:orbit`):
```bash
# Generate secrets:
openssl rand -hex 32
printf 'orb_adm_%s\n' "$(openssl rand -hex 24)"
```

Set your domain for Caddy (`/etc/caddy/Caddyfile` reads `ORBIT_API_DOMAIN`) and start:
```bash
sudo systemctl restart caddy
sudo systemctl enable --now orbitd
sudo systemctl status orbitd
```

---

## 5. First-Boot Verification
```bash
curl -fsS http://127.0.0.1:8080/v1/health/ready
curl -fsS https://api.orbitkernel.dev/v1/public/status
```

---

## 6. Nightly Encrypted Backups & Restore Drill
Add a root cron job (`crontab -e`):
```cron
15 2 * * * /opt/orbit/deploy/oracle-arm64/backup-postgres-r2.sh >> /var/log/orbit-backup.log 2>&1
*/5 * * * * /opt/orbit/deploy/oracle-arm64/health-watchdog.sh >> /var/log/orbit-watchdog.log 2>&1
```

Test a non-destructive restore drill into `orbit_restore_drill`:
```bash
sudo bash deploy/oracle-arm64/restore-postgres-r2.sh /var/backups/orbit/orbit_orbit_<STAMP>.dump.enc orbit_restore_drill
```
