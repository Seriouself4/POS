#!/usr/bin/env bash
set -euo pipefail

# Encrypted PostgreSQL backup: pg_dump --format=custom -> zstd -> age + SHA-256 + manifest.json
# Usage:
#   DATABASE_URL="postgres://..." BACKUP_LOCAL_DIR="/var/backups/pos" \
#   BACKUP_AGE_RECIPIENT="age1..." [BACKUP_GDRIVE_DIR="/mnt/gdrive/pos-backups"] \
#   [BACKUP_RETENTION_DAYS=30] [BACKUP_PREFIX="pos_master"] ./backup.sh

DATABASE_URL="${DATABASE_URL:?DATABASE_URL is required}"
BACKUP_LOCAL_DIR="${BACKUP_LOCAL_DIR:?BACKUP_LOCAL_DIR is required}"
BACKUP_AGE_RECIPIENT="${BACKUP_AGE_RECIPIENT:?BACKUP_AGE_RECIPIENT is required}"
BACKUP_GDRIVE_DIR="${BACKUP_GDRIVE_DIR:-}"
BACKUP_RETENTION_DAYS="${BACKUP_RETENTION_DAYS:-30}"
BACKUP_PREFIX="${BACKUP_PREFIX:-pos_master}"

for bin in pg_dump zstd age sha256sum; do
  command -v "$bin" >/dev/null 2>&1 || { echo "Missing required tool: $bin" >&2; exit 1; }
done

mkdir -p "$BACKUP_LOCAL_DIR"
if [[ -n "$BACKUP_GDRIVE_DIR" ]]; then
  mkdir -p "$BACKUP_GDRIVE_DIR"
fi

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
CREATED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
BASE_NAME="${BACKUP_PREFIX}_${STAMP}"
ARCHIVE_FILENAME="${BASE_NAME}.dump.zst.age"
SHA_FILENAME="${ARCHIVE_FILENAME}.sha256"
MANIFEST_FILENAME="${BASE_NAME}.manifest.json"

ARCHIVE_PATH="${BACKUP_LOCAL_DIR}/${ARCHIVE_FILENAME}"
TMP_ARCHIVE_PATH="${BACKUP_LOCAL_DIR}/.${ARCHIVE_FILENAME}.tmp"
SHA_PATH="${BACKUP_LOCAL_DIR}/${SHA_FILENAME}"
MANIFEST_PATH="${BACKUP_LOCAL_DIR}/${MANIFEST_FILENAME}"

cleanup() {
  rm -f "$TMP_ARCHIVE_PATH"
}
trap cleanup EXIT

pg_dump --format=custom --no-owner --no-privileges "$DATABASE_URL" \
  | zstd -q -T0 -c - \
  | age -r "$BACKUP_AGE_RECIPIENT" -o "$TMP_ARCHIVE_PATH"

mv -f "$TMP_ARCHIVE_PATH" "$ARCHIVE_PATH"

SHA256="$(sha256sum "$ARCHIVE_PATH" | awk '{print $1}')"
SIZE_BYTES="$(wc -c < "$ARCHIVE_PATH" | tr -d '[:space:]')"

printf '%s  %s\n' "$SHA256" "$ARCHIVE_FILENAME" > "$SHA_PATH"

cat > "$MANIFEST_PATH" <<EOF
{
  "archive_filename": "${ARCHIVE_FILENAME}",
  "sha256": "${SHA256}",
  "size_bytes": ${SIZE_BYTES},
  "created_at": "${CREATED_AT}",
  "encrypted": true,
  "compression": "zstd",
  "format": "pg_dump_custom"
}
EOF

if [[ -n "$BACKUP_GDRIVE_DIR" ]]; then
  cp -f "$ARCHIVE_PATH" "${BACKUP_GDRIVE_DIR}/${ARCHIVE_FILENAME}"
  cp -f "$SHA_PATH" "${BACKUP_GDRIVE_DIR}/${SHA_FILENAME}"
  cp -f "$MANIFEST_PATH" "${BACKUP_GDRIVE_DIR}/${MANIFEST_FILENAME}"
fi

rotate_dir() {
  local dir="$1"
  [[ -d "$dir" ]] || return 0
  find "$dir" -maxdepth 1 -type f \
    \( -name "${BACKUP_PREFIX}_*.dump.zst.age" \
       -o -name "${BACKUP_PREFIX}_*.dump.zst.age.sha256" \
       -o -name "${BACKUP_PREFIX}_*.manifest.json" \) \
    -mtime "+${BACKUP_RETENTION_DAYS}" -delete
}

rotate_dir "$BACKUP_LOCAL_DIR"
if [[ -n "$BACKUP_GDRIVE_DIR" ]]; then
  rotate_dir "$BACKUP_GDRIVE_DIR"
fi

echo "Backup created: ${ARCHIVE_PATH} (sha256=${SHA256}, size=${SIZE_BYTES})"
