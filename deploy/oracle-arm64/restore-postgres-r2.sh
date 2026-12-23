#!/usr/bin/env bash
# Encrypted PostgreSQL 17 restore & verification drill for ORBIT
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <path-to-orbit_db_timestamp.dump.enc> [target_db]" >&2
  exit 1
fi

ENC_FILE="$1"
TARGET_DB="${2:-orbit_restore_drill}"
PASS_FILE="${PASS_FILE:-/etc/orbit/backup.pass}"
PG_USER="${PG_USER:-postgres}"
MANIFEST_FILE="${ENC_FILE}.sha256"

if [[ ! -f "${ENC_FILE}" ]]; then
  echo "ERROR: Backup file not found: ${ENC_FILE}" >&2
  exit 1
fi
if [[ ! -f "${PASS_FILE}" ]]; then
  echo "ERROR: Passphrase file not found: ${PASS_FILE}" >&2
  exit 1
fi

if [[ -f "${MANIFEST_FILE}" ]]; then
  echo "Verifying SHA-256 checksum manifest..."
  sha256sum -c "${MANIFEST_FILE}"
fi

echo "Ensuring target database '${TARGET_DB}' exists..."
sudo -u "${PG_USER}" psql -tc "SELECT 1 FROM pg_database WHERE datname = '${TARGET_DB}'" | grep -q 1 \
  || sudo -u "${PG_USER}" createdb "${TARGET_DB}"

echo "Decrypting and restoring into '${TARGET_DB}'..."
openssl enc -d -aes-256-cbc -pbkdf2 -pass "file:${PASS_FILE}" -in "${ENC_FILE}" \
  | sudo -u "${PG_USER}" pg_restore --clean --if-exists --no-owner --no-privileges -d "${TARGET_DB}"

echo "Restore complete into '${TARGET_DB}'. Verify row counts before promoting."
