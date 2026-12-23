#!/usr/bin/env bash
# Encrypted nightly PostgreSQL 17 backup for ORBIT (AES-256-CBC + PBKDF2 + SHA-256 manifest)
set -euo pipefail

BACKUP_DIR="${BACKUP_DIR:-/var/backups/orbit}"
PASS_FILE="${PASS_FILE:-/etc/orbit/backup.pass}"
PG_DATABASE="${PG_DATABASE:-orbit}"
PG_USER="${PG_USER:-postgres}"
RETENTION_DAYS="${RETENTION_DAYS:-14}"
REMOTE_DEST="${REMOTE_DEST:-}" # Optional: e.g. "r2:orbit-backups/postgres" or "s3://orbit-backups/postgres"

if [[ ! -f "${PASS_FILE}" ]]; then
  echo "ERROR: Missing backup passphrase file ${PASS_FILE}" >&2
  exit 1
fi

mkdir -p "${BACKUP_DIR}"
chmod 0700 "${BACKUP_DIR}"

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
OUT_FILE="${BACKUP_DIR}/orbit_${PG_DATABASE}_${STAMP}.dump.enc"
MANIFEST_FILE="${OUT_FILE}.sha256"

echo "Dumping and encrypting PostgreSQL database '${PG_DATABASE}'..."
sudo -u "${PG_USER}" pg_dump --format=custom --no-owner --no-privileges "${PG_DATABASE}" \
  | openssl enc -aes-256-cbc -pbkdf2 -salt -pass "file:${PASS_FILE}" -out "${OUT_FILE}"

chmod 0600 "${OUT_FILE}"
sha256sum "${OUT_FILE}" > "${MANIFEST_FILE}"
chmod 0600 "${MANIFEST_FILE}"

if [[ -n "${REMOTE_DEST}" ]]; then
  if [[ "${REMOTE_DEST}" == s3://* ]] && command -v aws >/dev/null 2>&1; then
    aws s3 cp "${OUT_FILE}" "${REMOTE_DEST}/"
    aws s3 cp "${MANIFEST_FILE}" "${REMOTE_DEST}/"
  elif command -v rclone >/dev/null 2>&1; then
    rclone copy "${OUT_FILE}" "${REMOTE_DEST}"
    rclone copy "${MANIFEST_FILE}" "${REMOTE_DEST}"
  else
    echo "WARN: REMOTE_DEST set (${REMOTE_DEST}) but neither aws nor rclone is installed." >&2
  fi
fi

echo "Pruning local backups older than ${RETENTION_DAYS} days..."
find "${BACKUP_DIR}" -type f \( -name "*.dump.enc" -o -name "*.dump.enc.sha256" \) -mtime "+${RETENTION_DAYS}" -delete

echo "Backup complete: ${OUT_FILE}"
