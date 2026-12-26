#!/usr/bin/env bash
set -euo pipefail

DB_PATH="${1:-./data/orbit.db}"
BACKUP_DIR="${2:-./backups}"
RETAIN_COUNT="${RETAIN_COUNT:-14}"

if [ ! -f "$DB_PATH" ]; then
  echo "Database not found: $DB_PATH" >&2
  exit 1
fi

mkdir -p "$BACKUP_DIR"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
DEST="$BACKUP_DIR/orbit-$STAMP.db"

sqlite3 "$DB_PATH" "VACUUM INTO '$DEST';"
INTEGRITY="$(sqlite3 "$DEST" "PRAGMA integrity_check;")"
if [ "$INTEGRITY" != "ok" ]; then
  echo "Backup integrity_check failed: $INTEGRITY" >&2
  exit 1
fi

sha256sum "$DEST" > "$DEST.sha256"

# Prune older backups beyond RETAIN_COUNT
ls -1t "$BACKUP_DIR"/orbit-*.db 2>/dev/null | tail -n +"$((RETAIN_COUNT + 1))" | while read -r old; do
  rm -f "$old" "$old.sha256"
done

echo "SQLite backup verified: $DEST"
