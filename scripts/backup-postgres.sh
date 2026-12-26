#!/usr/bin/env bash
set -euo pipefail

PG_URL="${ORBIT_DATABASE_URL:?ORBIT_DATABASE_URL is required}"
BACKUP_DIR="${1:-./backups/postgres}"
mkdir -p "$BACKUP_DIR"

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
DUMP_FILE="$BACKUP_DIR/orbit-pg-$STAMP.dump"

pg_dump "$PG_URL" --format=custom --no-owner --no-privileges --file="$DUMP_FILE"
sha256sum "$DUMP_FILE" > "$DUMP_FILE.sha256"

# Verify archive table-of-contents integrity without touching live DB
pg_restore --list "$DUMP_FILE" >/dev/null
echo "PostgreSQL backup & pg_restore TOC verified: $DUMP_FILE"
